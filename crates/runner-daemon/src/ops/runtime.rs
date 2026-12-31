use crate::model::Runtime;
use std::collections::HashMap;
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::runtime_status::{
    installer_program, installer_tool, OverrideValidationError, RuntimeCommandSource,
    RuntimeStatusResponse,
};
use crate::AppCore;

pub use runner_core::protocol::runtime::RuntimeDefinition;

pub use runner_core::protocol::runtime::RuntimeCatalogOption;

pub use runner_core::protocol::runtime::RuntimeCatalogEntry;

pub fn runtime_list() -> Vec<RuntimeDefinition> {
    crate::runtimes::catalogs()
        .iter()
        .map(|runtime| RuntimeDefinition {
            name: runtime.name,
            display_name: runtime.display_name.to_string(),
            command: runtime.command.to_string(),
            native_fork: runtime.native_fork,
        })
        .collect()
}

use runner_core::protocol::runtime::{RuntimeRowState, RuntimeSignInStatus};
use runner_core::protocol::usage::UnavailableReason;

pub(crate) fn runtime_status_list_base(state: &AppCore) -> Result<RuntimeStatusResponse> {
    let wsl = state
        .wsl
        .status_snapshot_with_events(&state.db, false, Some(&state.events));
    drain_queued_wsl_models(state, wsl.as_ref());
    runtime_status_list_with_wsl_snapshot(state, wsl)
}

fn runtime_status_list_with_wsl_snapshot(
    state: &AppCore,
    wsl: Option<runner_core::protocol::runtime::WslStatusSnapshot>,
) -> Result<RuntimeStatusResponse> {
    let status = crate::runtime_status::status_list_with_wsl(
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
        Some(&state.events),
        wsl,
    )?;
    for runtime in &status.runtimes {
        let ready = if runtime.wsl_supported
            && runtime.execution_preference == runner_core::wsl_paths::ExecutionPreference::Wsl2
        {
            runtime
                .wsl
                .as_ref()
                .is_some_and(|probe| probe.installed_version.is_some() && !probe.below_minimum)
        } else {
            runtime.installed_version.is_some() && !runtime.below_minimum
        };
        if ready {
            state
                .sessions
                .clear_obsolete_startup_errors(runtime.name, &state.session_events());
        }
    }
    Ok(status)
}

pub fn runtime_status_list(state: &AppCore) -> Result<RuntimeStatusResponse> {
    let mut response = runtime_status_list_base(state)?;
    populate_sign_in_statuses(state, &mut response, false);
    Ok(response)
}

/// Like [`runtime_status_list`], preserving non-Windows and Claude Code
/// single-account sign-in refresh on cold usage fetches while suppressing
/// duplicate standalone Windows Antigravity `login --status` spawns during
/// `UsageService::fetch`.
pub(crate) fn runtime_status_list_for_usage(state: &AppCore) -> Result<RuntimeStatusResponse> {
    let mut response = runtime_status_list_base(state)?;
    populate_sign_in_statuses(state, &mut response, true);
    Ok(response)
}

fn populate_sign_in_statuses(
    state: &AppCore,
    response: &mut RuntimeStatusResponse,
    suppress_windows_agy_probe: bool,
) {
    let shell_env = state
        .runtime_shell_env
        .read()
        .map(|env| env.clone())
        .unwrap_or_default();
    let usage = state.usage.snapshot();
    for entry in &mut response.runtimes {
        // Sign-in probes read host Windows credentials/CLIs; never leak host
        // sign-in state onto runtimes configured for WSL2 (#988).
        if entry.wsl_supported
            && entry.execution_preference == runner_core::wsl_paths::ExecutionPreference::Wsl2
        {
            entry.sign_in = RuntimeSignInStatus::Unknown;
            continue;
        }
        let installed = matches!(
            entry.state,
            RuntimeRowState::Detected | RuntimeRowState::Override
        );
        if !installed {
            entry.sign_in = RuntimeSignInStatus::Unknown;
            continue;
        }
        entry.sign_in = match entry.name {
            Runtime::ClaudeCode => claude_sign_in_status(state, &shell_env.vars, &usage),
            Runtime::Codex => codex_sign_in_status(&shell_env.vars, &usage),
            Runtime::Antigravity => antigravity_sign_in_status(
                state,
                entry.effective_command.as_deref(),
                &shell_env,
                &usage,
                suppress_windows_agy_probe,
            ),
            _ => RuntimeSignInStatus::Unknown,
        };
    }
}

fn usage_sign_in_status(
    usage: &runner_core::protocol::UsageSnapshot,
    runtime: Runtime,
) -> Option<RuntimeSignInStatus> {
    let entry = usage.runtimes.get(&runtime)?;
    if entry.value.is_some() {
        Some(RuntimeSignInStatus::SignedIn)
    } else if entry.error == Some(UnavailableReason::SignIn) {
        Some(RuntimeSignInStatus::SignInNeeded)
    } else {
        None
    }
}

fn claude_sign_in_status(
    state: &AppCore,
    shell_vars: &std::collections::BTreeMap<String, String>,
    usage: &runner_core::protocol::UsageSnapshot,
) -> RuntimeSignInStatus {
    match crate::runtimes::claude_code::accounts::active_sign_in_status(state, shell_vars) {
        Some(RuntimeSignInStatus::Unknown) => {
            // An earlier `claude auth status` probe errored and was cached;
            // avoid re-spawning it whenever `runtime/changed` reloads the list.
            usage_sign_in_status(usage, Runtime::ClaudeCode).unwrap_or(RuntimeSignInStatus::Unknown)
        }
        Some(status) => status,
        None => {
            if let Some(status) = usage_sign_in_status(usage, Runtime::ClaudeCode) {
                return status;
            }
            // Kick off a single background `claude auth status` check on native
            // single-account setups when no cached sign-in status is available yet.
            crate::runtimes::claude_code::accounts::refresh(state);
            RuntimeSignInStatus::Unknown
        }
    }
}

fn codex_sign_in_status(
    shell_vars: &std::collections::BTreeMap<String, String>,
    usage: &runner_core::protocol::UsageSnapshot,
) -> RuntimeSignInStatus {
    if shell_vars
        .get("OPENAI_API_KEY")
        .is_some_and(|value| !value.trim().is_empty())
    {
        return RuntimeSignInStatus::SignedIn;
    }
    if let Some(status) = usage_sign_in_status(usage, Runtime::Codex) {
        return status;
    }
    let codex_home = shell_vars
        .get("CODEX_HOME")
        .filter(|value| !value.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            shell_vars
                .get("HOME")
                .filter(|value| !value.trim().is_empty())
                .map(|home| std::path::Path::new(home).join(".codex"))
        })
        .or_else(|| runner_core::app_paths::home_dir().map(|home| home.join(".codex")));
    if let Some(codex_home) = codex_home {
        if let Ok(raw) = std::fs::read_to_string(codex_home.join("auth.json")) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) {
                let has_key = json
                    .get("OPENAI_API_KEY")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty());
                let has_tokens = json
                    .get("tokens")
                    .and_then(serde_json::Value::as_object)
                    .is_some_and(|tokens| {
                        ["access_token", "refresh_token", "id_token"]
                            .into_iter()
                            .any(|field| {
                                tokens
                                    .get(field)
                                    .and_then(serde_json::Value::as_str)
                                    .is_some_and(|value| !value.trim().is_empty())
                            })
                    });
                if has_key || has_tokens {
                    return RuntimeSignInStatus::SignedIn;
                }
            }
        }
    }
    RuntimeSignInStatus::Unknown
}

fn antigravity_usage_sign_in_status(
    usage: &runner_core::protocol::UsageSnapshot,
) -> Option<RuntimeSignInStatus> {
    #[cfg(windows)]
    if usage
        .runtimes
        .get(&Runtime::Antigravity)
        .is_some_and(|entry| entry.error == Some(UnavailableReason::SignIn))
    {
        return Some(RuntimeSignInStatus::SignInNeeded);
    }
    usage_sign_in_status(usage, Runtime::Antigravity)
}

fn antigravity_sign_in_status(
    state: &AppCore,
    effective_command: Option<&str>,
    shell_env: &crate::shell_path::LoginShellEnv,
    usage: &runner_core::protocol::UsageSnapshot,
    suppress_windows_probe: bool,
) -> RuntimeSignInStatus {
    #[cfg(windows)]
    if let Some(command) = effective_command {
        if !suppress_windows_probe && state.usage.take_antigravity_sign_in_recheck() {
            state
                .usage
                .request_antigravity_sign_in_probe(state.clone(), command.to_owned(), true);
            // Keep any confirmed cached verdict for this command while the
            // forced recheck runs so retained LKG cannot flip `SignInNeeded`
            // back to `SignedIn`.
            if let Some(
                status @ (RuntimeSignInStatus::SignedIn | RuntimeSignInStatus::SignInNeeded),
            ) = state.usage.antigravity_sign_in_cached(command)
            {
                return status;
            }
            return antigravity_usage_sign_in_status(usage).unwrap_or(RuntimeSignInStatus::Unknown);
        }
        match state.usage.antigravity_sign_in_cached(command) {
            Some(RuntimeSignInStatus::Unknown) => {
                // An earlier `agy login --status` probe failed or was unsupported
                // and was cached; avoid re-spawning on every `runtime/changed`.
                if let Some(status) = antigravity_usage_sign_in_status(usage) {
                    return status;
                }
                return if crate::runtimes::antigravity::usage::has_stored_credential(shell_env) {
                    RuntimeSignInStatus::SignedIn
                } else {
                    RuntimeSignInStatus::Unknown
                };
            }
            Some(status) => return status,
            None => {
                if let Some(status) = antigravity_usage_sign_in_status(usage) {
                    return status;
                }
                if crate::runtimes::antigravity::usage::has_stored_credential(shell_env) {
                    return RuntimeSignInStatus::SignedIn;
                }
                if !suppress_windows_probe {
                    // Kick off a single background `agy login --status` check on
                    // native Windows when no cached sign-in, LKG, or file token
                    // exists (for example, Credential Manager sign-in with usage
                    // unchecked).
                    state.usage.request_antigravity_sign_in_probe(
                        state.clone(),
                        command.to_owned(),
                        false,
                    );
                }
                return RuntimeSignInStatus::Unknown;
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (state, effective_command, suppress_windows_probe);
    if let Some(status) = antigravity_usage_sign_in_status(usage) {
        return status;
    }
    if crate::runtimes::antigravity::usage::has_stored_credential(shell_env) {
        return RuntimeSignInStatus::SignedIn;
    }
    RuntimeSignInStatus::Unknown
}

pub fn runtime_set_launch_option(
    state: &AppCore,
    runtime: Runtime,
    option: runner_core::protocol::runtime::RuntimeLaunchOption,
    enabled: bool,
) -> Result<RuntimeStatusResponse> {
    if !option.supported(runtime) {
        return Err(Error::msg("launch option is not supported by this runtime"));
    }
    crate::db::set_runtime_launch_option(&state.db, runtime, option, enabled)?;
    state.events.emit("runtime/changed", &());
    runtime_status_list(state)
}

/// Persists a runtime's host-local Windows execution preference (`Native` | `Wsl2`, #988).
pub fn runtime_set_execution_preference(
    state: &AppCore,
    runtime: Runtime,
    preference: runner_core::wsl_paths::ExecutionPreference,
) -> Result<RuntimeStatusResponse> {
    if !preference.is_native() {
        if !cfg!(windows) {
            return Err(Error::msg("WSL2 execution is only supported on Windows."));
        }
        if !runner_core::wsl_paths::wsl_v1_supported(runtime) {
            return Err(Error::msg(format!(
                "{runtime} does not support WSL2 execution yet."
            )));
        }
    }
    crate::db::set_runtime_execution_preference(&state.db, runtime, preference)?;
    state
        .usage
        .sync_execution_preference(state, runtime, preference);
    if !preference.is_native() {
        crate::runtime_status::models::request_wsl(
            &state.db,
            &state.wsl,
            &state.runtime_discovery,
            &state.events,
            &[runtime],
            false,
        );
    }
    state.events.emit("runtime/changed", &());
    runtime_status_list(state)
}

/// Explicitly wakes the default WSL2 distribution (if stopped) and refreshes
/// cached WSL2 runtime discovery and models for **Settings → Agents** (`Wake & refresh`, #988).
pub fn runtime_wsl_wake_refresh(state: &AppCore) -> Result<RuntimeStatusResponse> {
    let wsl = state
        .wsl
        .status_snapshot_with_events(&state.db, true, Some(&state.events));
    crate::runtime_status::models::request_wsl(
        &state.db,
        &state.wsl,
        &state.runtime_discovery,
        &state.events,
        &model_discovery_runtimes(),
        true,
    );
    state.events.emit("runtime/changed", &());
    let mut response = runtime_status_list_with_wsl_snapshot(state, wsl)?;
    if response.runtimes.iter().any(|r| {
        !r.execution_preference.is_native() && crate::runtimes::adapter(r.name).usage().is_some()
    }) {
        state.usage.request_account_refresh(state.clone());
    }
    populate_sign_in_statuses(state, &mut response, false);
    Ok(response)
}

pub fn runtime_command_preview(
    state: &AppCore,
    runtime: Runtime,
    mission: bool,
) -> Result<runner_core::protocol::runtime::RuntimeCommandPreview> {
    let status_resp = runtime_status_list(state)?;
    let wsl_snapshot = status_resp.wsl.clone();
    let entry = status_resp
        .runtimes
        .into_iter()
        .find(|entry| entry.name == runtime)
        .ok_or_else(|| Error::msg(format!("unknown runtime: {runtime}")))?;
    let wsl_active = entry.wsl_supported
        && entry.execution_preference == runner_core::wsl_paths::ExecutionPreference::Wsl2;
    let command = if wsl_active {
        entry
            .wsl
            .as_ref()
            .and_then(|probe| probe.detected_path.clone())
            .unwrap_or(entry.command)
    } else {
        entry.effective_command.unwrap_or(entry.command)
    };
    let options = crate::db::runtime_launch_options(&state.db)?
        .get(runtime.key())
        .cloned()
        .unwrap_or_default();
    let env = if wsl_active {
        std::collections::BTreeMap::new()
    } else {
        state
            .runtime_shell_env
            .read()
            .map_err(|_| Error::msg("runtime shell environment lock poisoned"))?
            .vars
            .clone()
    };
    let words = crate::runtimes::custom_flags::parse_lossy(&options.custom_flags);
    let opencode_native_preview = runtime == Runtime::OpenCode
        && crate::runtimes::custom_flags::detect_prompt_conflict(
            Some(Runtime::OpenCode),
            &words,
            &[],
            &env,
        )
        .is_none();
    let wsl_preview_target = wsl_active.then(|| {
        let distro = wsl_snapshot
            .as_ref()
            .and_then(|w| w.distro.clone())
            .unwrap_or_else(|| "WSL2".to_owned());
        let user = wsl_snapshot
            .as_ref()
            .and_then(|w| w.user.clone())
            .unwrap_or_else(|| "user".to_owned());
        let linux_home = wsl_snapshot
            .as_ref()
            .and_then(|w| w.linux_home.clone())
            .unwrap_or_else(|| format!("/home/{user}"));
        let automount_root = wsl_snapshot
            .as_ref()
            .map(|w| w.automount_root.clone())
            .unwrap_or_else(|| runner_core::wsl_paths::DEFAULT_AUTOMOUNT_ROOT.to_owned());
        crate::runtimes::RuntimeTargetContext {
            target_os: crate::runtimes::TargetOs::Linux,
            execution_target: runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, user },
            target_home: Some(linux_home),
            target_cwd: Some("<linux cwd>".to_owned()),
            host_home: None,
            host_cwd: None,
            target_session_dir: Some("<wsl session dir>".to_owned()),
            host_session_dir: None,
            target_runner_exe: Some("runner".to_owned()),
            automount_root,
            captured_env: std::collections::BTreeMap::new(),
        }
    });
    let mut preview = state.sessions.command_preview_for_target(
        runtime,
        &command,
        mission,
        &options,
        &state.app_data_dir,
        env,
        wsl_preview_target.as_ref(),
    );
    if !words.is_empty() && !wsl_active {
        let listed = crate::runtime_status::versions::probe_help_flags(
            runtime,
            &state.db,
            &state.runtime_shell_env,
            &state.runtime_discovery,
        );
        preview.custom_flags_warning =
            crate::runtimes::custom_flags::help_flag_warning(runtime, &words, listed.as_ref());
    }
    if runtime == Runtime::ClaudeCode && !wsl_active {
        let accounts = crate::runtimes::claude_code::accounts::load(&state.db)?;
        if let Some(account) = accounts.accounts.iter().find(|account| {
            accounts.accounts.len() > 1 && account.id == accounts.active_id && !account.native
        }) {
            preview.lines.insert(
                0,
                runner_core::protocol::runtime::RuntimeCommandLine {
                    command: format!("CLAUDE_CONFIG_DIR={}", account.folder),
                    note: runner_core::protocol::runtime::RuntimeCommandNote::ActiveAccount {
                        name: account.name.clone(),
                    },
                    option: None,
                },
            );
        }
    }
    if opencode_native_preview {
        preview.lines.insert(
            0,
            runner_core::protocol::runtime::RuntimeCommandLine {
                command: r#"OPENCODE_CONFIG_CONTENT={"update":"disable","instructions":["<role instruction file>"],…}"#.into(),
                note: runner_core::protocol::runtime::RuntimeCommandNote::FromRole,
                option: None,
            },
        );
    }
    Ok(preview)
}

pub fn runtime_set_override(
    state: &AppCore,
    runtime: Runtime,
    path: &str,
) -> std::result::Result<RuntimeStatusResponse, OverrideValidationError> {
    let path = path.trim();
    if crate::runtimes::adapter(runtime).catalog().is_none() {
        return Err(OverrideValidationError {
            code: "unknown_runtime".into(),
            message: format!("Unknown runtime: {runtime}."),
        });
    }
    let previous = crate::runtime_status::versions::installed_command(
        runtime,
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
    );
    if path.is_empty() {
        crate::db::set_runtime_override(&state.db, runtime.key(), None)
            .map_err(persistence_error)?;
        if let Ok(mut discovery) = state.runtime_discovery.write() {
            discovery.versions.clear_runtime_probe(runtime);
            discovery.pending_install_recovery.remove(&runtime);
        }
    } else {
        let shell_env = state
            .runtime_shell_env
            .read()
            .map(|env| env.clone())
            .unwrap_or_default();
        let validated =
            crate::runtime_status::validate_and_probe_override(runtime, path, &shell_env)?;
        crate::db::set_runtime_override(&state.db, runtime.key(), Some(path))
            .map_err(persistence_error)?;
        if let Ok(mut discovery) = state.runtime_discovery.write() {
            discovery.pending_install_recovery.remove(&runtime);
            if let Some(validated) = validated.as_ref() {
                discovery.versions.record_override_probe(
                    runtime,
                    path.to_owned(),
                    validated.fingerprint.clone(),
                    validated.version.clone(),
                );
            }
        }
        if let Some(validated) = validated {
            let min_version = crate::runtimes::adapter(runtime)
                .catalog()
                .and_then(|catalog| catalog.min_version);
            if validated.version.is_some()
                && !crate::runtime_status::versions::below_minimum(
                    validated.version.as_deref(),
                    min_version,
                )
            {
                state
                    .sessions
                    .clear_obsolete_startup_errors(runtime, &state.session_events());
            }
        }
        log::info!("runtime override saved: runtime={runtime} path={path}");
    }
    invalidate_override_help_flags(state, runtime, previous.as_deref());
    #[cfg(windows)]
    if runtime == Runtime::Antigravity {
        state.usage.invalidate_antigravity_sign_in();
    }
    state.events.emit("runtime/changed", &());
    request_version_probe(state, runtime);
    runtime_status_list(state).map_err(persistence_error)
}

pub fn runtime_set_custom_flags(
    state: &AppCore,
    runtime: Runtime,
    raw_flags: &str,
) -> std::result::Result<
    runner_core::protocol::runtime::RuntimeCustomFlagsResponse,
    runner_core::protocol::runtime::CustomFlagsValidationError,
> {
    use runner_core::protocol::runtime::{CustomFlagsValidationError, RuntimeCustomFlagsResponse};
    if crate::runtimes::adapter(runtime).catalog().is_none() {
        return Err(CustomFlagsValidationError {
            code: "unknown_runtime".into(),
            message: format!("Unknown runtime: {runtime}."),
        });
    }
    let wsl_active = cfg!(windows)
        && runner_core::wsl_paths::wsl_v1_supported(runtime)
        && crate::db::runtime_execution_preferences(&state.db)
            .ok()
            .and_then(|prefs| prefs.get(runtime.key()).copied())
            == Some(runner_core::wsl_paths::ExecutionPreference::Wsl2);
    let (words, warning) =
        crate::runtimes::custom_flags::validate_save(runtime, raw_flags, || {
            if wsl_active {
                None
            } else {
                crate::runtime_status::versions::probe_help_flags(
                    runtime,
                    &state.db,
                    &state.runtime_shell_env,
                    &state.runtime_discovery,
                )
            }
        })?;
    let to_save = if words.is_empty() { "" } else { raw_flags };
    crate::db::set_runtime_custom_flags(&state.db, runtime, to_save).map_err(|error| {
        CustomFlagsValidationError {
            code: "persistence_failed".into(),
            message: error.to_string(),
        }
    })?;
    log::info!(
        "runtime custom flags updated: runtime={runtime} empty={} warning={}",
        to_save.is_empty(),
        warning.is_some()
    );
    state.events.emit("runtime/changed", &());
    let status = runtime_status_list(state).map_err(|error| CustomFlagsValidationError {
        code: "persistence_failed".into(),
        message: error.to_string(),
    })?;
    Ok(RuntimeCustomFlagsResponse { status, warning })
}

pub fn runtime_clear_override(state: &AppCore, runtime: Runtime) -> Result<RuntimeStatusResponse> {
    if crate::runtimes::adapter(runtime).catalog().is_none() {
        return Err(Error::msg(format!("unknown runtime: {runtime}")));
    }
    let previous = crate::runtime_status::versions::installed_command(
        runtime,
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
    );
    crate::db::set_runtime_override(&state.db, runtime.key(), None)?;
    if let Ok(mut discovery) = state.runtime_discovery.write() {
        discovery.versions.clear_runtime_probe(runtime);
        discovery.pending_install_recovery.remove(&runtime);
    }
    invalidate_override_help_flags(state, runtime, previous.as_deref());
    #[cfg(windows)]
    if runtime == Runtime::Antigravity {
        state.usage.invalidate_antigravity_sign_in();
    }
    log::info!("runtime override cleared: runtime={runtime}");
    state.events.emit("runtime/changed", &());
    request_version_probe(state, runtime);
    runtime_status_list(state)
}

fn invalidate_override_help_flags(state: &AppCore, runtime: Runtime, previous: Option<&str>) {
    if let Some(command) = previous {
        crate::runtime_status::versions::clear_help_flags(&state.runtime_discovery, Some(command));
    }
    if let Some(current) = crate::runtime_status::versions::installed_command(
        runtime,
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
    ) {
        if previous != Some(current.as_str()) {
            crate::runtime_status::versions::clear_help_flags(
                &state.runtime_discovery,
                Some(&current),
            );
        }
    }
}

fn request_version_probe(state: &AppCore, runtime: Runtime) {
    crate::runtime_status::versions::request_probes(
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
        &state.events,
        &[runtime],
        false,
    );
}

/// Probes one runtime's installed version on the calling thread, after its
/// update exits, and returns it. The Agents pane hears `runtime/changed`.
pub fn runtime_probe_version(state: &AppCore, runtime: Runtime) -> Option<String> {
    crate::runtime_status::versions::probe_now(
        runtime,
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
        &state.events,
    )
}

/// Checks each installed, updatable runtime's latest-version source (npm
/// registry or HTTPS release manifest) off the calling thread. Answers are
/// cached for six hours per app run; `force` skips the cache. Failures leave
/// the rows showing versions only. Installed versions are refreshed even when
/// remote answers are cached.
pub fn runtime_check_updates(state: &AppCore, force: bool) {
    crate::runtime_status::versions::request_latest(
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
        &state.events,
        force,
    );
}

fn installer_args(
    runtime: Runtime,
    installer: runner_core::protocol::RuntimeInstaller,
    windows: bool,
    use_shell_path: bool,
) -> Vec<String> {
    use runner_core::protocol::WindowsInstaller;
    if !windows {
        let mut pipeline = installer.command(false);
        if runtime == Runtime::Pi {
            // pi reads earlier prompts from /dev/tty but offers to exec pi only on a TTY stdout.
            pipeline.push_str(" | cat");
        }
        if use_shell_path {
            pipeline = format!(
                "export PATH=\"$RUNNER_INSTALL_PATH\"; unset RUNNER_INSTALL_PATH; {pipeline}"
            );
        }
        return vec!["-o".into(), "pipefail".into(), "-c".into(), pipeline];
    }
    match installer.windows {
        WindowsInstaller::PowerShell(command) => {
            let path = if use_shell_path {
                "$env:PATH = $env:RUNNER_INSTALL_PATH; $env:RUNNER_INSTALL_PATH = $null; "
            } else {
                ""
            };
            vec![
                "-NoProfile".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-Command".into(),
                format!("$ErrorActionPreference = 'Stop'; {path}{command}"),
            ]
        }
        WindowsInstaller::WinGet(id) => [
            "install",
            "--id",
            id,
            "--exact",
            "--accept-source-agreements",
            "--accept-package-agreements",
        ]
        .map(str::to_owned)
        .into(),
        WindowsInstaller::Npm(package) => vec!["install".into(), "-g".into(), package.into()],
    }
}

pub fn runtime_install_spawn_spec(
    state: &AppCore,
    runtime: Runtime,
    size: (u16, u16),
) -> Result<crate::session::runtime::SpawnSpec> {
    if cfg!(windows)
        && runner_core::wsl_paths::wsl_v1_supported(runtime)
        && crate::db::runtime_execution_preferences(&state.db)
            .ok()
            .and_then(|prefs| prefs.get(runtime.key()).copied())
            == Some(runner_core::wsl_paths::ExecutionPreference::Wsl2)
    {
        return Err(Error::wsl(format!(
            "{runtime} is configured to run in WSL2. Install it inside your WSL2 distribution, then click Wake & refresh in Settings → Agents."
        )));
    }
    let installer = crate::runtimes::adapter(runtime)
        .catalog()
        .and_then(|definition| definition.installer)
        .ok_or_else(|| Error::msg(format!("{runtime} requires manual installation")))?;
    let (path, login_path) = {
        let shell_env = state
            .runtime_shell_env
            .read()
            .map_err(|_| Error::msg("runtime shell environment lock poisoned"))?;
        (
            crate::runtime_status::direct_chat_path(&shell_env),
            shell_env.path.clone(),
        )
    };
    let program = installer_program(installer, cfg!(windows), |tool| installer_tool(tool, &path))
        .map_err(|tool| Error::msg(format!("{tool} was not found on PATH")))?;
    // Discovery fallbacks hide pi's and Copilot's PATH prompts. Pass PATH as data, never shell code.
    let install_path = login_path
        .or_else(|| std::env::var("PATH").ok())
        .filter(|path| {
            if cfg!(windows) {
                runtime == Runtime::Pi && !path.is_empty()
            } else {
                matches!(runtime, Runtime::Pi | Runtime::Copilot)
                    && installer_program(installer, false, |name| installer_tool(name, path))
                        .is_ok()
            }
        });
    let mut spec = state.sessions.update_spawn_spec(
        program.display().to_string(),
        installer_args(runtime, installer, cfg!(windows), install_path.is_some()),
        runner_core::app_paths::home_dir(),
        size,
    );
    if let Some(path) = install_path {
        spec.env
            .retain(|k, _| !k.eq_ignore_ascii_case("RUNNER_INSTALL_PATH"));
        spec.env.insert("RUNNER_INSTALL_PATH".into(), path);
    }
    if runtime == Runtime::Codex {
        spec.env
            .retain(|k, _| !k.eq_ignore_ascii_case("CODEX_NON_INTERACTIVE"));
        spec.env.insert("CODEX_NON_INTERACTIVE".into(), "1".into());
    }
    Ok(spec)
}

/// argv, env and cwd for a runtime's own update (#533): the effective
/// executable with the runtime's update arguments, the agent environment
/// without Runner's layers, and the home directory.
pub fn runtime_update_spawn_spec(
    state: &AppCore,
    runtime: Runtime,
    size: (u16, u16),
) -> Result<crate::session::runtime::SpawnSpec> {
    if cfg!(windows)
        && runner_core::wsl_paths::wsl_v1_supported(runtime)
        && crate::db::runtime_execution_preferences(&state.db)
            .ok()
            .and_then(|prefs| prefs.get(runtime.key()).copied())
            == Some(runner_core::wsl_paths::ExecutionPreference::Wsl2)
    {
        return Err(Error::wsl(format!(
            "{runtime} is configured to run in WSL2. Update it inside your WSL2 distribution, then click Wake & refresh in Settings → Agents."
        )));
    }
    let definition = crate::runtimes::adapter(runtime)
        .catalog()
        .filter(|definition| !definition.update_args.is_empty())
        .ok_or_else(|| Error::msg(format!("{runtime} has no update command")))?;
    let command = crate::runtime_status::effective_runtime_command_with_events(
        runtime,
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
        Some(&state.events),
    )?;
    if command.source == RuntimeCommandSource::Catalog {
        return Err(crate::runtime_status::runtime_not_found_error(runtime));
    }
    let mut spec = state.sessions.update_spawn_spec(
        command.command,
        definition
            .update_args
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect(),
        runner_core::app_paths::home_dir(),
        size,
    );
    if runtime == Runtime::Antigravity {
        // Explicit `agy update` must not inherit AGY_CLI_DISABLE_AUTO_UPDATE
        // from runnerd's process/registry environment or login-shell capture.
        spec.remove_env("AGY_CLI_DISABLE_AUTO_UPDATE", cfg!(windows));
    }
    Ok(spec)
}

/// Starts the update PTY `runtime_update_spawn_spec` described. It is not a
/// listed session; its terminal is attached by id.
pub fn runtime_update_start(
    state: &AppCore,
    spec: crate::session::runtime::SpawnSpec,
    events: Arc<dyn crate::session::manager::SessionEvents>,
) -> Result<std::sync::mpsc::Receiver<Option<i32>>> {
    log::info!(
        "runtime update started: session={} command={} args={:?}",
        spec.session_id,
        spec.command,
        spec.args
    );
    state.sessions.spawn_unlisted(spec, &state.db, events)
}

/// Requests model catalogs in the background, honoring the cache TTL.
pub fn runtime_request_models(state: &AppCore, runtimes: &[Runtime]) {
    request_models(state, runtimes, false);
}

/// Refreshes model catalogs after an explicit Start Chat action, bypassing
/// the cache TTL. Queries coalesce with one already in flight.
pub fn runtime_refresh_models(state: &AppCore, runtimes: &[Runtime]) {
    request_models(state, runtimes, true);
}

fn wsl_preferred_runtimes(state: &AppCore, runtimes: &[Runtime]) -> Vec<Runtime> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let Ok(prefs) = crate::db::runtime_execution_preferences(&state.db) else {
        return Vec::new();
    };
    runtimes
        .iter()
        .copied()
        .filter(|&runtime| {
            runner_core::wsl_paths::wsl_v1_supported(runtime)
                && prefs.get(runtime.key()).copied()
                    == Some(runner_core::wsl_paths::ExecutionPreference::Wsl2)
        })
        .collect()
}

fn drain_queued_wsl_models(
    state: &AppCore,
    wsl: Option<&runner_core::protocol::runtime::WslStatusSnapshot>,
) {
    if state.wsl.is_status_refreshing() {
        return;
    }
    let ready = wsl.is_some_and(|snap| {
        snap.state == runner_core::protocol::runtime::WslDistroState::Running && snap.user.is_some()
    });
    if !ready {
        return;
    }
    let queued = state
        .runtime_discovery
        .write()
        .ok()
        .map(|mut discovery| discovery.models.take_wsl_refresh())
        .unwrap_or_default();
    if queued.is_empty() {
        return;
    }
    let mut normal = Vec::new();
    let mut forced = Vec::new();
    for (runtime, force) in queued {
        if force {
            forced.push(runtime);
        } else {
            normal.push(runtime);
        }
    }
    if !normal.is_empty() {
        crate::runtime_status::models::request_wsl(
            &state.db,
            &state.wsl,
            &state.runtime_discovery,
            &state.events,
            &normal,
            false,
        );
    }
    if !forced.is_empty() {
        crate::runtime_status::models::request_wsl(
            &state.db,
            &state.wsl,
            &state.runtime_discovery,
            &state.events,
            &forced,
            true,
        );
    }
}

fn request_models(state: &AppCore, runtimes: &[Runtime], force: bool) {
    // WSL2 model discovery does not depend on host Windows login-shell discovery;
    // dispatch it before the `!ready` early return, scoped to runtimes actually
    // configured for WSL2 (#988).
    let wsl_runtimes = wsl_preferred_runtimes(state, runtimes);
    if !wsl_runtimes.is_empty() {
        crate::runtime_status::models::request_wsl(
            &state.db,
            &state.wsl,
            &state.runtime_discovery,
            &state.events,
            &wsl_runtimes,
            force,
        );
    }
    // A source is only identifiable once executable discovery has resolved
    // the launch environment. Until then the persisted catalogs still publish.
    let ready = state
        .runtime_discovery
        .read()
        .is_ok_and(|discovery| !discovery.checking && discovery.result.is_some());
    if !ready {
        crate::runtime_status::models::load_cached(
            &state.db,
            &state.runtime_discovery,
            &state.events,
        );
        let queued = state
            .runtime_discovery
            .write()
            .map_or(true, |mut discovery| {
                if discovery.checking || discovery.result.is_none() {
                    if force {
                        discovery.models.queue_refresh(runtimes);
                    }
                    true
                } else {
                    false
                }
            });
        if queued {
            return;
        }
    }
    crate::runtime_status::models::request(
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
        &state.events,
        runtimes,
        force,
    );
}

/// Re-runs executable discovery for every runtime, and model discovery for
/// the enabled runtimes the caller passes.
pub fn runtime_refresh(
    state: &AppCore,
    model_runtimes: &[Runtime],
) -> Result<RuntimeStatusResponse> {
    state.wsl.invalidate_status_cache();
    crate::runtime_status::refresh_background_discovery_for_core(
        state,
        model_runtimes.to_vec(),
        true,
    )?;
    let wsl_runtimes = wsl_preferred_runtimes(state, model_runtimes);
    if !wsl_runtimes.is_empty() {
        crate::runtime_status::models::request_wsl(
            &state.db,
            &state.wsl,
            &state.runtime_discovery,
            &state.events,
            &wsl_runtimes,
            true,
        );
    }
    runtime_check_updates(state, true);
    #[cfg(windows)]
    state.usage.mark_antigravity_sign_in_recheck();
    let status = runtime_status_list(state)?;
    if status.runtimes.iter().any(|entry| {
        entry.name == Runtime::ClaudeCode
            && !(entry.wsl_supported
                && entry.execution_preference == runner_core::wsl_paths::ExecutionPreference::Wsl2)
            && matches!(
                entry.state,
                RuntimeRowState::Detected | RuntimeRowState::Override
            )
    }) {
        crate::runtimes::claude_code::accounts::refresh(state);
    }
    Ok(status)
}

/// Whether a runtime is one of the agents Runner ships enabled by default.
/// Startup reads it to decide which model catalogs may be queried before any
/// surface is open.
pub fn runtime_default_enabled(runtime: Runtime) -> bool {
    runtime_catalog_options()
        .iter()
        .any(|entry| entry.name == runtime && entry.default_enabled)
}

/// The runtimes whose models Runner can discover at all.
pub fn model_discovery_runtimes() -> Vec<Runtime> {
    crate::runtime_status::models::discovery_runtimes()
}

pub fn runtime_catalog(state: &AppCore) -> Result<Vec<RuntimeCatalogEntry>> {
    let statuses = runtime_status_list(state)?;
    let wsl_snapshot = statuses.wsl.clone();
    let wsl_user = wsl_snapshot.as_ref().and_then(|w| w.user.as_deref());
    if let Some((distro, user)) = wsl_snapshot
        .as_ref()
        .and_then(|w| w.distro.as_deref())
        .zip(wsl_user)
    {
        crate::runtime_status::models::load_wsl_cached(
            &state.db,
            distro,
            user,
            &state.runtime_discovery,
            None,
        );
    }
    let statuses: HashMap<_, _> = statuses
        .runtimes
        .into_iter()
        .map(|runtime| (runtime.name, runtime))
        .collect();
    let shell_env = state
        .runtime_shell_env
        .read()
        .map_err(|_| Error::msg("runtime shell environment lock poisoned"))?;
    let discovery = state
        .runtime_discovery
        .read()
        .map_err(|_| Error::msg("runtime discovery lock poisoned"))?;
    Ok(runtime_catalog_options()
        .into_iter()
        .map(|mut runtime| {
            if let Some(status) = statuses.get(&runtime.name) {
                if status.execution_preference == runner_core::wsl_paths::ExecutionPreference::Wsl2
                {
                    let wsl_host_ready = wsl_snapshot.as_ref().is_some_and(|w| {
                        w.available
                            && matches!(
                                w.state,
                                runner_core::protocol::runtime::WslDistroState::Running
                                    | runner_core::protocol::runtime::WslDistroState::Stopped
                            )
                    });
                    let wsl_stopped = wsl_snapshot.as_ref().is_some_and(|w| {
                        w.state == runner_core::protocol::runtime::WslDistroState::Stopped
                    });
                    runtime.wsl_distro = wsl_snapshot.as_ref().and_then(|w| w.distro.clone());
                    if let Some(probe) = &status.wsl {
                        if probe.detected_path.is_some() {
                            runtime.available = !probe.below_minimum;
                            runtime
                                .installed_version
                                .clone_from(&probe.installed_version);
                            runtime.available_version = None;
                            runtime.min_version = probe
                                .min_version
                                .clone()
                                .or_else(|| status.min_version.clone());
                            runtime.below_minimum = probe.below_minimum;
                            // Use WSL `<wsl_home>` defaults only — never fall back to Windows `%USERPROFILE%`.
                            runtime.default_model.clone_from(&probe.default_model);
                            runtime.default_effort.clone_from(&probe.default_effort);
                        } else {
                            // Only treat an unprobed stopped distro as lazily selectable; once a probe
                            // confirmed the binary is missing (`probe.probed == true`), mark unavailable.
                            runtime.available = wsl_host_ready
                                && wsl_stopped
                                && !probe.probed
                                && probe.error.is_none();
                            runtime.installed_version = None;
                            runtime.available_version = None;
                            runtime.min_version.clone_from(&status.min_version);
                            runtime.below_minimum = false;
                            runtime.default_model.clone_from(&probe.default_model);
                            runtime.default_effort.clone_from(&probe.default_effort);
                        }
                    } else {
                        runtime.available = wsl_host_ready && wsl_stopped;
                        runtime.installed_version = None;
                        runtime.available_version = None;
                        runtime.min_version.clone_from(&status.min_version);
                        runtime.below_minimum = false;
                        runtime.default_model = None;
                        runtime.default_effort = None;
                    }
                    if runtime.available
                        && let Some(catalog) = runtime.wsl_distro.as_deref().zip(wsl_user).and_then(
                            |(distro, user)| {
                                discovery.models.wsl_catalog(distro, user, runtime.name)
                            },
                        )
                    {
                        if let Some(efforts) =
                            crate::runtimes::adapter(runtime.name).discovered_efforts(catalog)
                        {
                            runtime.efforts = efforts;
                        }
                        runtime.models = std::iter::once(default_model_option())
                            .chain(catalog.models.iter().cloned())
                            .collect();
                        if runtime.default_model.is_none() {
                            runtime.default_model.clone_from(&catalog.default_model);
                        }
                    }
                    return runtime;
                }
                runtime.available = matches!(
                    status.effective_source,
                    Some(RuntimeCommandSource::Detected | RuntimeCommandSource::Override)
                );
                runtime.default_model.clone_from(&status.default_model);
                runtime.default_effort.clone_from(&status.default_effort);
                runtime
                    .installed_version
                    .clone_from(&status.installed_version);
                runtime
                    .available_version
                    .clone_from(&status.available_version);
                runtime.min_version.clone_from(&status.min_version);
                runtime.below_minimum = status.below_minimum;
                if let Some(catalog) = status.effective_command.as_deref().and_then(|command| {
                    discovery.models.catalog(
                        runtime.name,
                        &crate::runtime_status::models::source_with_main(
                            runtime.name,
                            command,
                            &shell_env,
                            Some(&state.db),
                        ),
                    )
                }) {
                    if let Some(efforts) =
                        crate::runtimes::adapter(runtime.name).discovered_efforts(catalog)
                    {
                        runtime.efforts = efforts;
                    }
                    runtime.models = std::iter::once(default_model_option())
                        .chain(catalog.models.iter().cloned())
                        .collect();
                    if runtime.default_model.is_none() {
                        runtime.default_model.clone_from(&catalog.default_model);
                    }
                }
            }
            runtime
        })
        .collect())
}

pub use runner_core::protocol::runtime::filter_selectable_runtime_catalog;

use crate::runtimes::catalog::default_model_option;

fn runtime_catalog_options() -> Vec<RuntimeCatalogEntry> {
    crate::runtimes::catalogs()
        .into_iter()
        .map(crate::runtimes::RuntimeCatalog::into_entry)
        .collect()
}

#[cfg(all(test, unix))]
#[test]
fn catalog_golden() {
    crate::golden::assert_golden(
        "catalog",
        serde_json::to_value(runtime_catalog_options()).unwrap(),
    );
}

fn persistence_error(error: Error) -> OverrideValidationError {
    OverrideValidationError {
        code: "persistence_failed".into(),
        message: error.to_string(),
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
