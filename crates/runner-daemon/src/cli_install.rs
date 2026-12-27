// Install Runner's bundled CLI under `$APPDATA/runner/bin/` so child PTYs
// get `runner` on PATH for mission coordination and socket-backed commands.
//
// Naming. The source-side agent binary remains `runner-agent-cli`; this
// installer renames it to `runner` in app data so spawned PTYs get the
// intended user-facing command without colliding with another `runner`
// artifact in a shared target directory. The GPUI binary is `Runner`.
//
// Source resolution. Development builds and release packaging leave
// `runner-agent-cli` next to the `Runner` executable; `locate_source`
// resolves it from that directory by name.
//
// Skip-if-current optimization. Compare (size, mtime) — if the source
// file's mtime is `<=` the destination's AND sizes match, skip the
// copy. Hash-compare would be slower without buying anything for the
// "rebuilt-CLI mtime moves forward" case.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use runner_core::command_install::{self, PathStyle};
use runner_core::command_install::{RunnerCommandState, RunnerCommandStatus};

use runner_core::cli_install::{SessionShimConfig, AGENT_DEST_BIN_NAME, SESSION_SHIM_CONFIG_NAME};
use runner_core::protocol::command::{CommandActionOutcome, CommandInstallInputs, CommandPlatform};
use runner_core::protocol::SESSION_CLI_ENV;

/// Drop a per-(mission,slot) `runner` shim into
/// `$APPDATA/missions/<mission_id>/shims/<handle>/bin/runner` that
/// hardcodes the slot's `RUNNER_*` env vars and `exec`s the real
/// bundled CLI. PATH inside the spawned PTY prepends this dir, so
/// `runner …` resolves to the shim regardless of what shell context
/// the agent CLI's tool-call subprocess runs under. Without this,
/// claude-code's Bash tool spawns a non-login shell that doesn't
/// inherit the PTY's env, and the bundled CLI exits with "missing
/// required env var".
///
/// Each call rewrites the shim atomically (tempfile + rename) so
/// resume can refresh the values without leaving a half-written
/// file an agent could crash on. The path is keyed by mission_id +
/// handle (not session_id) because session_id rotates on every
/// resume, while the env vars don't — the shim is reusable across
/// resumes of the same slot.
pub fn install_session_runner_shim(
    app_data_dir: &Path,
    crew_id: Option<&str>,
    mission_id: &str,
    handle: &str,
    event_log: &Path,
    mission_cwd: Option<&str>,
) -> Result<PathBuf> {
    let private_dev_data_dir = runner_core::app_paths::dev_data_dir_env_value()?;
    install_session_runner_shim_with_dev_data_dir(
        app_data_dir,
        crew_id,
        mission_id,
        handle,
        event_log,
        mission_cwd,
        private_dev_data_dir.as_deref(),
    )
}

fn install_session_runner_shim_with_dev_data_dir(
    app_data_dir: &Path,
    crew_id: Option<&str>,
    mission_id: &str,
    handle: &str,
    event_log: &Path,
    mission_cwd: Option<&str>,
    private_dev_data_dir: Option<&str>,
) -> Result<PathBuf> {
    let shim_dir = app_data_dir
        .join("missions")
        .join(mission_id)
        .join("shims")
        .join(handle)
        .join("bin");
    std::fs::create_dir_all(&shim_dir)?;
    let shim_path = shim_dir.join("runner");
    let real_runner = app_data_dir.join("bin").join(AGENT_DEST_BIN_NAME);

    let event_log_str = event_log.to_string_lossy();
    #[cfg(windows)]
    let real_runner = PathBuf::from(real_runner.to_string_lossy().replace('\\', "/"));
    let mut script = String::new();
    script.push_str("#!/bin/sh\n");
    script
        .push_str("# Auto-generated session shim. See cli_install::install_session_runner_shim.\n");
    if let Some(crew_id) = crew_id {
        script.push_str(&format!("export RUNNER_CREW_ID='{}'\n", sh_escape(crew_id)));
    } else {
        script.push_str("unset RUNNER_CREW_ID\n");
    }
    script.push_str(&format!(
        "export RUNNER_MISSION_ID='{}'\n",
        sh_escape(mission_id)
    ));
    script.push_str(&format!("export RUNNER_HANDLE='{}'\n", sh_escape(handle)));
    script.push_str(&format!(
        "export RUNNER_EVENT_LOG='{}'\n",
        sh_escape(&event_log_str)
    ));
    if let Some(cwd) = mission_cwd {
        script.push_str(&format!("export MISSION_CWD='{}'\n", sh_escape(cwd)));
    }
    #[cfg(all(windows, debug_assertions))]
    if let Some(dev_data_dir) = private_dev_data_dir {
        script.push_str(&format!(
            "export {}='{}'\n",
            runner_core::app_paths::DEV_DATA_DIR_ENV,
            sh_escape(dev_data_dir)
        ));
    }
    #[cfg(not(all(windows, debug_assertions)))]
    let _ = private_dev_data_dir;
    // The invocation has reached its slot's CLI; it must not hand off again (#1149).
    script.push_str(&format!("unset {SESSION_CLI_ENV}\n"));
    script.push_str(&format!(
        "exec '{}' \"$@\"\n",
        sh_escape(&real_runner.to_string_lossy())
    ));

    let tmp = tempfile::NamedTempFile::new_in(&shim_dir)?;
    std::fs::write(tmp.path(), script.as_bytes())?;
    tmp.persist(&shim_path).map_err(|e| Error::Io(e.error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&shim_path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&shim_path, perms)?;
    }
    #[cfg(windows)]
    {
        let mut env = std::collections::BTreeMap::from([
            ("RUNNER_CREW_ID".to_owned(), crew_id.map(str::to_owned)),
            ("RUNNER_MISSION_ID".to_owned(), Some(mission_id.to_owned())),
            ("RUNNER_HANDLE".to_owned(), Some(handle.to_owned())),
            (
                "RUNNER_EVENT_LOG".to_owned(),
                Some(event_log_str.into_owned()),
            ),
            (SESSION_CLI_ENV.to_owned(), None),
        ]);
        if let Some(cwd) = mission_cwd {
            env.insert("MISSION_CWD".to_owned(), Some(cwd.to_owned()));
        }
        #[cfg(debug_assertions)]
        if let Some(dev_data_dir) = private_dev_data_dir {
            env.insert(
                runner_core::app_paths::DEV_DATA_DIR_ENV.to_owned(),
                Some(dev_data_dir.to_owned()),
            );
        }
        install_exe_shim(
            &shim_dir,
            &SessionShimConfig {
                runner: app_data_dir.join("bin").join(AGENT_DEST_BIN_NAME),
                env,
            },
        )?;
    }
    Ok(shim_dir)
}

/// Give PowerShell an executable to resolve `runner` to. A batch file cannot be
/// the shim: `cmd.exe` ends its command line at the first line break, so `%*`
/// silently drops the rest of a multi-line argument (#1107).
pub fn install_exe_shim(shim_dir: &Path, config: &SessionShimConfig) -> Result<()> {
    let tmp = tempfile::NamedTempFile::new_in(shim_dir)?;
    std::fs::write(tmp.path(), serde_json::to_vec(config)?)?;
    tmp.persist(shim_dir.join(SESSION_SHIM_CONFIG_NAME))
        .map_err(|e| Error::Io(e.error))?;
    let _ = std::fs::remove_file(shim_dir.join("runner.cmd"));

    if !config.runner.is_file() {
        return Ok(());
    }
    let shim = shim_dir.join(AGENT_DEST_BIN_NAME);
    match std::fs::remove_file(&shim) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        // A running shim cannot be replaced, and it forwards to the current CLI anyway.
        Err(error) => {
            log::debug!("keep {}: {error}", shim.display());
            return Ok(());
        }
    }
    // Linking keeps a shim per slot from costing a copy of the CLI on disk.
    if std::fs::hard_link(&config.runner, &shim).is_err() {
        std::fs::copy(&config.runner, &shim)?;
    }
    Ok(())
}

/// Escape a string for inside single-quoted POSIX shell. Single
/// quotes can't contain themselves; the canonical workaround is to
/// close the quote, emit `'\''`, and reopen.
fn sh_escape(s: &str) -> String {
    s.replace('\'', "'\\''")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryValueKind {
    String,
    ExpandString,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryPathValue {
    pub value: String,
    pub kind: RegistryValueKind,
}

pub trait UserPathRegistry {
    fn read_path(&self) -> Result<Option<RegistryPathValue>>;
    fn read_machine_path(&self) -> Result<Option<RegistryPathValue>>;
    fn write_path(&mut self, value: &RegistryPathValue) -> Result<()>;
    fn broadcast_environment_change(&mut self) -> Result<()>;
}

pub struct NoUserPathRegistry;

impl UserPathRegistry for NoUserPathRegistry {
    fn read_path(&self) -> Result<Option<RegistryPathValue>> {
        Ok(None)
    }

    fn read_machine_path(&self) -> Result<Option<RegistryPathValue>> {
        Ok(None)
    }

    fn write_path(&mut self, _value: &RegistryPathValue) -> Result<()> {
        Err(Error::msg("Windows user PATH registry is unavailable"))
    }

    fn broadcast_environment_change(&mut self) -> Result<()> {
        Err(Error::msg("Windows environment broadcast is unavailable"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscalationOutcome {
    Completed,
    Cancelled,
}

pub trait CommandEscalation {
    fn run(&mut self, apple_script: &str) -> Result<EscalationOutcome>;
}

#[cfg(target_os = "macos")]
pub struct OsascriptEscalation;

#[cfg(target_os = "macos")]
impl CommandEscalation for OsascriptEscalation {
    fn run(&mut self, apple_script: &str) -> Result<EscalationOutcome> {
        let output = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", apple_script])
            .output()?;
        if output.status.success() {
            return Ok(EscalationOutcome::Completed);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("User canceled") || stderr.contains("-128") {
            return Ok(EscalationOutcome::Cancelled);
        }
        Err(Error::msg(format!(
            "error running osascript: {}",
            stderr.trim()
        )))
    }
}

pub struct NoEscalation;

impl CommandEscalation for NoEscalation {
    fn run(&mut self, _apple_script: &str) -> Result<EscalationOutcome> {
        Err(Error::msg("administrator escalation is unavailable"))
    }
}

pub fn command_status(
    inputs: &CommandInstallInputs,
    registry: &dyn UserPathRegistry,
) -> Result<RunnerCommandStatus> {
    #[cfg(target_os = "linux")]
    if inputs.platform == CommandPlatform::Unix {
        if let Some(status) = command_install::inspect_packaged_unix_command(
            &inputs.login_path,
            &inputs.local_bin,
            &inputs.system_bin,
            inputs.debug,
        ) {
            return Ok(status);
        }
    }
    match inputs.platform {
        CommandPlatform::Unix => Ok(command_install::inspect_unix_command(
            &inputs.sidecar,
            &inputs.login_path,
            &inputs.local_bin,
            &inputs.system_bin,
            inputs.debug,
        )),
        CommandPlatform::Windows => {
            let user_path = registry
                .read_path()?
                .map(|value| value.value)
                .unwrap_or_default();
            let sidecar_dir = windows_sidecar_dir(&inputs.sidecar)?;
            Ok(command_install::inspect_windows_command(
                &sidecar_dir,
                &user_path,
                &inputs.system_path,
                inputs.debug,
            ))
        }
    }
}

pub fn default_command_target(
    inputs: &CommandInstallInputs,
    registry: &dyn UserPathRegistry,
) -> Result<Option<PathBuf>> {
    match inputs.platform {
        CommandPlatform::Windows => {
            if inputs.debug {
                Ok(None)
            } else {
                let _ = registry.read_path()?;
                Ok(Some(windows_sidecar_dir(&inputs.sidecar)?))
            }
        }
        CommandPlatform::Unix => {
            let entries = command_install::path_entries(&inputs.login_path, PathStyle::Unix);
            if entries.iter().any(|entry| {
                command_install::path_entry_matches(entry, &inputs.local_bin, PathStyle::Unix)
            }) {
                return Ok(Some(inputs.local_bin.clone()));
            }
            if inputs.system_bin_writable
                && entries.iter().any(|entry| {
                    command_install::path_entry_matches(entry, &inputs.system_bin, PathStyle::Unix)
                })
            {
                return Ok(Some(inputs.system_bin.clone()));
            }
            Ok(None)
        }
    }
}

pub fn directory_writable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

pub fn install_command_default(
    inputs: &CommandInstallInputs,
    registry: &mut dyn UserPathRegistry,
    escalation: &mut dyn CommandEscalation,
) -> Result<CommandActionOutcome> {
    match inputs.platform {
        CommandPlatform::Windows => install_windows(inputs, registry),
        CommandPlatform::Unix => {
            let status = command_status(inputs, registry)?;
            if let Some(outcome) = existing_install_outcome(&status) {
                return Ok(outcome);
            }
            let Some(target) = default_command_target(inputs, registry)? else {
                return Ok(CommandActionOutcome::NoTarget);
            };
            install_unix(inputs, &target, false, escalation)
        }
    }
}

pub fn install_command_explicit(
    inputs: &CommandInstallInputs,
    registry: &mut dyn UserPathRegistry,
    escalation: &mut dyn CommandEscalation,
    force_escalated: bool,
) -> Result<CommandActionOutcome> {
    match inputs.platform {
        CommandPlatform::Windows => install_windows(inputs, registry),
        CommandPlatform::Unix => {
            let status = command_status(inputs, registry)?;
            if let Some(outcome) = existing_install_outcome(&status) {
                return Ok(outcome);
            }
            let target = if force_escalated {
                inputs.system_bin.clone()
            } else {
                default_command_target(inputs, registry)?
                    .unwrap_or_else(|| inputs.system_bin.clone())
            };
            install_unix(inputs, &target, true, escalation)
        }
    }
}

pub fn explicit_command_target_path(
    inputs: &CommandInstallInputs,
    registry: &dyn UserPathRegistry,
    force_escalated: bool,
) -> Result<PathBuf> {
    match inputs.platform {
        CommandPlatform::Windows => windows_sidecar_dir(&inputs.sidecar),
        CommandPlatform::Unix => {
            let target = if force_escalated {
                inputs.system_bin.clone()
            } else {
                default_command_target(inputs, registry)?
                    .unwrap_or_else(|| inputs.system_bin.clone())
            };
            Ok(target.join(command_install::runner_command_name(inputs.debug)))
        }
    }
}

pub fn uninstall_command(
    inputs: &CommandInstallInputs,
    registry: &mut dyn UserPathRegistry,
    escalation: &mut dyn CommandEscalation,
) -> Result<CommandActionOutcome> {
    match inputs.platform {
        CommandPlatform::Windows => uninstall_windows(inputs, registry),
        CommandPlatform::Unix => {
            let status = command_status(inputs, registry)?;
            match status.state {
                RunnerCommandState::Installed | RunnerCommandState::Shadowed => {
                    let path = status.path.expect("installed command has a path");
                    match std::fs::remove_file(&path) {
                        Ok(()) => Ok(CommandActionOutcome::Removed(path)),
                        Err(_) => match escalation.run(&escalated_remove_script(&path))? {
                            EscalationOutcome::Completed => Ok(CommandActionOutcome::Removed(path)),
                            EscalationOutcome::Cancelled => Ok(CommandActionOutcome::Cancelled),
                        },
                    }
                }
                RunnerCommandState::Foreign => Ok(CommandActionOutcome::Foreign(
                    status.path.expect("foreign command has a path"),
                )),
                RunnerCommandState::NotInstalled => Ok(CommandActionOutcome::NotInstalled),
                RunnerCommandState::Unsupported | RunnerCommandState::Managed => {
                    Ok(CommandActionOutcome::Unsupported)
                }
            }
        }
    }
}

pub fn escalated_link_script(sidecar: &Path, link: &Path) -> String {
    let parent = link.parent().unwrap_or(Path::new("/usr/local/bin"));
    let shell = format!(
        "mkdir -p {} && ln -sf {} {}",
        shell_quote(parent),
        shell_quote(sidecar),
        shell_quote(link),
    );
    format!(
        "do shell script \"{}\" with administrator privileges",
        apple_script_escape(&shell)
    )
}

fn escalated_remove_script(link: &Path) -> String {
    let shell = format!("rm -f {}", shell_quote(link));
    format!(
        "do shell script \"{}\" with administrator privileges",
        apple_script_escape(&shell)
    )
}

fn existing_install_outcome(status: &RunnerCommandStatus) -> Option<CommandActionOutcome> {
    match status.state {
        RunnerCommandState::Installed
        | RunnerCommandState::Shadowed
        | RunnerCommandState::Managed => Some(CommandActionOutcome::AlreadyInstalled(
            status.path.clone().expect("installed command has a path"),
        )),
        RunnerCommandState::Foreign => Some(CommandActionOutcome::Foreign(
            status.path.clone().expect("foreign command has a path"),
        )),
        RunnerCommandState::Unsupported => Some(CommandActionOutcome::Unsupported),
        RunnerCommandState::NotInstalled => None,
    }
}

fn install_unix(
    inputs: &CommandInstallInputs,
    target_dir: &Path,
    allow_escalation: bool,
    escalation: &mut dyn CommandEscalation,
) -> Result<CommandActionOutcome> {
    let link = target_dir.join(command_install::runner_command_name(inputs.debug));
    if std::fs::symlink_metadata(&link).is_ok() {
        return if command_install::command_link_is_owned(&link, &inputs.sidecar) {
            Ok(CommandActionOutcome::AlreadyInstalled(link))
        } else {
            Ok(CommandActionOutcome::Foreign(link))
        };
    }
    let plain = std::fs::create_dir_all(target_dir).and_then(|()| {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&inputs.sidecar, &link)
        }
        #[cfg(not(unix))]
        {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Unix symlinks are unavailable",
            ))
        }
    });
    match plain {
        Ok(()) => Ok(CommandActionOutcome::Installed(link)),
        Err(error) if !allow_escalation => Err(error.into()),
        Err(_) => match escalation.run(&escalated_link_script(&inputs.sidecar, &link))? {
            EscalationOutcome::Completed => Ok(CommandActionOutcome::Installed(link)),
            EscalationOutcome::Cancelled => Ok(CommandActionOutcome::Cancelled),
        },
    }
}

fn install_windows(
    inputs: &CommandInstallInputs,
    registry: &mut dyn UserPathRegistry,
) -> Result<CommandActionOutcome> {
    if inputs.debug {
        return Ok(CommandActionOutcome::Unsupported);
    }
    let sidecar_dir = windows_sidecar_dir(&inputs.sidecar)?;
    let mut current = registry.read_path()?.unwrap_or(RegistryPathValue {
        value: String::new(),
        kind: RegistryValueKind::String,
    });
    if command_install::path_entries(&current.value, PathStyle::Windows)
        .iter()
        .any(|entry| command_install::path_entry_matches(entry, &sidecar_dir, PathStyle::Windows))
    {
        return Ok(CommandActionOutcome::AlreadyInstalled(sidecar_dir));
    }
    if !current.value.is_empty() && !current.value.ends_with(';') {
        current.value.push(';');
    }
    current.value.push_str(&sidecar_dir.to_string_lossy());
    registry.write_path(&current)?;
    registry.broadcast_environment_change()?;
    Ok(CommandActionOutcome::Installed(sidecar_dir))
}

fn uninstall_windows(
    inputs: &CommandInstallInputs,
    registry: &mut dyn UserPathRegistry,
) -> Result<CommandActionOutcome> {
    if inputs.debug {
        return Ok(CommandActionOutcome::Unsupported);
    }
    let sidecar_dir = windows_sidecar_dir(&inputs.sidecar)?;
    let Some(mut current) = registry.read_path()? else {
        return Ok(CommandActionOutcome::NotInstalled);
    };
    let entries = current.value.split(';').collect::<Vec<_>>();
    let kept = entries
        .iter()
        .copied()
        .filter(|entry| {
            !command_install::path_entry_matches(Path::new(entry), &sidecar_dir, PathStyle::Windows)
        })
        .collect::<Vec<_>>();
    if kept.len() == entries.len() {
        return Ok(CommandActionOutcome::NotInstalled);
    }
    current.value = kept.join(";");
    registry.write_path(&current)?;
    registry.broadcast_environment_change()?;
    Ok(CommandActionOutcome::Removed(sidecar_dir))
}

fn windows_sidecar_dir(sidecar: &Path) -> Result<PathBuf> {
    let value = sidecar.to_string_lossy();
    let index = value
        .rfind(['\\', '/'])
        .ok_or_else(|| Error::msg("Runner sidecar has no parent directory"))?;
    Ok(PathBuf::from(&value[..index]))
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", sh_escape(&path.to_string_lossy()))
}

fn apple_script_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(windows)]
pub struct SystemUserPathRegistry;

#[cfg(windows)]
impl UserPathRegistry for SystemUserPathRegistry {
    fn read_path(&self) -> Result<Option<RegistryPathValue>> {
        windows_registry::read_user_path()
    }

    fn read_machine_path(&self) -> Result<Option<RegistryPathValue>> {
        windows_registry::read_machine_path()
    }

    fn write_path(&mut self, value: &RegistryPathValue) -> Result<()> {
        windows_registry::write_user_path(value)
    }

    fn broadcast_environment_change(&mut self) -> Result<()> {
        windows_registry::broadcast_environment_change()
    }
}

#[cfg(windows)]
mod windows_registry {
    use super::*;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    pub(super) fn read_user_path() -> Result<Option<RegistryPathValue>> {
        read_path(HKEY_CURRENT_USER, "Environment", "HKCU\\Environment")
    }

    pub(super) fn read_machine_path() -> Result<Option<RegistryPathValue>> {
        read_path(
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        )
    }

    fn read_path(root: HKEY, subkey: &str, location: &str) -> Result<Option<RegistryPathValue>> {
        let Some(key) = open_environment(root, subkey, location, KEY_QUERY_VALUE)? else {
            return Ok(None);
        };
        let name = wide("Path");
        let mut kind = 0;
        let mut bytes = 0;
        let status = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                std::ptr::null(),
                &mut kind,
                std::ptr::null_mut(),
                &mut bytes,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            unsafe { RegCloseKey(key) };
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            let result = check(status, &format!("read {location} Path size"));
            unsafe { RegCloseKey(key) };
            result?;
        }
        let mut data = vec![0u16; bytes as usize / 2];
        let status = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                std::ptr::null(),
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        unsafe { RegCloseKey(key) };
        check(status, &format!("read {location} Path"))?;
        while data.last() == Some(&0) {
            data.pop();
        }
        let kind = match kind {
            REG_SZ => RegistryValueKind::String,
            REG_EXPAND_SZ => RegistryValueKind::ExpandString,
            other => {
                return Err(Error::msg(format!(
                    "unsupported {location} Path type {other}"
                )))
            }
        };
        Ok(Some(RegistryPathValue {
            value: String::from_utf16_lossy(&data),
            kind,
        }))
    }

    pub(super) fn write_user_path(value: &RegistryPathValue) -> Result<()> {
        let key = open_environment(
            HKEY_CURRENT_USER,
            "Environment",
            "HKCU\\Environment",
            KEY_SET_VALUE,
        )?
        .ok_or_else(|| Error::msg("open HKCU\\Environment failed: key not found"))?;
        let name = wide("Path");
        let data = wide(&value.value);
        let kind = match value.kind {
            RegistryValueKind::String => REG_SZ,
            RegistryValueKind::ExpandString => REG_EXPAND_SZ,
        };
        let status = unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                kind,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(key) };
        check(status, "write HKCU\\Environment Path")
    }

    pub(super) fn broadcast_environment_change() -> Result<()> {
        let environment = wide("Environment");
        let mut result = 0;
        let sent = unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                environment.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                5000,
                &mut result,
            )
        };
        if sent == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }

    fn open_environment(
        root: HKEY,
        subkey: &str,
        location: &str,
        access: u32,
    ) -> Result<Option<HKEY>> {
        let subkey = wide(subkey);
        let mut key = std::ptr::null_mut();
        let status = unsafe { RegOpenKeyExW(root, subkey.as_ptr(), 0, access, &mut key) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status, &format!("open {location}"))?;
        Ok(Some(key))
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn check(status: u32, operation: &str) -> Result<()> {
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(Error::msg(format!("{operation} failed with code {status}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runner_core::protocol::command::force_escalated_setting;
    use std::fs;

    #[derive(Default)]
    struct FakeRegistry {
        value: Option<RegistryPathValue>,
        machine_value: Option<RegistryPathValue>,
        writes: Vec<RegistryPathValue>,
        broadcasts: usize,
    }

    impl UserPathRegistry for FakeRegistry {
        fn read_path(&self) -> Result<Option<RegistryPathValue>> {
            Ok(self.value.clone())
        }

        fn read_machine_path(&self) -> Result<Option<RegistryPathValue>> {
            Ok(self.machine_value.clone())
        }

        fn write_path(&mut self, value: &RegistryPathValue) -> Result<()> {
            self.value = Some(value.clone());
            self.writes.push(value.clone());
            Ok(())
        }

        fn broadcast_environment_change(&mut self) -> Result<()> {
            self.broadcasts += 1;
            Ok(())
        }
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    #[derive(Default)]
    struct FakeEscalation {
        scripts: Vec<String>,
        outcome: Option<EscalationOutcome>,
    }

    impl CommandEscalation for FakeEscalation {
        fn run(&mut self, apple_script: &str) -> Result<EscalationOutcome> {
            self.scripts.push(apple_script.to_owned());
            Ok(self.outcome.unwrap_or(EscalationOutcome::Completed))
        }
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    fn unix_inputs(temp: &Path, login_path: String) -> CommandInstallInputs {
        CommandInstallInputs {
            home: temp.join("home"),
            login_path,
            system_path: String::new(),
            sidecar: temp.join("Application Support/runner/bin/runner"),
            local_bin: temp.join("home/.local/bin"),
            system_bin: temp.join("usr/local/bin"),
            system_bin_writable: true,
            debug: false,
            platform: CommandPlatform::Unix,
        }
    }

    fn windows_inputs(temp: &Path, debug: bool) -> CommandInstallInputs {
        CommandInstallInputs {
            home: temp.join("home"),
            login_path: String::new(),
            system_path: String::new(),
            sidecar: PathBuf::from(r"C:\Program Files\Runner\bin\runner.exe"),
            local_bin: PathBuf::new(),
            system_bin: PathBuf::new(),
            system_bin_writable: false,
            debug,
            platform: CommandPlatform::Windows,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn packaged_command_is_managed_and_settings_uninstall_preserves_it() {
        let dir = tempfile::tempdir().unwrap();
        let inputs = unix_inputs(
            dir.path(),
            dir.path()
                .join("home/.local/bin")
                .to_string_lossy()
                .into_owned(),
        );
        let package = inputs.local_bin.parent().unwrap().join("lib/runner");
        fs::create_dir_all(&package).unwrap();
        fs::create_dir_all(&inputs.local_bin).unwrap();
        let source = package.join("runner-agent-cli");
        fs::write(&source, b"package CLI").unwrap();
        let marker = package.join("install-layout-v1");
        fs::write(&marker, "runner-linux-package-v1\n").unwrap();
        let link = inputs.local_bin.join("runner");
        std::os::unix::fs::symlink("../lib/runner/runner-agent-cli", &link).unwrap();
        let mut registry = FakeRegistry::default();
        let mut escalation = FakeEscalation::default();
        assert_eq!(
            command_status(&inputs, &registry).unwrap().state,
            RunnerCommandState::Managed
        );
        assert_eq!(
            install_command_default(&inputs, &mut registry, &mut escalation).unwrap(),
            CommandActionOutcome::AlreadyInstalled(link.clone())
        );
        assert_eq!(
            uninstall_command(&inputs, &mut registry, &mut escalation).unwrap(),
            CommandActionOutcome::Unsupported
        );
        assert!(link.is_symlink());
        assert!(escalation.scripts.is_empty());
        fs::write(&marker, "foreign layout").unwrap();
        assert_eq!(
            command_status(&inputs, &registry).unwrap().state,
            RunnerCommandState::Foreign
        );
        fs::write(&marker, "runner-linux-package-v1\n").unwrap();
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("../lib/runner/foreign", &link).unwrap();
        fs::write(package.join("foreign"), b"package CLI").unwrap();
        assert_eq!(
            command_status(&inputs, &registry).unwrap().state,
            RunnerCommandState::Foreign
        );
    }

    // A Unix PATH is split on ':', which a Windows temp path's drive letter would break.
    #[cfg(unix)]
    #[test]
    fn default_target_prefers_local_then_writable_system_and_requires_path_entry() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let registry = FakeRegistry::default();
        let local = root.join("home/.local/bin");
        let system = root.join("usr/local/bin");

        let inputs = unix_inputs(root, format!("{}:/usr/bin", local.display()));
        assert_eq!(
            default_command_target(&inputs, &registry).unwrap(),
            Some(local.clone())
        );

        let inputs = unix_inputs(root, format!("{}/:/usr/bin", system.display()));
        assert_eq!(
            default_command_target(&inputs, &registry).unwrap(),
            Some(system.clone())
        );

        let mut inputs = unix_inputs(root, system.display().to_string());
        inputs.system_bin_writable = false;
        assert_eq!(default_command_target(&inputs, &registry).unwrap(), None);

        let inputs = unix_inputs(root, "/usr/bin:/bin".into());
        assert_eq!(default_command_target(&inputs, &registry).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn unix_install_is_idempotent_reports_foreign_and_uninstalls_only_owned_link() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("home/.local/bin");
        let inputs = unix_inputs(temp.path(), local.display().to_string());
        fs::create_dir_all(inputs.sidecar.parent().unwrap()).unwrap();
        fs::write(&inputs.sidecar, "sidecar").unwrap();
        let mut registry = FakeRegistry::default();
        let mut escalation = FakeEscalation::default();

        assert_eq!(
            install_command_default(&inputs, &mut registry, &mut escalation).unwrap(),
            CommandActionOutcome::Installed(local.join("runner"))
        );
        assert_eq!(fs::read_link(local.join("runner")).unwrap(), inputs.sidecar);
        assert_eq!(
            install_command_default(&inputs, &mut registry, &mut escalation).unwrap(),
            CommandActionOutcome::AlreadyInstalled(local.join("runner"))
        );
        assert!(escalation.scripts.is_empty());
        assert_eq!(
            uninstall_command(&inputs, &mut registry, &mut escalation).unwrap(),
            CommandActionOutcome::Removed(local.join("runner"))
        );
        assert!(!local.join("runner").exists());

        fs::write(local.join("runner"), "foreign").unwrap();
        assert_eq!(
            install_command_default(&inputs, &mut registry, &mut escalation).unwrap(),
            CommandActionOutcome::Foreign(local.join("runner"))
        );
        assert_eq!(fs::read_to_string(local.join("runner")).unwrap(), "foreign");
        assert!(matches!(
            uninstall_command(&inputs, &mut registry, &mut escalation).unwrap(),
            CommandActionOutcome::Foreign(_)
        ));

        fs::remove_file(local.join("runner")).unwrap();
        symlink(temp.path().join("somewhere-else"), local.join("runner")).unwrap();
        assert!(matches!(
            install_command_default(&inputs, &mut registry, &mut escalation).unwrap(),
            CommandActionOutcome::Foreign(_)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn unix_status_reports_shadowing_executable() {
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        let temp = tempfile::tempdir().unwrap();
        let shadow_dir = temp.path().join("shadow");
        let local = temp.path().join("home/.local/bin");
        let inputs = unix_inputs(
            temp.path(),
            format!("{}:{}", shadow_dir.display(), local.display()),
        );
        fs::create_dir_all(&shadow_dir).unwrap();
        fs::create_dir_all(&local).unwrap();
        fs::create_dir_all(inputs.sidecar.parent().unwrap()).unwrap();
        fs::write(&inputs.sidecar, "sidecar").unwrap();
        symlink(&inputs.sidecar, local.join("runner")).unwrap();
        let shadow = shadow_dir.join("runner");
        fs::write(&shadow, "shadow").unwrap();
        fs::set_permissions(&shadow, fs::Permissions::from_mode(0o755)).unwrap();

        let status = command_status(&inputs, &FakeRegistry::default()).unwrap();
        assert_eq!(status.state, RunnerCommandState::Shadowed);
        assert_eq!(status.shadowed_by, Some(shadow));
    }

    #[cfg(unix)]
    #[test]
    fn explicit_install_escalates_once_with_two_layers_of_quoting_and_cancel_is_normal() {
        let temp = tempfile::tempdir().unwrap();
        let mut inputs = unix_inputs(temp.path(), "/usr/bin".into());
        inputs.sidecar = temp.path().join("Application Support/Runner's bin/runner");
        let blocked = temp.path().join("blocked");
        fs::write(&blocked, "not a directory").unwrap();
        inputs.system_bin = blocked.join("usr/local/bin");
        let mut registry = FakeRegistry::default();
        let mut escalation = FakeEscalation::default();

        assert!(matches!(
            install_command_explicit(&inputs, &mut registry, &mut escalation, false).unwrap(),
            CommandActionOutcome::Installed(_)
        ));
        assert_eq!(escalation.scripts.len(), 1);
        assert_eq!(
            escalation.scripts[0],
            escalated_link_script(&inputs.sidecar, &inputs.system_bin.join("runner"))
        );
        assert!(escalation.scripts[0].contains("Application Support"));
        assert!(escalation.scripts[0].contains("Runner'\\\\''s bin"));

        escalation.outcome = Some(EscalationOutcome::Cancelled);
        assert_eq!(
            install_command_explicit(&inputs, &mut registry, &mut escalation, false).unwrap(),
            CommandActionOutcome::Cancelled
        );
        assert_eq!(escalation.scripts.len(), 2);
    }

    #[test]
    fn escalated_link_script_is_exact_for_spaces_and_a_single_quote() {
        assert_eq!(
            escalated_link_script(
                Path::new("/Users/jason/Library/Application Support/Runner's bin/runner"),
                Path::new("/usr/local/bin/runner"),
            ),
            r#"do shell script "mkdir -p '/usr/local/bin' && ln -sf '/Users/jason/Library/Application Support/Runner'\\''s bin/runner' '/usr/local/bin/runner'" with administrator privileges"#,
        );
    }

    #[test]
    fn windows_path_edit_adds_once_removes_only_runner_and_preserves_type() {
        let temp = tempfile::tempdir().unwrap();
        let inputs = windows_inputs(temp.path(), false);
        let mut registry = FakeRegistry {
            value: Some(RegistryPathValue {
                value: r"C:\Tools;C:\Windows".into(),
                kind: RegistryValueKind::ExpandString,
            }),
            ..FakeRegistry::default()
        };

        assert!(matches!(
            install_command_default(&inputs, &mut registry, &mut NoEscalation).unwrap(),
            CommandActionOutcome::Installed(_)
        ));
        assert_eq!(registry.writes.len(), 1);
        assert_eq!(registry.writes[0].kind, RegistryValueKind::ExpandString);
        assert_eq!(
            registry.writes[0].value,
            r"C:\Tools;C:\Windows;C:\Program Files\Runner\bin"
        );
        assert_eq!(registry.broadcasts, 1);

        assert!(matches!(
            install_command_default(&inputs, &mut registry, &mut NoEscalation).unwrap(),
            CommandActionOutcome::AlreadyInstalled(_)
        ));
        assert_eq!(registry.writes.len(), 1);

        registry.value.as_mut().unwrap().value =
            r"C:\Tools;c:\PROGRAM FILES\runner\BIN\;C:\Windows".into();
        assert!(matches!(
            install_command_default(&inputs, &mut registry, &mut NoEscalation).unwrap(),
            CommandActionOutcome::AlreadyInstalled(_)
        ));
        assert_eq!(registry.writes.len(), 1);

        assert!(matches!(
            uninstall_command(&inputs, &mut registry, &mut NoEscalation).unwrap(),
            CommandActionOutcome::Removed(_)
        ));
        assert_eq!(
            registry.writes.last().unwrap().value,
            r"C:\Tools;C:\Windows"
        );
        assert_eq!(
            registry.writes.last().unwrap().kind,
            RegistryValueKind::ExpandString
        );
        assert_eq!(registry.broadcasts, 2);
    }

    #[test]
    fn windows_debug_build_is_unsupported_and_edits_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let inputs = windows_inputs(temp.path(), true);
        let mut registry = FakeRegistry::default();
        assert_eq!(
            install_command_default(&inputs, &mut registry, &mut NoEscalation).unwrap(),
            CommandActionOutcome::Unsupported
        );
        assert_eq!(
            uninstall_command(&inputs, &mut registry, &mut NoEscalation).unwrap(),
            CommandActionOutcome::Unsupported
        );
        assert!(registry.writes.is_empty());
        assert_eq!(registry.broadcasts, 0);
    }

    #[test]
    fn forced_escalation_setting_is_ignored_for_release_builds() {
        assert!(force_escalated_setting(true, Some("1")));
        assert!(!force_escalated_setting(false, Some("1")));
        assert!(!force_escalated_setting(true, Some("0")));
    }

    #[test]
    fn shim_dir_includes_mission_id_so_concurrent_missions_dont_collide() {
        // Regression guard for #55: when the per-crew "at most one live
        // mission" cap was lifted, two missions on the same crew can
        // run side by side. They share `crew_id` and (when the same
        // slot template is on both rosters) `slot_handle`, so the
        // shim's path key MUST also include `mission_id` to keep the
        // two RUNNER_* env exports separate. Two installs differing
        // only in `mission_id` must produce different dirs and
        // different baked env values.
        let app_data = tempfile::tempdir().unwrap();
        let event_log_a = app_data.path().join("missions/m-a/events.jsonl");
        let event_log_b = app_data.path().join("missions/m-b/events.jsonl");
        // The shim writer needs the source bin (for the `exec` line).
        // Stage a fake bundled CLI so the install has something to
        // point at — content is irrelevant; the shim just embeds the
        // path.
        let bin_dir = app_data.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join(AGENT_DEST_BIN_NAME), "#!/bin/sh\nexit 0\n").unwrap();

        let dir_a = install_session_runner_shim(
            app_data.path(),
            Some("crew-1"),
            "m-a",
            "architect",
            &event_log_a,
            None,
        )
        .unwrap();
        let dir_b = install_session_runner_shim(
            app_data.path(),
            Some("crew-1"),
            "m-b",
            "architect",
            &event_log_b,
            None,
        )
        .unwrap();

        assert_ne!(
            dir_a, dir_b,
            "shim dirs for two missions on the same crew + slot must differ",
        );
        #[cfg(unix)]
        assert!(
            dir_a.to_string_lossy().contains("/m-a/"),
            "dir_a must include mission_id m-a: {dir_a:?}",
        );
        #[cfg(windows)]
        assert!(
            dir_a.components().any(|part| part.as_os_str() == "m-a"),
            "dir_a must include mission_id m-a: {dir_a:?}",
        );
        #[cfg(unix)]
        assert!(
            dir_b.to_string_lossy().contains("/m-b/"),
            "dir_b must include mission_id m-b: {dir_b:?}",
        );
        #[cfg(windows)]
        assert!(
            dir_b.components().any(|part| part.as_os_str() == "m-b"),
            "dir_b must include mission_id m-b: {dir_b:?}",
        );

        // The baked RUNNER_MISSION_ID export must match the dir's
        // mission_id, not leak across — without this guarantee a slot
        // running in mission m-a could attribute events to m-b.
        let script_a = std::fs::read_to_string(dir_a.join("runner")).unwrap();
        let script_b = std::fs::read_to_string(dir_b.join("runner")).unwrap();
        assert!(
            script_a.contains("export RUNNER_MISSION_ID='m-a'"),
            "shim_a must export the m-a mission id: {script_a}",
        );
        assert!(
            script_b.contains("export RUNNER_MISSION_ID='m-b'"),
            "shim_b must export the m-b mission id: {script_b}",
        );
    }

    #[test]
    fn session_shim_has_exact_shell_contents() {
        let app_data = tempfile::tempdir().unwrap();
        let event_log = app_data.path().join("events.ndjson");
        let shim_dir = install_session_runner_shim_with_dev_data_dir(
            app_data.path(),
            Some("crew-1"),
            "mission-1",
            "coder",
            &event_log,
            Some("a'b"),
            None,
        )
        .unwrap();
        let runner_path = app_data.path().join("bin").join(AGENT_DEST_BIN_NAME);
        let runner_path = runner_path.to_string_lossy();
        #[cfg(windows)]
        let runner_path = runner_path.replace('\\', "/");
        assert_eq!(
            fs::read_to_string(shim_dir.join("runner")).unwrap(),
            format!(
                "#!/bin/sh\n# Auto-generated session shim. See cli_install::install_session_runner_shim.\nexport RUNNER_CREW_ID='crew-1'\nexport RUNNER_MISSION_ID='mission-1'\nexport RUNNER_HANDLE='coder'\nexport RUNNER_EVENT_LOG='{}'\nexport MISSION_CWD='a'\\''b'\nunset RUNNER_SESSION_CLI\nexec '{}' \"$@\"\n",
                event_log.display(), runner_path,
            ),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(shim_dir.join("runner"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
            assert!(!shim_dir.join("runner.cmd").exists());
        }
    }

    #[cfg(windows)]
    #[test]
    fn session_shim_has_exact_exe_config_and_refreshes_both_files() {
        let app_data = tempfile::tempdir().unwrap();
        let event_log = app_data.path().join("events.ndjson");
        let runner = app_data.path().join("bin").join(AGENT_DEST_BIN_NAME);
        for (crew, cwd) in [(Some("crew-1"), Some(r"C:\Agent Tools\repo")), (None, None)] {
            let shim_dir = install_session_runner_shim_with_dev_data_dir(
                app_data.path(),
                crew,
                "mission-1",
                "coder",
                &event_log,
                cwd,
                None,
            )
            .unwrap();
            let mut env = std::collections::BTreeMap::from([
                ("RUNNER_CREW_ID".to_owned(), crew.map(str::to_owned)),
                ("RUNNER_MISSION_ID".to_owned(), Some("mission-1".to_owned())),
                ("RUNNER_HANDLE".to_owned(), Some("coder".to_owned())),
                (
                    "RUNNER_EVENT_LOG".to_owned(),
                    Some(event_log.display().to_string()),
                ),
                ("RUNNER_SESSION_CLI".to_owned(), None),
            ]);
            if let Some(cwd) = cwd {
                env.insert("MISSION_CWD".to_owned(), Some(cwd.to_owned()));
            }
            let config: SessionShimConfig =
                serde_json::from_slice(&fs::read(shim_dir.join(SESSION_SHIM_CONFIG_NAME)).unwrap())
                    .unwrap();
            assert_eq!(
                config,
                SessionShimConfig {
                    runner: runner.clone(),
                    env
                }
            );
            let shell = fs::read_to_string(shim_dir.join("runner")).unwrap();
            assert_eq!(shell.contains("export MISSION_CWD="), cwd.is_some());
        }
    }

    #[test]
    fn exe_shim_links_the_cli_and_follows_its_updates() {
        let dir = tempfile::tempdir().unwrap();
        let runner = dir.path().join("cli");
        let shim_dir = dir.path().join("shim");
        fs::create_dir_all(&shim_dir).unwrap();
        let config = SessionShimConfig {
            runner: runner.clone(),
            env: Default::default(),
        };
        let shim = shim_dir.join(AGENT_DEST_BIN_NAME);

        install_exe_shim(&shim_dir, &config).unwrap();
        assert!(shim_dir.join(SESSION_SHIM_CONFIG_NAME).is_file());
        assert!(!shim.exists());

        fs::write(&runner, "old").unwrap();
        install_exe_shim(&shim_dir, &config).unwrap();
        assert_eq!(fs::read_to_string(&shim).unwrap(), "old");

        fs::remove_file(&runner).unwrap();
        fs::write(&runner, "new").unwrap();
        install_exe_shim(&shim_dir, &config).unwrap();
        assert_eq!(fs::read_to_string(&shim).unwrap(), "new");
    }

    #[test]
    fn exe_shim_removes_the_batch_shim_of_an_earlier_install() {
        let dir = tempfile::tempdir().unwrap();
        let batch = dir.path().join("runner.cmd");
        fs::write(&batch, "@echo off\r\n").unwrap();
        install_exe_shim(
            dir.path(),
            &SessionShimConfig {
                runner: dir.path().join("missing-cli"),
                env: Default::default(),
            },
        )
        .unwrap();
        assert!(!batch.exists());
    }

    #[test]
    fn session_runner_shim_bakes_private_dev_data_dir_verbatim_only_on_windows_debug() {
        let app_data = tempfile::tempdir().unwrap();
        let event_log = app_data.path().join("missions/m1/events.ndjson");
        let verbatim = r"c:/Temp/Bob's Private Profile/";

        let unset_dir = install_session_runner_shim_with_dev_data_dir(
            app_data.path(),
            Some("crew-1"),
            "mission-unset",
            "coder",
            &event_log,
            None,
            None,
        )
        .unwrap();
        let unset_shell = fs::read_to_string(unset_dir.join("runner")).unwrap();
        assert!(!unset_shell.contains(runner_core::app_paths::DEV_DATA_DIR_ENV));
        #[cfg(windows)]
        {
            let unset_cfg: SessionShimConfig = serde_json::from_slice(
                &fs::read(unset_dir.join(SESSION_SHIM_CONFIG_NAME)).unwrap(),
            )
            .unwrap();
            assert!(!unset_cfg
                .env
                .contains_key(runner_core::app_paths::DEV_DATA_DIR_ENV));
        }

        let private_dir = install_session_runner_shim_with_dev_data_dir(
            app_data.path(),
            Some("crew-1"),
            "mission-private",
            "coder",
            &event_log,
            None,
            Some(verbatim),
        )
        .unwrap();
        let private_shell = fs::read_to_string(private_dir.join("runner")).unwrap();
        #[cfg(all(windows, debug_assertions))]
        {
            assert!(
                private_shell.contains(&format!(
                    "export {}='{}'\n",
                    runner_core::app_paths::DEV_DATA_DIR_ENV,
                    sh_escape(verbatim)
                )),
                "{private_shell}"
            );
            let private_cfg: SessionShimConfig = serde_json::from_slice(
                &fs::read(private_dir.join(SESSION_SHIM_CONFIG_NAME)).unwrap(),
            )
            .unwrap();
            assert_eq!(
                private_cfg
                    .env
                    .get(runner_core::app_paths::DEV_DATA_DIR_ENV)
                    .and_then(|value| value.as_deref()),
                Some(verbatim)
            );
        }
        #[cfg(not(all(windows, debug_assertions)))]
        {
            assert!(!private_shell.contains(runner_core::app_paths::DEV_DATA_DIR_ENV));
            #[cfg(windows)]
            {
                let private_cfg: SessionShimConfig = serde_json::from_slice(
                    &fs::read(private_dir.join(SESSION_SHIM_CONFIG_NAME)).unwrap(),
                )
                .unwrap();
                assert!(!private_cfg
                    .env
                    .contains_key(runner_core::app_paths::DEV_DATA_DIR_ENV));
            }
        }
    }

    #[cfg(all(windows, debug_assertions))]
    #[test]
    fn windows_install_session_runner_shim_reads_live_dev_data_dir_env() {
        const MODE: &str = "RUNNER_TEST_SHIM_DEV_DIR_MODE";
        let verbatim = "c:/Temp/Live-Shim-Host/";
        if let Some(mode) = std::env::var_os(MODE) {
            let app_data = tempfile::tempdir().unwrap();
            let event_log = app_data.path().join("missions/m1/events.ndjson");
            let shim_dir = install_session_runner_shim(
                app_data.path(),
                Some("crew-1"),
                "mission-live",
                "coder",
                &event_log,
                None,
            )
            .unwrap();
            let shell = fs::read_to_string(shim_dir.join("runner")).unwrap();
            let cfg: SessionShimConfig =
                serde_json::from_slice(&fs::read(shim_dir.join(SESSION_SHIM_CONFIG_NAME)).unwrap())
                    .unwrap();
            match mode.to_str().unwrap() {
                "set" => {
                    assert!(
                        shell.contains("export RUNNER_DEV_DATA_DIR='c:/Temp/Live-Shim-Host/'\n"),
                        "{shell}"
                    );
                    assert_eq!(
                        cfg.env
                            .get(runner_core::app_paths::DEV_DATA_DIR_ENV)
                            .and_then(|v| v.as_deref()),
                        Some(verbatim)
                    );
                }
                "unset" => {
                    assert!(!shell.contains(runner_core::app_paths::DEV_DATA_DIR_ENV));
                    assert!(!cfg
                        .env
                        .contains_key(runner_core::app_paths::DEV_DATA_DIR_ENV));
                }
                other => panic!("unexpected mode {other}"),
            }
            return;
        }
        for (mode, val) in [("set", Some(verbatim)), ("unset", None)] {
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "cli_install::tests::windows_install_session_runner_shim_reads_live_dev_data_dir_env",
                "--nocapture",
            ])
            .env_remove(runner_core::app_paths::DEV_DATA_DIR_ENV)
            .env(MODE, mode);
            if let Some(val) = val {
                cmd.env(runner_core::app_paths::DEV_DATA_DIR_ENV, val);
            }
            let output = cmd.output().unwrap();
            assert!(
                output.status.success(),
                "mode={mode}\nstdout={}\nstderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
