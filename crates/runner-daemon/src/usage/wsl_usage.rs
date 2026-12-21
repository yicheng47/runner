use super::*;

#[derive(Default)]
pub(super) struct WslReadings {
    pub identity: Option<(String, String)>,
    pub results: Vec<(Runtime, Result<UsageReading, UnavailableReason>)>,
}

pub(super) fn cached_wsl_identity(
    wsl: &crate::wsl::WslService,
    pool: &crate::db::DbPool,
) -> Option<(String, String)> {
    let distro = wsl
        .default_lxss()
        .filter(|d| d.is_wsl2() && d.interop_flag_enabled())?
        .name;
    let user = crate::db::wsl_discovery_lkg(pool)
        .ok()?
        .remove(&distro)?
        .user?;
    Some((distro, user))
}

/// Resolves the Linux Claude configuration directory inside WSL2, expanding `~`
/// and `~/` against `env.linux_home` (#988 SF-11).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn resolve_wsl_claude_config_dir(env: &crate::wsl::WslSessionEnv) -> Option<String> {
    let home = env.linux_home.trim().trim_end_matches('/');
    let resolved = match env
        .env
        .get("CLAUDE_CONFIG_DIR")
        .map(String::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        None => {
            if home.starts_with('/') {
                format!("{home}/.claude")
            } else {
                return None;
            }
        }
        Some("~") => env.linux_home.trim().to_owned(),
        Some(raw) if raw.starts_with("~/") => {
            if home.starts_with('/') {
                format!("{home}/{}", &raw[2..])
            } else {
                return None;
            }
        }
        Some(raw) => raw.to_owned(),
    };
    resolved.starts_with('/').then_some(resolved)
}

/// Sentinel exit code emitted by the WSL Claude credentials reader when
/// `.credentials.json` does not exist inside a readable config directory (#988 SF-11).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const CLAUDE_CREDS_MISSING_EXIT: i32 = 44;

/// Sentinel line appended after `cat` succeeds so mid-read truncation or torn
/// pipes on distro stop are never misread as signed-out credentials (#988 SF-11).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const CLAUDE_CREDS_EOF_MARKER: &str = "__RUNNER_CLAUDE_CREDS_EOF__";

/// POSIX `/bin/sh` helper that checks parent-directory readability (exit 45 if
/// inaccessible) before distinguishing a confirmed missing credentials file
/// (exit 44) from transient `wsl.exe` / I/O / distro-stop failures (#988 SF-11).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const CLAUDE_CREDS_READ_SCRIPT: &str =
    "dir=\"$(dirname -- \"$1\")\"; [ -r \"$dir\" ] && [ -x \"$dir\" ] || exit 45; [ -e \"$1\" ] || exit 44; /bin/cat -- \"$1\" && printf '\\n__RUNNER_CLAUDE_CREDS_EOF__\\n'";

fn strip_claude_creds_eof_marker(stdout: &[u8]) -> Option<&[u8]> {
    let suffix = format!("\n{CLAUDE_CREDS_EOF_MARKER}\n");
    if let Some(body) = stdout.strip_suffix(suffix.as_bytes()) {
        return Some(body);
    }
    let crlf_suffix = format!("\r\n{CLAUDE_CREDS_EOF_MARKER}\r\n");
    stdout.strip_suffix(crlf_suffix.as_bytes())
}

/// Decodes and classifies the WSL Claude credentials probe end-to-end so distro
/// stops, inaccessible directories, truncated output, and corrupt/mid-write JSON
/// return `ClaudeUnreachable` (preserving LKG) instead of `SignIn` (#988 SF-11).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn decode_wsl_claude_credentials_probe(
    distro_running: bool,
    exit_code: Option<i32>,
    stdout: &[u8],
) -> Result<String, UnavailableReason> {
    if !distro_running {
        return Err(UnavailableReason::ClaudeUnreachable);
    }
    if exit_code == Some(CLAUDE_CREDS_MISSING_EXIT) {
        return Err(UnavailableReason::SignIn);
    }
    if exit_code != Some(0) {
        return Err(UnavailableReason::ClaudeUnreachable);
    }
    let body = strip_claude_creds_eof_marker(stdout).ok_or(UnavailableReason::ClaudeUnreachable)?;
    // Preserve LKG when the file is empty or syntactically incomplete/corrupt
    // (e.g. concurrent token refresh or truncated read); only a valid JSON
    // document lacking an OAuth token is treated as confirmed signed-out.
    let _: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| UnavailableReason::ClaudeUnreachable)?;
    crate::runtimes::claude_code::usage::parse_credentials(body)
}

#[cfg(not(windows))]
pub(super) fn fetch(_: &AppCore, _: &HashSet<Runtime>, _: &[Runtime]) -> WslReadings {
    WslReadings::default()
}

#[cfg(windows)]
pub(super) fn fetch(
    core: &AppCore,
    configured: &HashSet<Runtime>,
    enabled: &[Runtime],
) -> WslReadings {
    let mut readings = WslReadings::default();
    let mut targets = enabled
        .iter()
        .copied()
        .filter(|r| configured.contains(r) && crate::runtimes::adapter(*r).usage().is_some())
        .peekable();
    if targets.peek().is_none() {
        readings.identity = cached_wsl_identity(&core.wsl, &core.db);
        return readings;
    }
    let Some(distro) = core
        .wsl
        .default_lxss()
        .filter(|d| d.is_wsl2() && d.interop_flag_enabled())
    else {
        return readings;
    };
    let Some(env) = core.wsl.usage_env(&distro.name) else {
        readings.identity = cached_wsl_identity(&core.wsl, &core.db);
        return readings;
    };
    readings.identity = Some((env.distro.clone(), env.user.clone()));
    for runtime in targets {
        if !core.wsl.is_distro_running(&env.distro) {
            break;
        }
        let Some(catalog) = crate::runtimes::adapter(runtime).catalog() else {
            continue;
        };
        let Ok(probe) = core
            .wsl
            .resolve_cached_command_in_wsl(&env, runtime, catalog.command)
        else {
            continue;
        };
        let Some(path) = probe.detected_path else {
            continue;
        };
        if !core.wsl.is_distro_running(&env.distro) {
            break;
        }
        let build = |check| crate::wsl::usage_command(&env, runtime, &path, check);
        let reading = match runtime {
            Runtime::Codex => {
                crate::runtimes::codex::usage::fetch_process(build(false), FETCH_TIMEOUT)
            }
            Runtime::Antigravity => crate::runtimes::antigravity::usage::fetch_wsl(build, || {
                core.wsl.is_distro_running(&env.distro)
            }),
            Runtime::ClaudeCode => fetch_claude(core, &env),
            _ => continue,
        };
        readings.results.push((runtime, reading));
    }
    readings
}

#[cfg(windows)]
fn fetch_claude(
    core: &AppCore,
    env: &crate::wsl::WslSessionEnv,
) -> Result<UsageReading, UnavailableReason> {
    use crate::runtimes::claude_code::usage::fetch_token;
    let Some(folder) = resolve_wsl_claude_config_dir(env) else {
        return Err(UnavailableReason::SignIn);
    };
    // Read as the Linux user. Neither the bearer token nor the credentials
    // document belongs on a command line, in a log or in the quota cache.
    let file = format!("{}/.credentials.json", folder.trim_end_matches('/'));
    let out = core
        .wsl
        .run_wsl_command(
            env,
            "/bin/sh",
            &["-c", CLAUDE_CREDS_READ_SCRIPT, "runner-claude-creds", &file],
            FETCH_TIMEOUT,
        )
        .map_err(|_| UnavailableReason::ClaudeUnreachable)?;
    let token = decode_wsl_claude_credentials_probe(
        core.wsl.is_distro_running(&env.distro),
        out.status.code(),
        &out.stdout,
    )?;
    let host_env = core
        .runtime_shell_env
        .read()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    fetch_token(&host_env, token).map(Into::into)
}
