use std::collections::HashMap;
use std::io::{Read, Seek, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{direct_chat_path, RuntimeCommandSource, SharedDiscoveryState, SharedShellEnv};
use crate::db::DbPool;
use crate::events::EventChannel;
use crate::model::Runtime;
use crate::ops::runtime::RuntimeCatalogOption;
use crate::session::process::{prepare_headless_fork, ProcessTree};
use crate::shell_path::LoginShellEnv;

pub(crate) fn discovery_runtimes() -> Vec<Runtime> {
    let mut runtimes: Vec<_> = Runtime::ALL
        .into_iter()
        .filter_map(|runtime| {
            crate::runtimes::adapter(runtime)
                .model_discovery()
                .map(|source| (source.order, runtime))
        })
        .collect();
    runtimes.sort_by_key(|(order, _)| *order);
    runtimes.into_iter().map(|(_, runtime)| runtime).collect()
}
const REFRESH_SECONDS: i64 = 10 * 60;
const MAX_OUTPUT_BYTES: u64 = 32 * 1024 * 1024;
// Bump when a runtime parser's grouping or ID normalization changes so cached
// entries refresh immediately.
const CACHE_VERSION: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ModelSource {
    command: String,
    executable: Option<Fingerprint>,
    config_home: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Fingerprint {
    modified_ms: Option<i64>,
    len: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCatalog {
    pub(crate) models: Vec<RuntimeCatalogOption>,
    pub(crate) default_model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CatalogRecord {
    version: u32,
    source: ModelSource,
    captured_at: i64,
    catalog: ModelCatalog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Timeout,
    QueryFailed,
    InvalidOutput,
    EmptyCatalog,
}

impl Reason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::QueryFailed => "query_failed",
            Self::InvalidOutput => "invalid_output",
            Self::EmptyCatalog => "empty_catalog",
        }
    }
}

/// Internal env markers passed via `LoginShellEnv.vars` to execute a runtime's
/// `model_discovery()` query inside a running WSL2 distribution (#988).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const WSL_MODEL_DISTRO_ENV: &str = "__RUNNER_WSL_MODEL_DISTRO";
const WSL_MODEL_USER_ENV: &str = "__RUNNER_WSL_MODEL_USER";
const WSL_MODEL_HOME_ENV: &str = "__RUNNER_WSL_MODEL_HOME";

#[derive(Debug, Clone, Default)]
pub(crate) struct ModelDiscovery {
    runtimes: HashMap<Runtime, RuntimeModels>,
    wsl_runtimes: HashMap<(String, String, Runtime), RuntimeModels>,
    wsl_refresh_queued: HashMap<Runtime, bool>,
}

#[derive(Debug, Clone, Default)]
struct RuntimeModels {
    loaded: bool,
    cached: Option<CatalogRecord>,
    in_flight: bool,
    refresh_queued: bool,
    last_attempt: Option<(ModelSource, i64)>,
}

impl ModelDiscovery {
    pub(crate) fn catalog(&self, runtime: Runtime, source: &ModelSource) -> Option<&ModelCatalog> {
        self.runtimes
            .get(&runtime)?
            .cached
            .as_ref()
            .filter(|record| &record.source == source)
            .map(|record| &record.catalog)
    }

    pub(crate) fn wsl_catalog(
        &self,
        distro: &str,
        user: &str,
        runtime: Runtime,
    ) -> Option<&ModelCatalog> {
        self.wsl_runtimes
            .get(&(distro.to_ascii_lowercase(), user.to_owned(), runtime))?
            .cached
            .as_ref()
            .map(|record| &record.catalog)
    }

    pub(crate) fn queue_wsl_refresh(&mut self, runtimes: &[Runtime], force: bool) {
        for &runtime in runtimes {
            let entry = self.wsl_refresh_queued.entry(runtime).or_insert(false);
            *entry |= force;
        }
    }

    pub(crate) fn take_wsl_refresh(&mut self) -> Vec<(Runtime, bool)> {
        self.wsl_refresh_queued.drain().collect()
    }

    fn begin_wsl(
        &mut self,
        distro: &str,
        user: &str,
        runtime: Runtime,
        source: &ModelSource,
        force: bool,
        now: i64,
    ) -> bool {
        let state = self
            .wsl_runtimes
            .entry((distro.to_ascii_lowercase(), user.to_owned(), runtime))
            .or_default();
        if state.in_flight {
            return false;
        }
        let force = std::mem::take(&mut state.refresh_queued) || force;
        let recent = |at| (0..REFRESH_SECONDS).contains(&now.saturating_sub(at));
        if !force
            && (state
                .cached
                .as_ref()
                .is_some_and(|record| &record.source == source && recent(record.captured_at))
                || state
                    .last_attempt
                    .as_ref()
                    .is_some_and(|(last, at)| last == source && recent(*at)))
        {
            return false;
        }
        state.in_flight = true;
        true
    }

    fn finish_wsl(
        &mut self,
        distro: &str,
        user: &str,
        runtime: Runtime,
        source: ModelSource,
        now: i64,
        catalog: Option<ModelCatalog>,
    ) -> Option<CatalogRecord> {
        let state = self
            .wsl_runtimes
            .entry((distro.to_ascii_lowercase(), user.to_owned(), runtime))
            .or_default();
        state.in_flight = false;
        state.last_attempt = Some((source.clone(), now));
        let record = CatalogRecord {
            version: CACHE_VERSION,
            source,
            captured_at: now,
            catalog: catalog?,
        };
        state.cached = Some(record.clone());
        Some(record)
    }

    pub(crate) fn queue_refresh(&mut self, runtimes: &[Runtime]) {
        for &runtime in runtimes.iter().filter(|runtime| {
            crate::runtimes::adapter(**runtime)
                .model_discovery()
                .is_some()
        }) {
            self.runtimes.entry(runtime).or_default().refresh_queued = true;
        }
    }

    fn begin(&mut self, runtime: Runtime, source: &ModelSource, force: bool, now: i64) -> bool {
        let state = self.runtimes.entry(runtime).or_default();
        if state.in_flight {
            return false;
        }
        let force = std::mem::take(&mut state.refresh_queued) || force;
        let recent = |at| (0..REFRESH_SECONDS).contains(&now.saturating_sub(at));
        if !force
            && (state
                .cached
                .as_ref()
                .is_some_and(|record| &record.source == source && recent(record.captured_at))
                || state
                    .last_attempt
                    .as_ref()
                    .is_some_and(|(last, at)| last == source && recent(*at)))
        {
            return false;
        }
        state.in_flight = true;
        true
    }

    fn finish(
        &mut self,
        runtime: Runtime,
        source: ModelSource,
        now: i64,
        catalog: Option<ModelCatalog>,
    ) -> Option<CatalogRecord> {
        let state = self.runtimes.entry(runtime).or_default();
        state.in_flight = false;
        state.last_attempt = Some((source.clone(), now));
        let record = CatalogRecord {
            version: CACHE_VERSION,
            source,
            captured_at: now,
            catalog: catalog?,
        };
        state.cached = Some(record.clone());
        Some(record)
    }
}

pub(crate) fn load_cached(pool: &DbPool, discovery: &SharedDiscoveryState, events: &EventChannel) {
    let mut changed = false;
    for runtime in discovery_runtimes() {
        if discovery.read().is_ok_and(|state| {
            state
                .models
                .runtimes
                .get(&runtime)
                .is_some_and(|state| state.loaded)
        }) {
            continue;
        }
        let cached = read_cached(pool, runtime);
        if let Ok(mut state) = discovery.write() {
            let state = state.models.runtimes.entry(runtime).or_default();
            if !state.loaded {
                state.loaded = true;
                changed |= cached.is_some();
                state.cached = cached;
            }
        }
    }
    if changed {
        events.emit("runtime/changed", &());
    }
}

pub(crate) fn load_wsl_cached(
    pool: &DbPool,
    distro: &str,
    user: &str,
    discovery: &SharedDiscoveryState,
    events: Option<&EventChannel>,
) {
    let mut changed = false;
    let distro_lower = distro.to_ascii_lowercase();
    for runtime in discovery_runtimes() {
        if !runner_core::wsl_paths::wsl_v1_supported(runtime) {
            continue;
        }
        let key = (distro_lower.clone(), user.to_owned(), runtime);
        if discovery.read().is_ok_and(|state| {
            state
                .models
                .wsl_runtimes
                .get(&key)
                .is_some_and(|entry| entry.loaded)
        }) {
            continue;
        }
        let cached = read_wsl_cached(pool, distro, user, runtime);
        if let Ok(mut state) = discovery.write() {
            let entry = state.models.wsl_runtimes.entry(key).or_default();
            if !entry.loaded {
                entry.loaded = true;
                changed |= cached.is_some();
                entry.cached = cached;
            }
        }
    }
    if changed {
        if let Some(events) = events {
            events.emit("runtime/changed", &());
        }
    }
}

/// Triggers non-waking background `model_discovery()` queries inside a running
/// WSL2 distribution for `runtimes` that have a detected, >= `min_version` CLI (#988).
pub(crate) fn request_wsl(
    pool: &Arc<DbPool>,
    wsl: &Arc<crate::wsl::WslService>,
    discovery: &SharedDiscoveryState,
    events: &EventChannel,
    runtimes: &[Runtime],
    force: bool,
) {
    let Some(snapshot) = wsl.status_snapshot_with_events(pool, false, Some(events)) else {
        return;
    };
    let Some(distro) = snapshot.distro.clone() else {
        return;
    };
    if let Some(user) = snapshot.user.as_deref() {
        load_wsl_cached(pool, &distro, user, discovery, Some(events));
    }
    if snapshot.state != runner_core::protocol::runtime::WslDistroState::Running {
        return;
    }
    if snapshot.user.is_none() || wsl.is_status_refreshing() {
        // Background WSL status refresh is still populating probes/user; queue
        // this model request so it runs against the fresh snapshot once ready.
        if let Ok(mut state) = discovery.write() {
            state.models.queue_wsl_refresh(runtimes, force);
        }
        return;
    }
    let Some(user) = snapshot.user.clone() else {
        return;
    };
    let linux_home = snapshot.linux_home.clone();
    let Some(captured_env) = wsl.cached_login_env(&distro, &user) else {
        return;
    };
    let linux_path = captured_env
        .get("PATH")
        .cloned()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| crate::wsl::DEFAULT_LINUX_PATH.to_owned());

    for &runtime in runtimes.iter().filter(|runtime| {
        runner_core::wsl_paths::wsl_v1_supported(**runtime)
            && crate::runtimes::adapter(**runtime)
                .model_discovery()
                .is_some()
    }) {
        let Some(probe) = snapshot
            .runtimes
            .iter()
            .find(|probe| probe.runtime == runtime)
        else {
            continue;
        };
        let Some(command) = probe.detected_path.clone() else {
            continue;
        };
        if probe.below_minimum {
            continue;
        }
        let source = ModelSource {
            command: command.clone(),
            executable: None,
            config_home: linux_home
                .as_ref()
                .map(|h| PathBuf::from(format!("wsl:{distro}:{h}"))),
        };
        if !discovery.write().is_ok_and(|mut state| {
            state
                .models
                .begin_wsl(&distro, &user, runtime, &source, force, now())
        }) {
            continue;
        }
        let mut vars = captured_env.clone();
        vars.insert(WSL_MODEL_DISTRO_ENV.to_owned(), distro.clone());
        vars.insert(WSL_MODEL_USER_ENV.to_owned(), user.clone());
        if let Some(ref home) = linux_home {
            vars.insert(WSL_MODEL_HOME_ENV.to_owned(), home.clone());
        }
        let env = LoginShellEnv {
            path: Some(linux_path.clone()),
            vars,
        };
        let pool = Arc::clone(pool);
        let wsl = Arc::clone(wsl);
        let discovery = Arc::clone(discovery);
        let events = events.clone();
        let distro = distro.clone();
        let user = user.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            // Never wake a distro that stopped between scheduling and execution.
            let catalog = if !wsl.is_distro_running(&distro) {
                None
            } else {
                let query = crate::runtimes::adapter(runtime).model_discovery().unwrap();
                let method = query.method;
                match (query.query)(&source.command, &env) {
                    Ok(catalog) => {
                        log::info!(
                            "runtime_wsl_model_query_succeeded distro={distro} runtime={runtime} method={method} models={} duration_ms={}",
                            catalog.models.len(),
                            started.elapsed().as_millis()
                        );
                        Some(catalog)
                    }
                    Err(reason) => {
                        log::debug!(
                            "runtime_wsl_model_query_failed distro={distro} runtime={runtime} reason={} duration_ms={}",
                            reason.as_str(),
                            started.elapsed().as_millis()
                        );
                        None
                    }
                }
            };
            let captured_at = now();
            if let Some(catalog) = &catalog {
                persist_wsl(
                    &pool,
                    &distro,
                    &user,
                    runtime,
                    &CatalogRecord {
                        version: CACHE_VERSION,
                        source: source.clone(),
                        captured_at,
                        catalog: catalog.clone(),
                    },
                );
            }
            let changed = discovery.write().is_ok_and(|mut state| {
                state
                    .models
                    .finish_wsl(&distro, &user, runtime, source, captured_at, catalog)
                    .is_some()
            });
            if changed {
                events.emit("runtime/changed", &());
            }
        });
    }
}

pub(crate) fn request(
    pool: &Arc<DbPool>,
    shell_env: &SharedShellEnv,
    discovery: &SharedDiscoveryState,
    events: &EventChannel,
    runtimes: &[Runtime],
    force: bool,
) {
    load_cached(pool, discovery, events);
    for &runtime in runtimes.iter().filter(|runtime| {
        crate::runtimes::adapter(**runtime)
            .model_discovery()
            .is_some()
    }) {
        let Some((source, env)) =
            current_source_and_env(runtime, pool, shell_env, discovery, Some(events))
        else {
            continue;
        };
        if !discovery
            .write()
            .is_ok_and(|mut state| state.models.begin(runtime, &source, force, now()))
        {
            continue;
        }
        let pool = Arc::clone(pool);
        let shell_env = Arc::clone(shell_env);
        let discovery = Arc::clone(discovery);
        let events = events.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let query = crate::runtimes::adapter(runtime).model_discovery().unwrap();
            let method = query.method;
            let result = (query.query)(&source.command, &env);
            let duration_ms = started.elapsed().as_millis();
            let current =
                current_source_with_events(runtime, &pool, &shell_env, &discovery, Some(&events));
            let applied = current.as_ref() == Some(&source);
            let catalog = match result {
                Ok(catalog) => {
                    log::info!("runtime_model_query_succeeded runtime={runtime} method={method} models={} duration_ms={duration_ms} applied={applied}", catalog.models.len());
                    applied.then_some(catalog)
                }
                Err(reason) => {
                    log::debug!("runtime_model_query_failed runtime={runtime} reason={} duration_ms={duration_ms}", reason.as_str());
                    None
                }
            };
            let captured_at = now();
            if let Some(catalog) = &catalog {
                // Queries stay coalesced during the write, without blocking catalog readers.
                persist(
                    &pool,
                    runtime,
                    &CatalogRecord {
                        version: CACHE_VERSION,
                        source: source.clone(),
                        captured_at,
                        catalog: catalog.clone(),
                    },
                );
            }
            let changed = discovery.write().is_ok_and(|mut state| {
                state
                    .models
                    .finish(runtime, source, captured_at, catalog)
                    .is_some()
            });
            if changed {
                events.emit("runtime/changed", &());
            }
            if !applied && current.is_some() {
                request(&pool, &shell_env, &discovery, &events, &[runtime], false);
            }
        });
    }
}

#[cfg(all(test, unix))]
fn current_source(
    runtime: Runtime,
    pool: &DbPool,
    shell_env: &SharedShellEnv,
    discovery: &SharedDiscoveryState,
) -> Option<ModelSource> {
    current_source_and_env(runtime, pool, shell_env, discovery, None).map(|(source, _)| source)
}

fn current_source_with_events(
    runtime: Runtime,
    pool: &DbPool,
    shell_env: &SharedShellEnv,
    discovery: &SharedDiscoveryState,
    events: Option<&EventChannel>,
) -> Option<ModelSource> {
    current_source_and_env(runtime, pool, shell_env, discovery, events).map(|(source, _)| source)
}

fn current_source_and_env(
    runtime: Runtime,
    pool: &DbPool,
    shell_env: &SharedShellEnv,
    discovery: &SharedDiscoveryState,
    events: Option<&EventChannel>,
) -> Option<(ModelSource, LoginShellEnv)> {
    let command = crate::runtime_status::effective_runtime_command_with_events(
        runtime, pool, shell_env, discovery, events,
    )
    .ok()?;
    if command.source == RuntimeCommandSource::Catalog {
        return None;
    }
    if let Some(minimum) = crate::runtimes::adapter(runtime)
        .catalog()
        .and_then(|catalog| catalog.min_version)
    {
        let below = discovery.read().ok().is_some_and(|state| {
            super::versions::below_minimum(
                state.versions.installed(runtime, &command.command),
                Some(minimum),
            )
        });
        if below {
            return None;
        }
    }
    let mut env = shell_env.read().ok()?.clone();
    let mut source = source_with_env(runtime, &command.command, &env);
    if runtime == Runtime::ClaudeCode {
        if let Some(main) = crate::runtimes::claude_code::accounts::sharing::main_account(pool) {
            source.config_home = Some(main.folder.clone().into());
            env.vars.insert(
                crate::runtimes::claude_code::accounts::sharing::MAIN_NATIVE.into(),
                main.native.to_string(),
            );
            if main.native {
                env.vars.remove("CLAUDE_CONFIG_DIR");
            } else {
                env.vars.insert("CLAUDE_CONFIG_DIR".into(), main.folder);
            }
        }
    }
    Some((source, env))
}

pub(crate) fn source_with_main(
    runtime: Runtime,
    command: &str,
    env: &LoginShellEnv,
    pool: Option<&DbPool>,
) -> ModelSource {
    let mut source = source_with_env(runtime, command, env);
    if runtime == Runtime::ClaudeCode {
        if let Some(main) =
            pool.and_then(crate::runtimes::claude_code::accounts::sharing::main_account)
        {
            source.config_home = Some(main.folder.into());
        }
    }
    source
}

#[cfg(test)]
pub(crate) fn source(runtime: Runtime, command: &str) -> ModelSource {
    source_with_env(runtime, command, &Default::default())
}
pub(crate) fn source_with_env(runtime: Runtime, command: &str, env: &LoginShellEnv) -> ModelSource {
    let executable = std::fs::metadata(command).ok().map(|metadata| Fingerprint {
        modified_ms: metadata
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok()),
        len: metadata.len(),
    });
    let config_home = crate::runtimes::adapter(runtime).discovery_home(env);
    ModelSource {
        command: command.into(),
        executable,
        config_home,
    }
}

fn cache_key(runtime: Runtime) -> String {
    format!("runtime_model_catalog:{}", runtime.key())
}

fn wsl_cache_key(distro: &str, user: &str, runtime: Runtime) -> String {
    format!(
        "runtime_model_catalog_wsl_v2:{}:{}:{user}:{}",
        distro.len(),
        distro.to_ascii_lowercase(),
        runtime.key()
    )
}

fn read_wsl_cached(
    pool: &DbPool,
    distro: &str,
    user: &str,
    runtime: Runtime,
) -> Option<CatalogRecord> {
    let conn = pool.get().ok()?;
    let json = crate::db::app_state_get(&conn, &wsl_cache_key(distro, user, runtime)).ok()??;
    serde_json::from_str::<Vec<CatalogRecord>>(&json)
        .ok()?
        .into_iter()
        .find(|record| record.version == CACHE_VERSION && !record.catalog.models.is_empty())
}

fn persist_wsl(pool: &DbPool, distro: &str, user: &str, runtime: Runtime, record: &CatalogRecord) {
    let written = (|| -> crate::error::Result<()> {
        let conn = pool.get()?;
        crate::db::app_state_set(
            &conn,
            &wsl_cache_key(distro, user, runtime),
            &serde_json::to_string(&[record])?,
        )
    })();
    if let Err(error) = written {
        log::debug!(
            "runtime_wsl_model_cache_write_failed distro={distro} runtime={runtime} error={error}"
        );
    }
}

fn read_cached(pool: &DbPool, runtime: Runtime) -> Option<CatalogRecord> {
    let conn = pool.get().ok()?;
    let json = crate::db::app_state_get(&conn, &cache_key(runtime)).ok()??;
    // Keep reading the existing record envelope so this simplification preserves the offline cache.
    serde_json::from_str::<Vec<CatalogRecord>>(&json)
        .ok()?
        .into_iter()
        .find(|record| record.version == CACHE_VERSION && !record.catalog.models.is_empty())
}

fn persist(pool: &DbPool, runtime: Runtime, record: &CatalogRecord) {
    let written = (|| -> crate::error::Result<()> {
        let conn = pool.get()?;
        crate::db::app_state_set(
            &conn,
            &cache_key(runtime),
            &serde_json::to_string(&[record])?,
        )
    })();
    if let Err(error) = written {
        log::debug!("runtime_model_cache_write_failed runtime={runtime} error={error}");
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub(crate) struct Query<'a> {
    pub(crate) executable: &'a str,
    pub(crate) args: &'a [&'a str],
    pub(crate) stdin: Option<&'a [u8]>,
    pub(crate) env: &'a LoginShellEnv,
    pub(crate) timeout: Duration,
}

/// Stdout of one bounded, headless command, or `None` when it fails, times
/// out, or exits non-zero. Shares `run`'s process-tree handling.
pub(crate) fn command_output(
    executable: &str,
    args: &[&str],
    env: &LoginShellEnv,
    timeout: Duration,
) -> Option<Vec<u8>> {
    run(Query {
        executable,
        args,
        stdin: None,
        env,
        timeout,
    })
    .ok()
}

pub(crate) fn command_output_with_stderr(
    executable: &str,
    args: &[&str],
    env: &LoginShellEnv,
    timeout: Duration,
) -> Option<Vec<u8>> {
    run_process(
        Query {
            executable,
            args,
            stdin: None,
            env,
            timeout,
        },
        true,
    )
    .ok()
}

/// Runs one bounded, headless query off the UI thread. Owned processes and
/// their descendants are terminated on timeout and reaped on every path.
pub(crate) fn run(query: Query<'_>) -> Result<Vec<u8>, Reason> {
    match run_process(query, false) {
        Ok(output) => Ok(output),
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => Err(Reason::Timeout),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => Err(Reason::InvalidOutput),
        Err(_) => Err(Reason::QueryFailed),
    }
}

// Keep credentials out of both Win32 and Linux command lines. Separate transport
// names preserve case-distinct Linux variables (e.g. http_proxy and HTTP_PROXY)
// without changing the Windows PATH used to launch wsl.exe or consuming stdin.
pub(crate) fn wsl_model_exports(
    cmd: &mut Command,
    path: &str,
    vars: &std::collections::BTreeMap<String, String>,
) -> String {
    let mut script = String::new();
    let mut forwarded = Vec::new();
    for (name, value) in
        std::iter::once(("PATH", path)).chain(vars.iter().filter_map(|(key, value)| {
            let key = key.as_str();
            (key != "PATH"
                && crate::wsl::should_capture_wsl_env_key(key)
                && crate::session::launch::is_valid_env_name(key))
            .then_some((key, value.as_str()))
        }))
    {
        let transport = format!("RUNNER_WSL_MODEL_VAR_{}", forwarded.len());
        cmd.env(&transport, value);
        script.push_str(&format!(
            "export {name}=\"${transport}\"\nunset {transport}\n"
        ));
        forwarded.push(format!("{transport}/u"));
    }
    let existing = std::env::var("WSLENV").unwrap_or_default();
    if !existing.is_empty() {
        forwarded.push(existing);
    }
    cmd.env("WSLENV", forwarded.join(":"));
    script
}

fn run_process(query: Query<'_>, merge_stderr: bool) -> std::io::Result<Vec<u8>> {
    let mut output = tempfile::tempfile()?;
    let mut command = if let (Some(distro), Some(user)) = (
        query.env.vars.get(WSL_MODEL_DISTRO_ENV),
        query.env.vars.get(WSL_MODEL_USER_ENV),
    ) {
        let linux_path = query
            .env
            .path
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or(crate::wsl::DEFAULT_LINUX_PATH);
        let linux_home = query
            .env
            .vars
            .get(WSL_MODEL_HOME_ENV)
            .map(String::as_str)
            .filter(|h| h.starts_with('/'));
        let mut cmd = Command::new("wsl.exe");
        let mut script = wsl_model_exports(&mut cmd, linux_path, &query.env.vars);
        script.push_str("cd \"${HOME:-/}\" 2>/dev/null || true\nexec ");
        script.push_str(&runner_core::wsl_paths::posix_shell_quote(query.executable));
        for arg in query.args {
            script.push(' ');
            script.push_str(&runner_core::wsl_paths::posix_shell_quote(arg));
        }
        cmd.env("WSL_UTF8", "1")
            .args(["-d", distro.as_str(), "-u", user.as_str()]);
        if let Some(home) = linux_home {
            cmd.args(["--cd", home]);
        } else {
            cmd.args(["--cd", "~"]);
        }
        cmd.args(["--exec", "/bin/sh", "-c", &script])
            .stdin(if query.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(output.try_clone()?)
            .stderr(if merge_stderr {
                Stdio::from(output.try_clone()?)
            } else {
                Stdio::null()
            });
        cmd
    } else {
        let path = direct_chat_path(query.env);
        #[cfg(any(test, feature = "test-support"))]
        if query
            .env
            .vars
            .get(super::TEST_ISOLATE_PATH_ENV)
            .is_some_and(|value| value == "1")
            && std::path::Path::new(query.executable)
                .parent()
                .is_none_or(|parent| parent.as_os_str().is_empty())
            && super::find_executable(query.executable, &path).is_none()
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "isolated test PATH does not contain executable",
            ));
        }
        let mut command = Command::new(query.executable);
        if query
            .env
            .vars
            .get(crate::runtimes::claude_code::accounts::sharing::MAIN_NATIVE)
            .is_some_and(|value| value == "true")
        {
            command.env_remove("CLAUDE_CONFIG_DIR");
        }
        command
            .args(query.args)
            .envs(&query.env.vars)
            .env("PATH", path)
            .stdin(if query.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(output.try_clone()?)
            .stderr(if merge_stderr {
                Stdio::from(output.try_clone()?)
            } else {
                Stdio::null()
            });
        if let Some(home) = runner_core::app_paths::home_dir() {
            command.current_dir(home);
        }
        // agy's updater can open a descendant console despite CREATE_NO_WINDOW.
        #[cfg(windows)]
        command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
        command
    };
    #[cfg(test)]
    if crate::golden::record_command(&command, query.stdin, query.timeout) {
        return Err(std::io::Error::other("golden query recorded"));
    }
    prepare_headless_fork(&mut command);
    let mut child = command.spawn()?;
    let tree = match ProcessTree::adopt(child.id()) {
        Ok(tree) => tree,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    if let Some(bytes) = query.stdin {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(bytes);
        }
    }
    let started = Instant::now();
    let result = loop {
        if output
            .metadata()
            .is_ok_and(|metadata| metadata.len() > MAX_OUTPUT_BYTES)
        {
            break Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "model query output exceeded limit",
            ));
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break Ok(()),
            Ok(Some(_)) => break Err(std::io::Error::other("model query failed")),
            Err(error) => break Err(error),
            Ok(None) if started.elapsed() >= query.timeout => {
                break Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "model query timed out",
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
        }
    };
    let _ = tree.terminate();
    let _ = child.wait();
    result?;
    output.rewind()?;
    read_bounded(output, MAX_OUTPUT_BYTES)
}

fn read_bounded(input: impl Read, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        bytes.clear();
    }
    Ok(bytes)
}

pub(crate) fn option(
    value: String,
    label: String,
    description: Option<String>,
) -> RuntimeCatalogOption {
    RuntimeCatalogOption {
        value,
        label,
        description,
        supported_efforts: None,
    }
}

pub(crate) fn trimmed(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests;
