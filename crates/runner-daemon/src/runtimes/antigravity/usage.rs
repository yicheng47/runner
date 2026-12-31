//! Usage fetching for Antigravity CLI (`agy`).
//!
//! # Unix and WSL2
//!
//! Running `agy -p /usage` without confirming authentication first can make a
//! signed-out CLI open browser OAuth (`printmode.interactiveInput` passes if
//! stdin satisfies Go's `fs.ModeCharDevice`, which includes `/dev/null` and
//! `NUL`, or falls back to controlling terminal discovery on `/dev/tty`), and
//! pre-`1.5.8` builds have not been verified to honor the bare auth-check gate.
//! To uphold the zero-login guarantee without altering user state:
//! 1. Version gate runs `agy --version` with a closed-pipe `stdin`
//!    (`!ModeCharDevice`) and session isolation (`setsid()` on Unix). Missing or
//!    unparseable output, non-zero exit, timeout, or version `< 1.5.8` fails
//!    closed (`AntigravityNoAnswer`) without invoking bare `agy`.
//! 2. Preflight runs bare `agy` with `AGY_CLI_CDE_AUTH_ACTION=check`, a
//!    closed-pipe `stdin`, and `setsid()`. This checks OS credentials and
//!    `~/.gemini` state without starting printmode or browser OAuth (`exit 0`
//!    signed in, `exit 1` signed out on macOS `1.5.8`). On WSL2 (`fetch_wsl`),
//!    `agy >= 1.5.28` uses `agy login --status` instead (covering unified OAuth
//!    storage in `1.6.x` where `AGY_CLI_CDE_AUTH_ACTION=check` exits `1` even
//!    when signed in) and rechecks distro running state before every `wsl.exe`
//!    command and after any `SignIn` failure so a stopped distro is never woken
//!    and never clears LKG.
//! 3. Only when version >= `1.5.8` and preflight exits `0` does Runner spawn
//!    `agy -p /usage --output-format json` with closed-pipe `stdin` and
//!    `setsid()`.
//!
//! # Native Windows
//!
//! On Windows, Runner uses the official `agy` subcommands without falling back
//! to interactive print mode (`-p /usage`):
//! 1. Version gate runs `agy --version` and requires a strict, unambiguous
//!    single-line version `>= 1.5.28` (where both `agy login --status` and
//!    `agy usage --json` are available). Banners, multi-line/ambiguous output,
//!    missing, unparseable, non-zero, timed-out, or older versions fail closed
//!    (`AntigravityNoAnswer`) before authentication.
//! 2. Preflight runs `agy login --status`. Transient transport/proxy errors
//!    (such as `could not verify saved credentials` or HTTP 407 `Proxy
//!    Authentication Required`), ambiguous failures, and timeouts take
//!    precedence and fail closed with `UnavailableReason::AntigravityNoAnswer`
//!    (preserving last-known-good data) without invoking `agy usage --json`.
//!    Confirmed signed-out, expired, or malformed saved credentials return
//!    `UnavailableReason::SignIn`.
//! 3. Only after preflight succeeds does Runner run `agy usage --json` and
//!    parse the response with the shared `parse_antigravity_output` parser.
//!    Passing preflight also records verified sign-in status for startup/Setup
//!    independently of whether `agy usage --json` succeeds.
//! 4. Every native Windows probe runs hidden (`CREATE_NO_WINDOW`) inside a
//!    Win32 Job Object (`run_command_with_timeout_cleanup`, killing surviving
//!    descendants on both timeout and normal exit) with closed-pipe `stdin`,
//!    captured `stdout`/`stderr`, `AGY_CLI_DISABLE_AUTO_UPDATE=true`,
//!    `AGY_CLI_NONINTERACTIVE_HEADLESS=true`, and a disposable `HOME`,
//!    `USERPROFILE`, `HOMEDRIVE`/`HOMEPATH`, and empty working directory so
//!    user (`~/.gemini/config/mcp_config.json`) and project MCP servers never
//!    start. `ANTIGRAVITY_GEMINI_DIR` is resolved once to an absolute path
//!    before changing working directory. When file-backed CLI auth files exist
//!    in the resolved directory, Runner hard-links only those auth files into
//!    the disposable `.gemini` directory (never copying secrets, never falling
//!    back to a whole-directory junction, and isolating `agy`'s runtime files
//!    such as `cli.log`, `builtin/`, and `settings.json` inside the disposable
//!    profile). Any metadata/non-file/link error fails closed as
//!    `AntigravityNoAnswer`/`Unknown`, and source file identities are
//!    revalidated before and after `agy usage --json` so removal or replacement
//!    of a source auth file cannot serve stale hard-linked credentials.

use crate::shell_path::LoginShellEnv;
use crate::usage::{parse_timestamp, UnavailableReason, UsageReading, UsageWindow};
#[cfg(windows)]
use runner_core::protocol::runtime::RuntimeSignInStatus;
use serde_json::Value;
use std::time::Duration;

const AUTH_CHECK_TIMEOUT: Duration = Duration::from_secs(4);
const USAGE_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn fetch_antigravity(
    command: &str,
    env: &LoginShellEnv,
) -> Result<UsageReading, UnavailableReason> {
    fetch_antigravity_with_timeouts(command, env, AUTH_CHECK_TIMEOUT, USAGE_TIMEOUT)
}

pub(crate) fn fetch_antigravity_with_timeouts(
    command: &str,
    env: &LoginShellEnv,
    auth_timeout: Duration,
    usage_timeout: Duration,
) -> Result<UsageReading, UnavailableReason> {
    #[cfg(not(windows))]
    {
        cli_probe::fetch(
            |check| cli_probe::native_command(command, env, check),
            auth_timeout,
            usage_timeout,
        )
    }
    #[cfg(windows)]
    {
        cli_probe::fetch_windows_native_with_sign_in(command, env, auth_timeout, usage_timeout).0
    }
}

#[cfg(windows)]
pub(crate) fn fetch_windows_with_sign_in(
    command: &str,
    env: &LoginShellEnv,
) -> (Result<UsageReading, UnavailableReason>, RuntimeSignInStatus) {
    cli_probe::fetch_windows_native_with_sign_in(command, env, AUTH_CHECK_TIMEOUT, USAGE_TIMEOUT)
}

#[cfg(windows)]
pub(crate) fn probe_windows_sign_in(command: &str, env: &LoginShellEnv) -> RuntimeSignInStatus {
    cli_probe::probe_windows_sign_in_with_timeout(command, env, AUTH_CHECK_TIMEOUT)
}

#[cfg(windows)]
pub(crate) fn run_windows_isolated_models(
    executable: &str,
    env: &LoginShellEnv,
    timeout: Duration,
) -> Result<Vec<u8>, crate::runtime_status::models::Reason> {
    cli_probe::run_windows_isolated_models_with_profile_builder(
        executable,
        env,
        timeout,
        cli_probe::WindowsProbeProfile::new,
    )
}

pub(crate) fn has_stored_credential(env: &LoginShellEnv) -> bool {
    token_paths::has_token_file(env)
}

mod token_paths {
    use super::LoginShellEnv;
    use serde_json::Value;
    use std::path::PathBuf;

    pub(super) fn env_non_empty<'a>(env: &'a LoginShellEnv, name: &str) -> Option<&'a str> {
        #[cfg(windows)]
        let value = env.vars.get(name).map(String::as_str).or_else(|| {
            env.vars
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        });
        #[cfg(not(windows))]
        let value = env.vars.get(name).map(String::as_str);
        value.map(str::trim).filter(|s| !s.is_empty())
    }

    pub(super) fn resolve_gemini_dir(env: &LoginShellEnv) -> Option<PathBuf> {
        #[cfg(windows)]
        let overridden_home =
            env_non_empty(env, "USERPROFILE").or_else(|| env_non_empty(env, "HOME"));
        #[cfg(not(windows))]
        let overridden_home =
            env_non_empty(env, "HOME").or_else(|| env_non_empty(env, "USERPROFILE"));

        let process_cli_dir = if overridden_home.is_none() {
            std::env::var("ANTIGRAVITY_GEMINI_DIR")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let cli_override = env_non_empty(env, "ANTIGRAVITY_GEMINI_DIR")
            .map(PathBuf::from)
            .or_else(|| process_cli_dir.map(PathBuf::from));

        let home = overridden_home
            .map(PathBuf::from)
            .or_else(runner_core::app_paths::home_dir);

        match (cli_override, home) {
            (Some(override_dir), _) => Some(override_dir),
            (None, Some(home)) => Some(home.join(".gemini")),
            (None, None) => None,
        }
    }

    pub(super) fn token_files(env: &LoginShellEnv) -> Vec<PathBuf> {
        let Some(gemini_dir) = resolve_gemini_dir(env) else {
            return Vec::new();
        };
        let cli_dir = gemini_dir.join("antigravity-cli");
        vec![
            cli_dir.join("antigravity-oauth-token"),
            gemini_dir.join("antigravity-oauth-token"),
            gemini_dir.join("jetski-standalone-oauth-token"),
        ]
    }

    pub(super) fn extract_tokens(raw: &str) -> Option<(String, String, Value)> {
        let value: Value = serde_json::from_str(raw.trim()).ok()?;
        let obj = value.as_object()?;
        let token_obj = obj.get("token").and_then(Value::as_object).unwrap_or(obj);

        let access_token = token_obj
            .get("access_token")
            .or_else(|| token_obj.get("accessToken"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        let refresh_token = token_obj
            .get("refresh_token")
            .or_else(|| token_obj.get("refreshToken"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();

        if access_token.is_empty() && refresh_token.is_empty() {
            return None;
        }
        Some((access_token, refresh_token, value))
    }

    pub(super) fn has_token_file(env: &LoginShellEnv) -> bool {
        token_files(env).into_iter().any(|path| {
            std::fs::read_to_string(path)
                .ok()
                .and_then(|raw| extract_tokens(&raw))
                .is_some()
        })
    }
}

#[cfg(windows)]
pub(crate) fn fetch_wsl(
    build: impl Fn(bool) -> std::process::Command,
    is_running: impl Fn() -> bool,
) -> Result<UsageReading, UnavailableReason> {
    cli_probe::fetch_with_runner(
        build,
        AUTH_CHECK_TIMEOUT,
        USAGE_TIMEOUT,
        cli_probe::ProbeMode::WslHybrid,
        is_running,
        cli_probe::run_probe_command_wsl,
    )
}

mod cli_probe {
    use super::*;
    use crate::runtime_status::direct_chat_path;
    use crate::runtime_status::versions::{below_minimum, parse_version};
    use crate::session::process::run_command_with_timeout_cleanup;
    #[cfg(windows)]
    use crate::session::process::{run_command_with_timeout, run_streaming_with_timeout_cleanup};
    use runner_core::protocol::runtime::RuntimeSignInStatus;
    #[cfg(any(windows, test))]
    use std::path::Path;
    #[cfg(windows)]
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    const MIN_USAGE_VERSION: &str = "1.5.8";
    const LOGIN_STATUS_VERSION: &str = "1.5.28";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum ProbeMode {
        /// Native Unix: requires `>= 1.5.8`, uses bare `AGY_CLI_CDE_AUTH_ACTION=check`
        /// and `-p /usage --output-format json`.
        #[cfg_attr(windows, allow(dead_code))]
        LegacyCde,
        /// WSL2 on Windows: requires `>= 1.5.8`, uses `login --status` on `>= 1.5.28`
        /// and legacy `AGY_CLI_CDE_AUTH_ACTION=check` on `1.5.8..1.5.27`, then
        /// `-p /usage --output-format json`.
        #[cfg_attr(not(windows), allow(dead_code))]
        WslHybrid,
        /// Native Windows: requires `>= 1.5.28` (strict single-line version),
        /// uses `login --status` and `usage --json` strictly (never `-p /usage`).
        #[cfg_attr(not(windows), allow(dead_code))]
        OfficialSubcommands,
    }

    pub(super) struct ProbeOutput {
        pub(super) exit_code: Option<i32>,
        pub(super) success: bool,
        pub(super) stdout: Vec<u8>,
        pub(super) stderr: Vec<u8>,
    }

    pub(super) fn uses_login_status_subcommand(version: Option<&str>) -> bool {
        version.is_some_and(|v| !below_minimum(Some(v), Some(LOGIN_STATUS_VERSION)))
    }

    /// Strict version parser for native Windows `OfficialSubcommands` safety
    /// gating. Accepts only a single non-empty line containing a bare semver
    /// (`1.6.4`, `v1.6.4`) or `agy`/`antigravity` prefix + semver (`agy 1.6.4`,
    /// `agy.EXE 1.6.4`, `agy version 1.6.4`), rejecting multi-line banners or
    /// prose such as `Update available: 1.6.7\n1.5.27`.
    pub(super) fn parse_official_windows_version(output: &[u8]) -> Option<String> {
        let text = std::str::from_utf8(output).ok()?;
        let mut non_empty = text.lines().map(str::trim).filter(|line| !line.is_empty());
        let line = non_empty.next()?;
        if non_empty.next().is_some() {
            return None;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let candidate = match tokens.as_slice() {
            [ver] => *ver,
            [prefix, ver] if is_agy_version_prefix(prefix) => *ver,
            [prefix, mid, ver]
                if is_agy_version_prefix(prefix) && mid.eq_ignore_ascii_case("version") =>
            {
                *ver
            }
            _ => return None,
        };
        let normalized = candidate
            .strip_prefix('v')
            .or_else(|| candidate.strip_prefix('V'))
            .unwrap_or(candidate);
        runner_core::protocol::runtime_metadata::version_is_semver(normalized)
            .then(|| normalized.to_owned())
    }

    fn is_agy_version_prefix(token: &str) -> bool {
        let lower = token.to_ascii_lowercase();
        let stripped = lower.strip_suffix(".exe").unwrap_or(&lower);
        matches!(stripped, "agy" | "antigravity" | "antigravity-cli")
    }

    pub(super) fn run_probe_command_cleanup(
        mut process: Command,
        timeout: Duration,
    ) -> Result<ProbeOutput, UnavailableReason> {
        prepare_isolated_fork(&mut process);
        let output = run_command_with_timeout_cleanup(process, timeout)
            .map_err(|_| UnavailableReason::AntigravityNoAnswer)?;
        Ok(ProbeOutput {
            exit_code: output.status.code(),
            success: output.status.success(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    #[cfg(windows)]
    pub(super) fn run_probe_command_wsl(
        mut process: Command,
        timeout: Duration,
    ) -> Result<ProbeOutput, UnavailableReason> {
        prepare_isolated_fork(&mut process);
        let output = run_command_with_timeout(process, timeout)
            .map_err(|_| UnavailableReason::AntigravityNoAnswer)?;
        Ok(ProbeOutput {
            exit_code: output.status.code(),
            success: output.status.success(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    #[cfg(not(windows))]
    pub(super) fn fetch(
        build: impl Fn(bool) -> Command,
        auth_timeout: Duration,
        usage_timeout: Duration,
    ) -> Result<UsageReading, UnavailableReason> {
        fetch_with_runner(
            build,
            auth_timeout,
            usage_timeout,
            ProbeMode::LegacyCde,
            || true,
            run_probe_command_cleanup,
        )
    }

    #[cfg(windows)]
    pub(super) fn fetch_windows_native_with_sign_in(
        command: &str,
        env: &LoginShellEnv,
        auth_timeout: Duration,
        usage_timeout: Duration,
    ) -> (Result<UsageReading, UnavailableReason>, RuntimeSignInStatus) {
        fetch_windows_with_profile_builder(
            command,
            env,
            auth_timeout,
            usage_timeout,
            WindowsProbeProfile::new,
        )
    }

    #[cfg(windows)]
    pub(super) fn fetch_windows_with_profile_builder(
        command: &str,
        env: &LoginShellEnv,
        auth_timeout: Duration,
        usage_timeout: Duration,
        build_profile: impl FnOnce(&LoginShellEnv) -> std::io::Result<WindowsProbeProfile>,
    ) -> (Result<UsageReading, UnavailableReason>, RuntimeSignInStatus) {
        let Ok(profile) = build_profile(env) else {
            return (
                Err(UnavailableReason::AntigravityNoAnswer),
                RuntimeSignInStatus::Unknown,
            );
        };
        fetch_with_runner_and_sign_in(
            |_check| native_windows_command(command, env, &profile),
            auth_timeout,
            usage_timeout,
            ProbeMode::OfficialSubcommands,
            || profile.verify_file_backed_auth_unchanged(),
            run_probe_command_cleanup,
        )
    }

    #[cfg(windows)]
    pub(super) fn probe_windows_sign_in_with_timeout(
        command: &str,
        env: &LoginShellEnv,
        auth_timeout: Duration,
    ) -> RuntimeSignInStatus {
        probe_windows_sign_in_with_profile_builder(
            command,
            env,
            auth_timeout,
            WindowsProbeProfile::new,
        )
    }

    #[cfg(windows)]
    pub(super) fn probe_windows_sign_in_with_profile_builder(
        command: &str,
        env: &LoginShellEnv,
        auth_timeout: Duration,
        build_profile: impl FnOnce(&LoginShellEnv) -> std::io::Result<WindowsProbeProfile>,
    ) -> RuntimeSignInStatus {
        let Ok(profile) = build_profile(env) else {
            return RuntimeSignInStatus::Unknown;
        };
        let build = |_check: bool| native_windows_command(command, env, &profile);
        let unchanged = || profile.verify_file_backed_auth_unchanged();
        let mut run = run_probe_command_cleanup;
        let Ok(version) = verify_supported_version(
            &build,
            ProbeMode::OfficialSubcommands,
            auth_timeout,
            &unchanged,
            &mut run,
        ) else {
            return RuntimeSignInStatus::Unknown;
        };
        match verify_signed_in(
            &build,
            ProbeMode::OfficialSubcommands,
            version.as_deref(),
            auth_timeout,
            &unchanged,
            &mut run,
        ) {
            Ok(()) if unchanged() => RuntimeSignInStatus::SignedIn,
            Ok(()) => RuntimeSignInStatus::Unknown,
            Err(UnavailableReason::SignIn) => RuntimeSignInStatus::SignInNeeded,
            Err(_) => RuntimeSignInStatus::Unknown,
        }
    }

    #[cfg(windows)]
    pub(super) const MODELS_MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

    #[cfg(windows)]
    pub(super) fn run_windows_isolated_models_with_profile_builder(
        executable: &str,
        env: &LoginShellEnv,
        timeout: Duration,
        build_profile: impl FnOnce(&LoginShellEnv) -> std::io::Result<WindowsProbeProfile>,
    ) -> Result<Vec<u8>, crate::runtime_status::models::Reason> {
        run_windows_isolated_models_with_limit(
            executable,
            env,
            timeout,
            MODELS_MAX_OUTPUT_BYTES,
            build_profile,
        )
    }

    #[cfg(windows)]
    pub(super) fn run_windows_isolated_models_with_limit(
        executable: &str,
        env: &LoginShellEnv,
        timeout: Duration,
        max_output_bytes: usize,
        build_profile: impl FnOnce(&LoginShellEnv) -> std::io::Result<WindowsProbeProfile>,
    ) -> Result<Vec<u8>, crate::runtime_status::models::Reason> {
        use crate::runtime_status::models::Reason;
        use std::io::Read as _;

        #[cfg(any(test, feature = "test-support"))]
        {
            let path = direct_chat_path(env);
            if env
                .vars
                .get(crate::runtime_status::TEST_ISOLATE_PATH_ENV)
                .is_some_and(|value| value == "1")
                && Path::new(executable)
                    .parent()
                    .is_none_or(|parent| parent.as_os_str().is_empty())
                && crate::runtime_status::find_executable(executable, &path).is_none()
            {
                return Err(Reason::QueryFailed);
            }
        }
        let profile = build_profile(env).map_err(|_| Reason::QueryFailed)?;
        if !profile.verify_file_backed_auth_unchanged() {
            return Err(Reason::QueryFailed);
        }
        let mut process = native_windows_command(executable, env, &profile);
        // Discard unused model stderr (matching `runtime_status/models.rs`)
        // and enforce the stdout byte cap while reading so an oversized writer
        // terminates immediately instead of buffering unbounded output.
        process.arg("models").stderr(Stdio::null());
        prepare_isolated_fork(&mut process);
        let output = run_streaming_with_timeout_cleanup(process, timeout, Some(0), move |pipe| {
            let mut buf = Vec::new();
            pipe.take(max_output_bytes.saturating_add(1) as u64)
                .read_to_end(&mut buf)?;
            let oversized = buf.len() > max_output_bytes;
            Ok((buf, oversized))
        })
        .map_err(|err| {
            if matches!(err, crate::session::process::BoundedCommandError::Timeout) {
                Reason::Timeout
            } else {
                Reason::QueryFailed
            }
        })?;
        if output.stopped_early || output.value.len() > max_output_bytes {
            return Err(Reason::InvalidOutput);
        }
        if !output.status.success() || !profile.verify_file_backed_auth_unchanged() {
            return Err(Reason::QueryFailed);
        }
        Ok(output.value)
    }

    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub(super) fn fetch_with_runner(
        build: impl Fn(bool) -> Command,
        auth_timeout: Duration,
        usage_timeout: Duration,
        mode: ProbeMode,
        is_running: impl Fn() -> bool,
        run: impl FnMut(Command, Duration) -> Result<ProbeOutput, UnavailableReason>,
    ) -> Result<UsageReading, UnavailableReason> {
        fetch_with_runner_and_sign_in(build, auth_timeout, usage_timeout, mode, is_running, run).0
    }

    pub(super) fn fetch_with_runner_and_sign_in(
        build: impl Fn(bool) -> Command,
        auth_timeout: Duration,
        usage_timeout: Duration,
        mode: ProbeMode,
        is_running: impl Fn() -> bool,
        mut run: impl FnMut(Command, Duration) -> Result<ProbeOutput, UnavailableReason>,
    ) -> (Result<UsageReading, UnavailableReason>, RuntimeSignInStatus) {
        let version =
            match verify_supported_version(&build, mode, auth_timeout, &is_running, &mut run) {
                Ok(version) => version,
                Err(reason) => return (Err(reason), RuntimeSignInStatus::Unknown),
            };
        if let Err(reason) = verify_signed_in(
            &build,
            mode,
            version.as_deref(),
            auth_timeout,
            &is_running,
            &mut run,
        ) {
            let status = if reason == UnavailableReason::SignIn {
                RuntimeSignInStatus::SignInNeeded
            } else {
                RuntimeSignInStatus::Unknown
            };
            return (Err(reason), status);
        }

        if !is_running() {
            return (
                Err(UnavailableReason::AntigravityNoAnswer),
                RuntimeSignInStatus::Unknown,
            );
        }
        let mut process = build(false);
        match mode {
            ProbeMode::LegacyCde | ProbeMode::WslHybrid => {
                process.args(["-p", "/usage", "--output-format", "json"]);
            }
            ProbeMode::OfficialSubcommands => {
                process.args(["usage", "--json"]);
            }
        }
        #[cfg(test)]
        if crate::golden::record_command(&process, None, usage_timeout) {
            return (
                Err(UnavailableReason::AntigravityNoAnswer),
                RuntimeSignInStatus::SignedIn,
            );
        }

        let output = match run(process, usage_timeout) {
            Ok(output) => output,
            Err(reason) => {
                let sign_in = if mode == ProbeMode::OfficialSubcommands && !is_running() {
                    RuntimeSignInStatus::Unknown
                } else {
                    RuntimeSignInStatus::SignedIn
                };
                return (Err(reason), sign_in);
            }
        };

        if !output.success {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let is_sign_in = match mode {
                ProbeMode::OfficialSubcommands => windows_looks_like_sign_in(&combined),
                ProbeMode::LegacyCde | ProbeMode::WslHybrid => looks_like_sign_in(&combined),
            };
            if is_sign_in && is_running() {
                return (
                    Err(UnavailableReason::SignIn),
                    RuntimeSignInStatus::SignInNeeded,
                );
            }
            let sign_in = if mode == ProbeMode::OfficialSubcommands && !is_running() {
                RuntimeSignInStatus::Unknown
            } else {
                RuntimeSignInStatus::SignedIn
            };
            return (Err(UnavailableReason::AntigravityNoAnswer), sign_in);
        }

        if mode == ProbeMode::OfficialSubcommands && !is_running() {
            return (
                Err(UnavailableReason::AntigravityNoAnswer),
                RuntimeSignInStatus::Unknown,
            );
        }

        match parse_antigravity_output(&output.stdout) {
            Ok(windows) => (Ok(windows.into()), RuntimeSignInStatus::SignedIn),
            Err(UnavailableReason::SignIn)
                if mode == ProbeMode::OfficialSubcommands
                    && windows_looks_like_transient_error(&String::from_utf8_lossy(
                        &output.stdout,
                    )) =>
            {
                (
                    Err(UnavailableReason::AntigravityNoAnswer),
                    RuntimeSignInStatus::SignedIn,
                )
            }
            Err(UnavailableReason::SignIn) if !is_running() => (
                Err(UnavailableReason::AntigravityNoAnswer),
                RuntimeSignInStatus::Unknown,
            ),
            Err(UnavailableReason::SignIn) => (
                Err(UnavailableReason::SignIn),
                RuntimeSignInStatus::SignInNeeded,
            ),
            Err(reason) => (Err(reason), RuntimeSignInStatus::SignedIn),
        }
    }

    fn verify_supported_version(
        build: &impl Fn(bool) -> Command,
        mode: ProbeMode,
        timeout: Duration,
        is_running: &impl Fn() -> bool,
        run: &mut impl FnMut(Command, Duration) -> Result<ProbeOutput, UnavailableReason>,
    ) -> Result<Option<String>, UnavailableReason> {
        if !is_running() {
            return Err(UnavailableReason::AntigravityNoAnswer);
        }
        let mut process = build(false);
        process.arg("--version");
        #[cfg(test)]
        if crate::golden::record_command(&process, None, timeout) {
            return Ok(None);
        }

        let output = run(process, timeout)?;
        if !output.success {
            return Err(UnavailableReason::AntigravityNoAnswer);
        }
        let (version, min_version) = match mode {
            ProbeMode::OfficialSubcommands => (
                parse_official_windows_version(&output.stdout),
                LOGIN_STATUS_VERSION,
            ),
            ProbeMode::LegacyCde | ProbeMode::WslHybrid => {
                (parse_version(&output.stdout), MIN_USAGE_VERSION)
            }
        };
        let Some(version) = version else {
            return Err(UnavailableReason::AntigravityNoAnswer);
        };
        if below_minimum(Some(version.as_str()), Some(min_version)) {
            return Err(UnavailableReason::AntigravityNoAnswer);
        }
        Ok(Some(version))
    }

    fn verify_signed_in(
        build: &impl Fn(bool) -> Command,
        mode: ProbeMode,
        version: Option<&str>,
        timeout: Duration,
        is_running: &impl Fn() -> bool,
        run: &mut impl FnMut(Command, Duration) -> Result<ProbeOutput, UnavailableReason>,
    ) -> Result<(), UnavailableReason> {
        if !is_running() {
            return Err(UnavailableReason::AntigravityNoAnswer);
        }
        let use_login_status = match mode {
            ProbeMode::LegacyCde => false,
            ProbeMode::WslHybrid => uses_login_status_subcommand(version),
            ProbeMode::OfficialSubcommands => true,
        };
        // `agy >= 1.5.28` provides `agy login --status` (exit 0 when signed in,
        // 1 otherwise), covering unified OAuth storage in `1.6.x` where legacy
        // `AGY_CLI_CDE_AUTH_ACTION=check` exits 1 even when signed in. Native
        // Unix and older `1.5.8..1.5.27` WSL builds keep bare `agy` with
        // `AGY_CLI_CDE_AUTH_ACTION=check`.
        let process = if use_login_status {
            let mut cmd = build(false);
            cmd.args(["login", "--status"]);
            cmd
        } else {
            build(true)
        };
        #[cfg(test)]
        if crate::golden::record_command(&process, None, timeout) {
            return Ok(());
        }

        let output = run(process, timeout)?;
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        match mode {
            ProbeMode::OfficialSubcommands => {
                // On native Windows, fail closed even on contradictory exit-0
                // output that still reports a verification/transport error or
                // sign-out, and prioritize transient transport/proxy failures
                // (such as HTTP 407 Proxy Authentication Required) over SignIn.
                // Also revalidate source file identity before accepting SignIn
                // so a source token replaced during preflight cannot publish a
                // stale negative verdict from the previous hard-linked inode.
                if windows_looks_like_transient_error(&combined) {
                    return Err(UnavailableReason::AntigravityNoAnswer);
                }
                if output.success {
                    if windows_looks_like_sign_in(&combined) {
                        return Err(if is_running() {
                            UnavailableReason::SignIn
                        } else {
                            UnavailableReason::AntigravityNoAnswer
                        });
                    }
                    return Ok(());
                }
                if windows_looks_like_sign_in(&combined) && is_running() {
                    Err(UnavailableReason::SignIn)
                } else {
                    Err(UnavailableReason::AntigravityNoAnswer)
                }
            }
            ProbeMode::LegacyCde | ProbeMode::WslHybrid => {
                if output.success {
                    return Ok(());
                }
                if (output.exit_code == Some(1) || looks_like_sign_in(&combined)) && is_running() {
                    Err(UnavailableReason::SignIn)
                } else {
                    Err(UnavailableReason::AntigravityNoAnswer)
                }
            }
        }
    }

    #[cfg(not(windows))]
    pub(super) fn native_command(command: &str, env: &LoginShellEnv, check: bool) -> Command {
        let mut process = Command::new(command);
        process
            .envs(&env.vars)
            .env_remove("AGY_CLI_CDE_AUTH_ACTION")
            .env("PATH", direct_chat_path(env))
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            // Pipe stdin and drop the write handle right after spawn so stdin is a
            // closed pipe rather than /dev/null or NUL, which satisfy ModeCharDevice.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(home) = runner_core::app_paths::home_dir() {
            process.current_dir(home);
        }
        if check {
            process.env("AGY_CLI_CDE_AUTH_ACTION", "check");
        }
        process
    }

    #[cfg(any(windows, test))]
    pub(super) fn split_windows_drive_home(path: &Path) -> (Option<String>, String) {
        let raw = path.to_string_lossy();
        let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        let bytes = trimmed.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            let drive = trimmed[..2].to_ascii_uppercase();
            let rest = trimmed[2..].replace('/', r"\");
            return (Some(drive), rest);
        }
        (None, trimmed.to_owned())
    }

    #[cfg(windows)]
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct WindowsFileIdentity {
        volume_serial: u32,
        file_index_high: u32,
        file_index_low: u32,
        file_size_high: u32,
        file_size_low: u32,
        last_write_high: u32,
        last_write_low: u32,
        sha256: [u8; 32],
    }

    #[cfg(windows)]
    pub(super) struct WindowsProbeProfile {
        _temp_dir: tempfile::TempDir,
        pub(super) home: PathBuf,
        pub(super) cwd: PathBuf,
        pub(super) home_drive: Option<String>,
        pub(super) home_path: String,
        pub(super) source_gemini_dir: Option<PathBuf>,
        auth_identities: Vec<(&'static str, Option<WindowsFileIdentity>)>,
    }

    #[cfg(windows)]
    impl WindowsProbeProfile {
        pub(super) fn new(env: &LoginShellEnv) -> std::io::Result<Self> {
            Self::new_with_linker(env, |src, dst| std::fs::hard_link(src, dst))
        }

        pub(super) fn new_with_linker(
            env: &LoginShellEnv,
            link_file: impl Fn(&Path, &Path) -> std::io::Result<()>,
        ) -> std::io::Result<Self> {
            let temp_dir = tempfile::Builder::new()
                .prefix("runner-agy-usage-")
                .tempdir()?;
            let root = crate::runtimes::helpers::ordinary_windows_path(temp_dir.path());
            let home = root.join("home");
            let cwd = root.join("cwd");
            std::fs::create_dir(&home)?;
            std::fs::create_dir(&cwd)?;
            let (home_drive, home_path) = split_windows_drive_home(&home);

            // Resolve relative `ANTIGRAVITY_GEMINI_DIR` or home overrides once
            // against the daemon's working directory before switching the
            // child to the disposable `cwd`, so file linking and child env
            // always target the exact same absolute directory.
            let source_gemini_dir = match token_paths::resolve_gemini_dir(env) {
                Some(dir) => {
                    let abs = std::path::absolute(&dir)?;
                    Some(crate::runtimes::helpers::ordinary_windows_path(&abs))
                }
                None => None,
            };

            let auth_identities = match source_gemini_dir.as_deref() {
                Some(gemini_dir) => link_file_backed_auth(gemini_dir, &home, &link_file)?,
                None => Vec::new(),
            };

            Ok(Self {
                _temp_dir: temp_dir,
                home,
                cwd,
                home_drive,
                home_path,
                source_gemini_dir,
                auth_identities,
            })
        }

        /// Revalidates every tracked file-backed auth path in
        /// `source_gemini_dir` against the snapshot captured at profile setup.
        /// Fails closed (`false`) if any file was removed, atomically replaced,
        /// overwritten in place, newly created, or becomes unreadable.
        pub(super) fn verify_file_backed_auth_unchanged(&self) -> bool {
            let Some(gemini_dir) = self.source_gemini_dir.as_deref() else {
                return true;
            };
            self.auth_identities.iter().all(|(rel, expected)| {
                read_windows_file_identity(&gemini_dir.join(rel))
                    .ok()
                    .is_some_and(|current| current == *expected)
            })
        }
    }

    #[cfg(windows)]
    const FILE_BACKED_AUTH_REL_PATHS: &[&str] = &[
        r"antigravity-cli\antigravity-oauth-token",
        r"antigravity-cli\cache\antigravity-keyring-unavailable",
        "antigravity-oauth-token",
        "jetski-standalone-oauth-token",
        r"cache\antigravity-keyring-unavailable",
    ];

    #[cfg(windows)]
    fn read_windows_file_identity(path: &Path) -> std::io::Result<Option<WindowsFileIdentity>> {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };

        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if !meta.is_file() {
            return Err(std::io::Error::other(format!(
                "unexpected non-file auth path: {}",
                path.display()
            )));
        }
        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(Some(WindowsFileIdentity {
            volume_serial: info.dwVolumeSerialNumber,
            file_index_high: info.nFileIndexHigh,
            file_index_low: info.nFileIndexLow,
            file_size_high: info.nFileSizeHigh,
            file_size_low: info.nFileSizeLow,
            last_write_high: info.ftLastWriteTime.dwHighDateTime,
            last_write_low: info.ftLastWriteTime.dwLowDateTime,
            sha256: hasher.finalize().into(),
        }))
    }

    /// Hard-links only existing file-backed auth files into the disposable
    /// probe `.gemini` directory without copying secrets or widening visibility
    /// to a directory junction. Any non-`NotFound` metadata error, non-file
    /// entry, hard-link error (including cross-volume or access denied), or
    /// concurrent mutation during setup fails closed so the caller returns
    /// `AntigravityNoAnswer`/`Unknown` and preserves last-known-good data.
    #[cfg(windows)]
    fn link_file_backed_auth(
        source_gemini: &Path,
        probe_home: &Path,
        link_file: &impl Fn(&Path, &Path) -> std::io::Result<()>,
    ) -> std::io::Result<Vec<(&'static str, Option<WindowsFileIdentity>)>> {
        let mut identities = Vec::with_capacity(FILE_BACKED_AUTH_REL_PATHS.len());
        let mut probe_gemini_created = false;
        let probe_gemini = probe_home.join(".gemini");

        for &rel in FILE_BACKED_AUTH_REL_PATHS {
            let src = source_gemini.join(rel);
            let before = read_windows_file_identity(&src)?;
            if before.is_some() {
                if !probe_gemini_created {
                    std::fs::create_dir(&probe_gemini)?;
                    probe_gemini_created = true;
                }
                let dst = probe_gemini.join(rel);
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                link_file(&src, &dst)?;
                // Verify the linked file still matches the live source path
                // after linking (detects races between stat and hard-link).
                let after_src = read_windows_file_identity(&src)?;
                let after_dst = read_windows_file_identity(&dst)?;
                if after_src.is_none() || after_src != before || after_dst != after_src {
                    return Err(std::io::Error::other(
                        "file-backed auth changed while preparing probe profile",
                    ));
                }
                identities.push((rel, after_src));
            } else {
                identities.push((rel, None));
            }
        }

        Ok(identities)
    }

    #[cfg(windows)]
    pub(super) fn native_windows_command(
        command: &str,
        env: &LoginShellEnv,
        profile: &WindowsProbeProfile,
    ) -> Command {
        let path = direct_chat_path(env);
        let resolved = if Path::new(command).components().count() == 1 {
            crate::runtime_status::find_executable(command, &path)
                .unwrap_or_else(|| PathBuf::from(command))
        } else {
            PathBuf::from(command)
        };
        let mut process = Command::new(resolved);
        process
            .envs(&env.vars)
            .env_remove("AGY_CLI_CDE_AUTH_ACTION")
            .env("PATH", path)
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .env("AGY_CLI_NONINTERACTIVE_HEADLESS", "true")
            .env("HOME", &profile.home)
            .env("USERPROFILE", &profile.home)
            .env("HOMEPATH", &profile.home_path)
            .current_dir(&profile.cwd)
            // Pipe stdin and drop the write handle right after spawn so stdin is a
            // closed pipe rather than NUL, which satisfies ModeCharDevice.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match &profile.home_drive {
            Some(drive) => {
                process.env("HOMEDRIVE", drive);
            }
            None => {
                process.env_remove("HOMEDRIVE");
            }
        }
        match &profile.source_gemini_dir {
            Some(dir) => {
                process.env("ANTIGRAVITY_GEMINI_DIR", dir);
            }
            None => {
                process.env_remove("ANTIGRAVITY_GEMINI_DIR");
            }
        }
        process
    }

    #[cfg(unix)]
    fn prepare_isolated_fork(command: &mut Command) {
        use std::os::unix::process::CommandExt;

        // Start a dedicated session (`setsid`) so `pgid == pid` for cleanup and
        // `/dev/tty` is detached, preventing `open("/dev/tty")` login prompts.
        // Do not combine with `process_group(0)`, which runs earlier and makes
        // `setsid()` fail with `EPERM`.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    #[cfg(not(unix))]
    fn prepare_isolated_fork(command: &mut Command) {
        crate::session::process::prepare_headless_fork(command);
    }
}

fn looks_like_sign_in(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("not authenticated")
        || lower.contains("unauthenticated")
        || lower.contains("not logged in")
        || lower.contains("not signed in")
        || lower.contains("please log in")
        || lower.contains("please sign in")
        || lower.contains("agy login")
        || lower.contains("authentication required")
}

/// Native-Windows transient transport/proxy/storage errors that must take
/// precedence over sign-in matching (for example, HTTP 407 `Proxy
/// Authentication Required` contains the substring `authentication required`).
fn windows_looks_like_transient_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("could not verify saved credentials")
        || lower.contains("proxy authentication required")
        || lower.contains("proxyconnect")
        || lower.contains("407 ")
        || lower.contains("status 407")
        || lower.contains("dial tcp")
        || lower.contains("connection refused")
        || lower.contains("no such host")
        || lower.contains("i/o timeout")
        || lower.contains("tls handshake timeout")
        || lower.contains("failed to initialize token storage")
}

/// Native-Windows confirmed auth/credential failure classifier, strictly
/// subordinated to [`windows_looks_like_transient_error`].
fn windows_looks_like_sign_in(text: &str) -> bool {
    if windows_looks_like_transient_error(text) {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    looks_like_sign_in(&lower)
        || lower.contains("failed to unmarshal token")
        || lower.contains("unrecognized saved credential format")
        || lower.contains("saved token invalid")
}

pub(crate) fn parse_antigravity_output(
    stdout: &[u8],
) -> Result<Vec<UsageWindow>, UnavailableReason> {
    if let Ok(value) = serde_json::from_slice::<Value>(stdout) {
        return parse_antigravity(&value);
    }
    let text = String::from_utf8_lossy(stdout);
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if trimmed.starts_with('{') {
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                return parse_antigravity(&value);
            }
        }
    }
    if looks_like_sign_in(&text) {
        return Err(UnavailableReason::SignIn);
    }
    Err(UnavailableReason::InvalidResponse)
}

pub(crate) fn parse_antigravity(value: &Value) -> Result<Vec<UsageWindow>, UnavailableReason> {
    if value.pointer("/command/name").and_then(Value::as_str) != Some("usage") {
        return Err(UnavailableReason::InvalidResponse);
    }
    if value.pointer("/status").and_then(Value::as_str) != Some("SUCCESS") {
        let error_text = value
            .get("error")
            .and_then(|err| {
                err.as_str()
                    .or_else(|| err.get("message").and_then(Value::as_str))
            })
            .unwrap_or_default();
        if looks_like_sign_in(error_text) {
            return Err(UnavailableReason::SignIn);
        }
        return Err(UnavailableReason::InvalidResponse);
    }

    let groups = value
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .ok_or(UnavailableReason::InvalidResponse)?;

    let mut windows = Vec::new();
    for group in groups {
        let Some(group_name) = group
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        collect_group_windows(group_name, buckets, &mut windows)?;
    }

    if windows.is_empty() {
        return Err(UnavailableReason::InvalidResponse);
    }
    Ok(windows)
}

fn collect_group_windows(
    group_name: &str,
    buckets: &[Value],
    windows: &mut Vec<UsageWindow>,
) -> Result<(), UnavailableReason> {
    // Emit `5 hours` above `Week` inside each pool regardless of wire order.
    let mut five_hour = None;
    let mut weekly = None;
    for bucket in buckets {
        let Some(window_type) = bucket.get("window").and_then(Value::as_str) else {
            continue;
        };
        let Some(remaining) = bucket.get("remaining_fraction").and_then(Value::as_f64) else {
            continue;
        };
        if !remaining.is_finite() || !(0.0..=1.0).contains(&remaining) {
            return Err(UnavailableReason::InvalidResponse);
        }
        let used_percent = ((1.0 - remaining) * 100.0).clamp(0.0, 100.0);
        let resets_at = parse_timestamp(bucket.get("reset_time"));
        match window_type {
            "5h" => {
                five_hour = Some(UsageWindow {
                    name: format!("{group_name} · 5 hours used"),
                    used_percent,
                    resets_at,
                });
            }
            "weekly" => {
                weekly = Some(UsageWindow {
                    name: format!("{group_name} · Week used"),
                    used_percent,
                    resets_at,
                });
            }
            _ => {}
        }
    }
    windows.extend(five_hour);
    windows.extend(weekly);
    Ok(())
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
