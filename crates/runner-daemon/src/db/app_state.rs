use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use runner_core::protocol::files::RECENT_FOLDERS;
use runner_core::protocol::terminal::TerminalPalette;
use runner_core::protocol::usage::AgentUsage;
use runner_core::runtime::Runtime;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::DbPool;
use crate::error::Result;

pub(super) const SEED_MARKER_KEY: &str = "default_crew_seeded";
pub(crate) const ONBOARDING_COMPLETED_KEY: &str = "onboarding_completed";
const LOGIN_SHELL_ENV_LKG_KEY: &str = "login_shell_env_lkg";
const RUNTIME_OVERRIDES_KEY: &str = "runtime_overrides";
const RUNTIME_LAUNCH_OPTIONS_KEY: &str = "runtime_launch_options";
const RUNTIME_EXECUTION_PREFERENCES_KEY: &str = "runtime_execution_preferences";
const WSL_DISCOVERY_LKG_KEY: &str = "wsl_discovery_lkg";
const TERMINAL_PALETTE_KEY: &str = "terminal_palette";
const USAGE_LKG_KEY: &str = "usage_lkg";
const FILES_RECENT_FOLDERS_KEY: &str = "files_recent_folders";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginShellEnvLkg {
    pub env: crate::shell_path::LoginShellEnv,
    pub shell: String,
    pub captured_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageLkg {
    pub runtimes: HashMap<Runtime, AgentUsage>,
    pub claude_accounts: BTreeMap<String, AgentUsage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wsl: Vec<(String, String, Runtime, AgentUsage)>,
}

pub(super) fn ensure_app_state_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _app_state (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
         )",
    )?;
    Ok(())
}

pub(crate) fn app_state_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM _app_state WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn app_state_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO _app_state (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub(crate) fn app_state_delete(conn: &Connection, key: &str) -> Result<()> {
    conn.execute("DELETE FROM _app_state WHERE key = ?1", params![key])?;
    Ok(())
}

pub(crate) fn onboarding_completed_at_conn(conn: &Connection) -> Result<Option<String>> {
    app_state_get(conn, ONBOARDING_COMPLETED_KEY)
}

pub fn onboarding_completed_at(pool: &DbPool) -> Result<Option<String>> {
    let conn = pool.get()?;
    onboarding_completed_at_conn(&conn)
}

pub fn is_onboarding_completed(pool: &DbPool) -> Result<bool> {
    Ok(onboarding_completed_at(pool)?.is_some())
}

/// Records onboarding completion if it is not already set, preserving the
/// first completion timestamp. Returns `true` if newly marked.
pub(crate) fn mark_onboarding_completed_conn(conn: &Connection) -> Result<bool> {
    let changed = conn.execute(
        "INSERT OR IGNORE INTO _app_state (key, value) VALUES (?1, ?2)",
        params![ONBOARDING_COMPLETED_KEY, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(changed > 0)
}

pub fn mark_onboarding_completed(pool: &DbPool) -> Result<bool> {
    let conn = pool.get()?;
    mark_onboarding_completed_conn(&conn)
}

pub fn login_shell_env_lkg(pool: &DbPool) -> Result<Option<LoginShellEnvLkg>> {
    let conn = pool.get()?;
    app_state_get(&conn, LOGIN_SHELL_ENV_LKG_KEY)?
        .map(|value| serde_json::from_str(&value).map_err(Into::into))
        .transpose()
}

pub fn set_login_shell_env_lkg(pool: &DbPool, snapshot: &LoginShellEnvLkg) -> Result<()> {
    let conn = pool.get()?;
    app_state_set(
        &conn,
        LOGIN_SHELL_ENV_LKG_KEY,
        &serde_json::to_string(snapshot)?,
    )
}

pub fn usage_lkg(pool: &DbPool) -> Result<Option<UsageLkg>> {
    let conn = pool.get()?;
    app_state_get(&conn, USAGE_LKG_KEY)?
        .map(|value| serde_json::from_str(&value).map_err(Into::into))
        .transpose()
}

pub fn set_usage_lkg(pool: &DbPool, usage: &UsageLkg) -> Result<()> {
    let conn = pool.get()?;
    app_state_set(&conn, USAGE_LKG_KEY, &serde_json::to_string(usage)?)
}

pub fn terminal_palette(pool: &DbPool) -> Result<Option<TerminalPalette>> {
    let conn = pool.get()?;
    app_state_get(&conn, TERMINAL_PALETTE_KEY)?
        .map(|value| serde_json::from_str(&value).map_err(Into::into))
        .transpose()
}

pub fn set_terminal_palette(pool: &DbPool, palette: &TerminalPalette) -> Result<()> {
    let conn = pool.get()?;
    app_state_set(
        &conn,
        TERMINAL_PALETTE_KEY,
        &serde_json::to_string(palette)?,
    )
}

/// The Files view's recently chosen folders, newest first (#634).
pub fn files_recent_folders(pool: &DbPool) -> Result<Vec<PathBuf>> {
    let conn = pool.get()?;
    Ok(app_state_get(&conn, FILES_RECENT_FOLDERS_KEY)?
        .map(|value| serde_json::from_str(&value))
        .transpose()?
        .unwrap_or_default())
}

/// Moves `folder` to the front of the recent folders, keeping the last
/// [`RECENT_FOLDERS`].
pub fn push_files_recent_folder(pool: &DbPool, folder: &Path) -> Result<()> {
    let mut conn = pool.get()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut folders: Vec<PathBuf> = app_state_get(&tx, FILES_RECENT_FOLDERS_KEY)?
        .map(|value| serde_json::from_str(&value))
        .transpose()?
        .unwrap_or_default();
    folders.retain(|recent| recent != folder);
    folders.insert(0, folder.to_path_buf());
    folders.truncate(RECENT_FOLDERS);
    app_state_set(
        &tx,
        FILES_RECENT_FOLDERS_KEY,
        &serde_json::to_string(&folders)?,
    )?;
    tx.commit()?;
    Ok(())
}

pub fn runtime_overrides(pool: &DbPool) -> Result<BTreeMap<String, String>> {
    let conn = pool.get()?;
    Ok(app_state_get(&conn, RUNTIME_OVERRIDES_KEY)?
        .map(|value| serde_json::from_str(&value))
        .transpose()?
        .unwrap_or_default())
}

pub fn runtime_launch_options(
    pool: &DbPool,
) -> Result<BTreeMap<String, runner_core::protocol::runtime::RuntimeLaunchOptions>> {
    let conn = pool.get()?;
    Ok(app_state_get(&conn, RUNTIME_LAUNCH_OPTIONS_KEY)?
        .map(|value| serde_json::from_str(&value))
        .transpose()?
        .unwrap_or_default())
}

fn update_runtime_launch_options(
    pool: &DbPool,
    runtime: Runtime,
    mutate: impl FnOnce(&mut runner_core::protocol::runtime::RuntimeLaunchOptions),
) -> Result<()> {
    let mut conn = pool.get()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut options: BTreeMap<String, runner_core::protocol::runtime::RuntimeLaunchOptions> =
        app_state_get(&tx, RUNTIME_LAUNCH_OPTIONS_KEY)?
            .map(|value| serde_json::from_str(&value))
            .transpose()?
            .unwrap_or_default();
    let entry = options.entry(runtime.key().into()).or_default();
    mutate(entry);
    app_state_set(
        &tx,
        RUNTIME_LAUNCH_OPTIONS_KEY,
        &serde_json::to_string(&options)?,
    )?;
    tx.commit()?;
    Ok(())
}

pub fn set_runtime_launch_option(
    pool: &DbPool,
    runtime: Runtime,
    option: runner_core::protocol::runtime::RuntimeLaunchOption,
    enabled: bool,
) -> Result<()> {
    update_runtime_launch_options(pool, runtime, |entry| entry.set(option, enabled))
}

pub fn set_runtime_custom_flags(pool: &DbPool, runtime: Runtime, custom_flags: &str) -> Result<()> {
    update_runtime_launch_options(pool, runtime, |entry| {
        entry.custom_flags = custom_flags.to_owned();
    })
}

pub fn set_runtime_override(pool: &DbPool, runtime: &str, path: Option<&str>) -> Result<()> {
    let mut conn = pool.get()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut overrides: BTreeMap<String, String> = app_state_get(&tx, RUNTIME_OVERRIDES_KEY)?
        .map(|value| serde_json::from_str(&value))
        .transpose()?
        .unwrap_or_default();
    match path {
        Some(path) => {
            overrides.insert(runtime.to_string(), path.to_string());
        }
        None => {
            overrides.remove(runtime);
        }
    }
    app_state_set(
        &tx,
        RUNTIME_OVERRIDES_KEY,
        &serde_json::to_string(&overrides)?,
    )?;
    tx.commit()?;
    Ok(())
}

pub fn runtime_execution_preferences(
    pool: &DbPool,
) -> Result<BTreeMap<String, runner_core::wsl_paths::ExecutionPreference>> {
    let conn = pool.get()?;
    Ok(app_state_get(&conn, RUNTIME_EXECUTION_PREFERENCES_KEY)?
        .map(|value| serde_json::from_str(&value))
        .transpose()?
        .unwrap_or_default())
}

pub fn set_runtime_execution_preference(
    pool: &DbPool,
    runtime: Runtime,
    preference: runner_core::wsl_paths::ExecutionPreference,
) -> Result<()> {
    let mut conn = pool.get()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut prefs: BTreeMap<String, runner_core::wsl_paths::ExecutionPreference> =
        app_state_get(&tx, RUNTIME_EXECUTION_PREFERENCES_KEY)?
            .map(|value| serde_json::from_str(&value))
            .transpose()?
            .unwrap_or_default();
    if preference.is_native() {
        prefs.remove(runtime.key());
    } else {
        prefs.insert(runtime.key().to_owned(), preference);
    }
    app_state_set(
        &tx,
        RUNTIME_EXECUTION_PREFERENCES_KEY,
        &serde_json::to_string(&prefs)?,
    )?;
    tx.commit()?;
    Ok(())
}

pub fn wsl_discovery_lkg(pool: &DbPool) -> Result<BTreeMap<String, crate::wsl::WslLkgSnapshot>> {
    let conn = pool.get()?;
    Ok(app_state_get(&conn, WSL_DISCOVERY_LKG_KEY)?
        .map(|value| serde_json::from_str(&value))
        .transpose()?
        .unwrap_or_default())
}

pub fn set_wsl_discovery_lkg(
    pool: &DbPool,
    distro: &str,
    mut snapshot: crate::wsl::WslLkgSnapshot,
) -> Result<()> {
    let mut conn = pool.get()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut map: BTreeMap<String, crate::wsl::WslLkgSnapshot> =
        app_state_get(&tx, WSL_DISCOVERY_LKG_KEY)?
            .map(|value| serde_json::from_str(&value))
            .transpose()?
            .unwrap_or_default();
    // Launch preflight refreshes environment metadata without probing CLIs.
    // Reuse only the same user's probes, inside the same write transaction.
    if snapshot.runtimes.is_empty() {
        if let Some(previous) = map.get_mut(distro).filter(|old| {
            old.user.is_some()
                && old.user == snapshot.user
                && old.linux_home == snapshot.linux_home
                && old.shell == snapshot.shell
                && old.automount_root == snapshot.automount_root
        }) {
            snapshot.runtimes = std::mem::take(&mut previous.runtimes);
        }
    }
    map.insert(distro.to_owned(), snapshot);
    app_state_set(&tx, WSL_DISCOVERY_LKG_KEY, &serde_json::to_string(&map)?)?;
    tx.commit()?;
    Ok(())
}
