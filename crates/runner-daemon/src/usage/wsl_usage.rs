use super::*;

#[derive(Default)]
pub(super) struct WslReadings {
    pub identity: Option<(String, String)>,
    pub results: Vec<(Runtime, Result<UsageReading, UnavailableReason>)>,
}

pub(super) fn cached_wsl_identity(pool: &crate::db::DbPool) -> Option<(String, String)> {
    let distro = crate::wsl::WslService::new()
        .default_lxss()
        .filter(|d| d.is_wsl2() && d.interop_flag_enabled())?
        .name;
    let user = crate::db::wsl_discovery_lkg(pool)
        .ok()?
        .remove(&distro)?
        .user?;
    Some((distro, user))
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
        readings.identity = cached_wsl_identity(&core.db);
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
        readings.identity = cached_wsl_identity(&core.db);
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
            .resolve_command_in_wsl(&env, runtime, catalog.command)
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
            Runtime::Antigravity => crate::runtimes::antigravity::usage::fetch_wsl(build),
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
    use crate::runtimes::claude_code::usage::{fetch_token, parse_credentials};
    let folder = env
        .env
        .get("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("{}/.claude", env.linux_home));
    if !folder.starts_with('/') {
        return Err(UnavailableReason::SignIn);
    }
    // Read as the Linux user. Neither the bearer token nor the credentials
    // document belongs on a command line, in a log or in the quota cache.
    let file = format!("{folder}/.credentials.json");
    let out = core
        .wsl
        .run_wsl_command(env, "/bin/cat", &[&file], FETCH_TIMEOUT)
        .map_err(|_| UnavailableReason::ClaudeUnreachable)?;
    if !out.status.success() {
        return Err(UnavailableReason::SignIn);
    }
    fetch_token(&LoginShellEnv::default(), parse_credentials(&out.stdout)?).map(Into::into)
}
