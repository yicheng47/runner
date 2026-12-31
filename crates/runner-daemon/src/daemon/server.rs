use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use runner_core::app_paths::IpcEndpoint;
use runner_core::daemon_process::{
    self, NativePaths, RESUME_SHUTDOWN_TIMEOUT, RUNTIME_SHUTDOWN_TIMEOUT, SHUTDOWN_TIMEOUT,
};
use runner_core::protocol::terminal::{
    InputEvent, TerminalAttachment, TerminalFrame, TerminalSubscription,
};
use runner_core::protocol::wire::{self, Binary, Frame};
use runner_core::protocol::{ClientError, Request, Response};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::companion::offload_cleanup;
use crate::ipc::{IpcListener, IpcStream};
use crate::AppCore;

pub struct Config {
    pub paths: NativePaths,
    pub endpoint: IpcEndpoint,
    pub mcp_endpoint: IpcEndpoint,
    pub isolated: bool,
}
#[derive(serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct UsageSettings {
    sidebar: bool,
    codex: bool,
    claude_code: bool,
    antigravity: bool,
}
impl Default for UsageSettings {
    fn default() -> Self {
        Self {
            sidebar: true,
            codex: true,
            claude_code: true,
            antigravity: true,
        }
    }
}
impl UsageSettings {
    fn sidebar_runtimes(&self) -> Vec<crate::model::Runtime> {
        if !self.sidebar {
            return Vec::new();
        }
        [
            (crate::model::Runtime::Codex, self.codex),
            (crate::model::Runtime::ClaudeCode, self.claude_code),
            (crate::model::Runtime::Antigravity, self.antigravity),
        ]
        .into_iter()
        .filter_map(|(runtime, enabled)| enabled.then_some(runtime))
        .collect()
    }
}
#[derive(serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    resume_on_launch: bool,
    disabled_agents: Vec<String>,
    enabled_agents: Vec<String>,
    usage: UsageSettings,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            resume_on_launch: true,
            disabled_agents: Vec::new(),
            enabled_agents: Vec::new(),
            usage: UsageSettings::default(),
        }
    }
}
impl Settings {
    fn load(app_data_dir: &std::path::Path) -> Self {
        std::fs::read(app_data_dir.join("ui-settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn runtimes(&self) -> Vec<crate::model::Runtime> {
        crate::model::Runtime::ALL
            .into_iter()
            .filter(|runtime| {
                !runtime.is_shell()
                    && !self
                        .disabled_agents
                        .iter()
                        .any(|key| key.trim() == runtime.key())
                    && (runner_core::protocol::runtime_metadata::runtime_default_enabled(*runtime)
                        || self
                            .enabled_agents
                            .iter()
                            .any(|key| key.trim() == runtime.key()))
            })
            .collect()
    }
}

/// # Safety
/// Call during single-threaded startup, before other threads can access the environment.
pub unsafe fn run(config: Config) -> Result<()> {
    std::fs::create_dir_all(&config.paths.app_data_dir)?;
    let lock = daemon_process::lock_file(&config.paths.app_data_dir)?;
    match lock.try_lock_exclusive() {
        Ok(()) => (),
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            return Ok(())
        }
        Err(error) => return Err(error.into()),
    }
    unsafe { daemon_process::clean_environment(&config.paths.app_data_dir) };
    let _ = runner_core::logging::install(&config.paths.log_dir, "runnerd.log");
    runner_core::logging::startup_banner(
        &runner_core::version::display_version(),
        &config.paths.app_data_dir,
    );
    #[cfg(unix)]
    raise_descriptor_limit();
    #[cfg(windows)]
    {
        if let Err(error) = super::windows_shutdown::configure_console_ctrl_handling() {
            log::warn!("runnerd console Ctrl+C setup unavailable; continuing: {error}");
        }
        if let Err(error) = super::windows_shutdown::set_shutdown_priority() {
            log::warn!("runnerd shutdown priority unavailable; continuing: {error}");
        }
    }
    let hash = daemon_process::executable_hash(&std::env::current_exe()?)?;
    let settings = Settings::load(&config.paths.app_data_dir);
    let core = super::boot::boot(&config.paths, settings.runtimes(), false)?;
    core.usage.set_sidebar(settings.usage.sidebar_runtimes());
    if config.isolated {
        core.runtime_discovery.write().unwrap().checking = false;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .thread_name("runner-ipc")
        .enable_all()
        .build()?;
    let result = runtime.block_on(serve(config, core, hash, settings));
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
    drop(lock);
    result
}

struct Identity {
    #[cfg(unix)]
    endpoint: IpcEndpoint,
    #[cfg(unix)]
    file: (u64, u64),
    #[cfg(windows)]
    pipe: std::os::windows::io::OwnedHandle,
}
impl Identity {
    #[cfg(unix)]
    fn new(endpoint: IpcEndpoint) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::symlink_metadata(&endpoint.0)?;
        Ok(Self {
            endpoint,
            file: (metadata.dev(), metadata.ino()),
        })
    }
    #[cfg(windows)]
    fn new(pipe: std::os::windows::io::OwnedHandle) -> Self {
        Self { pipe }
    }
    fn owned(&self) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            std::fs::symlink_metadata(&self.endpoint.0)
                .is_ok_and(|metadata| (metadata.dev(), metadata.ino()) == self.file)
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            unsafe {
                windows_sys::Win32::System::Pipes::GetNamedPipeInfo(
                    self.pipe.as_raw_handle(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) != 0
            }
        }
    }
    fn remove(&self) {
        #[cfg(unix)]
        if self.owned() {
            let _ = std::fs::remove_file(&self.endpoint.0);
        }
    }
}

async fn serve(config: Config, core: AppCore, hash: String, settings: Settings) -> Result<()> {
    let listener = IpcListener::bind(&config.endpoint)?;
    #[cfg(windows)]
    let shutdown_window =
        super::windows_shutdown::ShutdownWindow::new(core.sessions.session_end.clone());
    serve_with_listener(
        config,
        core,
        hash,
        settings,
        listener,
        #[cfg(windows)]
        shutdown_window,
    )
    .await
}

async fn serve_with_listener(
    config: Config,
    core: AppCore,
    hash: String,
    settings: Settings,
    listener: IpcListener,
    #[cfg(windows)] shutdown_window: std::io::Result<super::windows_shutdown::ShutdownWindow>,
) -> Result<()> {
    serve_with_listener_and_resume(
        config,
        core,
        hash,
        settings,
        listener,
        Arc::new(super::resume::ResumeConsumer::default()),
        super::resume::LaunchResumeConfig::default(),
        SHUTDOWN_TIMEOUT,
        #[cfg(windows)]
        shutdown_window,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_with_listener_and_resume(
    config: Config,
    mut core: AppCore,
    hash: String,
    settings: Settings,
    mut listener: IpcListener,
    resume_consumer: Arc<super::resume::ResumeConsumer>,
    resume_config: super::resume::LaunchResumeConfig,
    shutdown_timeout: Duration,
    #[cfg(windows)] shutdown_window: std::io::Result<super::windows_shutdown::ShutdownWindow>,
) -> Result<()> {
    #[cfg(windows)]
    let mut shutdown_window = match shutdown_window {
        Ok(window) => Some(window),
        Err(error) => {
            log::warn!(
                "runnerd shutdown window unavailable; continuing with console handlers: {error}"
            );
            None
        }
    };
    core.remote = crate::remote::spawn_with_fresh_profile(
        core.app_data_dir.clone(),
        core.events.clone(),
        config.isolated,
        core.fresh_remote_profile_before_db,
    );
    let companion_core = Arc::new(core.clone());
    core.remote
        .set_companion_core(Arc::new(crate::companion::core::DaemonCore::new(
            Arc::downgrade(&companion_core),
        )));
    core.remote
        .set_route_usage_recorder(crate::telemetry::route_usage_recorder(core.db.clone()));
    core.sessions.set_hook_endpoint(config.endpoint.clone());
    #[cfg(unix)]
    let daemon_file = Identity::new(config.endpoint.clone())?;
    #[cfg(windows)]
    let daemon_file = Identity::new(listener.duplicate_handle()?);
    // A 0.12 app replaces this endpoint; the ownership check prevents two database owners.
    let mut sentinel = IpcListener::bind(&config.mcp_endpoint)?;
    #[cfg(unix)]
    let mcp_file = Identity::new(config.mcp_endpoint.clone())?;
    #[cfg(windows)]
    let mcp_file = Identity::new(sentinel.duplicate_handle()?);
    core.usage.manage_client_lifetime(config.isolated);
    if !config.isolated {
        core.usage.start_scheduler(core.clone());
        core.telemetry.start_scheduler(core.clone());
    }
    crate::ops::mission::report::Reports::start(core.clone());
    let (resume_tx, resume_rx) = tokio::sync::watch::channel(None);
    let consumer = resume_consumer.clone();
    let resume_core = core.clone();
    let resume = tokio::task::spawn_blocking(move || {
        let result = super::resume::consume_resume_on_launch_with_config(
            &resume_core,
            settings.resume_on_launch,
            |id| {
                let conn = resume_core.db.get().ok()?;
                let row = crate::repo::session::get_row(&conn, id).ok()??;
                Some((
                    row.last_cols.unwrap_or(80) as u16,
                    row.last_rows.unwrap_or(24) as u16,
                ))
            },
            &consumer,
            resume_config,
        );
        if !consumer.is_stopped() {
            let _ = resume_tx.send(Some(result.as_ref().ok().cloned().unwrap_or_default()));
        }
        result
    });
    let cancel = CancellationToken::new();
    core.uploads.start_sweepers(cancel.clone());
    let welcome = wire::Welcome {
        exe_sha256: hash,
        pid: std::process::id(),
        started_at: chrono::Utc::now().to_rfc3339(),
        app_clients: 0,
    };
    let mut connections = tokio::task::JoinSet::new();
    let window_owners = Arc::new(Mutex::new(HashMap::new()));
    let apps = Arc::new(AppGate::default());
    let mut next_connection = 0;
    let mut ownership = tokio::time::interval(Duration::from_secs(2));
    let signal = os_shutdown(
        #[cfg(windows)]
        shutdown_window.as_mut().map(|window| &mut window.signal),
    );
    tokio::pin!(signal);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = &mut signal => { cancel.cancel(); break; }
            _ = ownership.tick() => {
                if !daemon_file.owned() || !mcp_file.owned() { log::error!("runnerd endpoint replaced; stopping"); cancel.cancel(); break; }
            }
            Some(result) = connections.join_next(), if !connections.is_empty() => { if let Err(error) = result { log::warn!("runnerd connection task: {error}"); } }
            accepted = sentinel.accept() => discard_sentinel_connection(accepted).await,
            accepted = listener.accept() => {
                if let Some(stream) = accept_client_connection(accepted).await {
                    let core = core.clone(); let welcome = welcome.clone(); let apps = apps.clone(); let cancel = cancel.clone();
                    let isolated = config.isolated;
                    let resume_report = resume_rx.clone();
                    next_connection += 1;
                    let windows = Arc::new(ConnectionWindows { core: core.clone(), owners: window_owners.clone(), id: next_connection, closed: CancellationToken::new() });
                    connections.spawn(async move {
                        let _ = connection(
                            stream,
                            core,
                            welcome,
                            apps,
                            cancel,
                            isolated,
                            windows,
                            resume_report,
                        )
                        .await;
                    });
                }
            }
        }
    }
    drop(listener);
    drop(sentinel);
    core.usage.set_polling_enabled(false);
    core.telemetry.stop();
    cancel.cancel();
    core.uploads.cancel_all_staging();
    core.remote.shutdown().await;
    let shutdown_core = core.clone();
    let teardown = tokio::task::spawn_blocking(move || -> Result<()> {
        resume_consumer.stop();
        shutdown_core.sessions.begin_shutdown();
        shutdown_core.claude_accounts.stop_logins();
        let mut ids = stamp_shutdown_sessions(&shutdown_core)?;
        for id in shutdown_core.sessions.live_session_ids() {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        shutdown_core.sessions.cancel_all_pending_spawns();
        let kill_result = shutdown_core.sessions.kill_many(&ids);
        let late_result = shutdown_core.sessions.stop_retained_late_handles();
        kill_result?;
        late_result?;
        shutdown_core.sessions.drain_terminal_workers();
        Ok(())
    });
    match tokio::time::timeout(shutdown_timeout, teardown).await {
        Ok(result) => {
            if let Err(error) = result
                .context("join runnerd teardown")
                .and_then(|result| result)
            {
                log::error!("runnerd teardown: {error:#}");
            }
        }
        Err(_) => log::error!(
            "runnerd teardown exceeded {}s; process exit closes remaining PTYs and job handles",
            shutdown_timeout.as_secs()
        ),
    }
    let _ = tokio::time::timeout(RESUME_SHUTDOWN_TIMEOUT, resume).await;
    connections.abort_all();
    while connections.join_next().await.is_some() {}
    mcp_file.remove();
    daemon_file.remove();
    Ok(())
}

pub(super) fn stamp_shutdown_sessions(core: &AppCore) -> Result<Vec<String>> {
    #[cfg(windows)]
    let exited = {
        core.sessions.session_end.confirm();
        core.sessions.session_end.take_exited_sessions()
    };
    let result: Result<Vec<String>> = (|| {
        let mut conn = core.db.get()?;
        #[cfg(unix)]
        {
            Ok(crate::repo::session::mark_running_for_resume_on_launch(
                &mut conn,
            )?)
        }
        #[cfg(windows)]
        {
            Ok(
                crate::repo::session::mark_running_and_exited_for_resume_on_launch(
                    &mut conn, &exited,
                )?,
            )
        }
    })();
    if let Ok(ids) = &result {
        log::info!("runnerd resume stamp committed for {} sessions", ids.len());
    }
    #[cfg(windows)]
    core.sessions.session_end.finish(result.is_ok());
    result
}

async fn accept_client_connection(accepted: std::io::Result<IpcStream>) -> Option<IpcStream> {
    match accepted {
        Ok(stream) => Some(stream),
        Err(error) => {
            log::error!("runnerd accept: {error}");
            tokio::time::sleep(Duration::from_millis(100)).await;
            None
        }
    }
}

#[cfg(unix)]
fn raise_descriptor_limit() {
    let mut limits: libc::rlimit = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) } != 0 {
        log::warn!("runnerd RLIMIT_NOFILE: {}", std::io::Error::last_os_error());
        return;
    }
    let previous = limits.rlim_cur;
    #[cfg(target_os = "macos")]
    let target = {
        // Darwin rejects an infinite soft limit; sys/syslimits.h defines OPEN_MAX as 10240.
        const OPEN_MAX: libc::rlim_t = 10240;
        limits.rlim_max.min(OPEN_MAX)
    };
    #[cfg(not(target_os = "macos"))]
    let target = limits.rlim_max;
    if target > previous {
        limits.rlim_cur = target;
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limits) } != 0 {
            log::warn!(
                "runnerd RLIMIT_NOFILE: soft={previous} hard={} raise to {target} failed: {}",
                limits.rlim_max,
                std::io::Error::last_os_error()
            );
            return;
        }
    }
    log::info!(
        "runnerd RLIMIT_NOFILE: soft={previous} -> {} hard={}",
        limits.rlim_cur,
        limits.rlim_max
    );
}

async fn discard_sentinel_connection(accepted: std::io::Result<IpcStream>) {
    match accepted {
        Ok(stream) => {
            // The ownership handle keeps the Windows pipe alive after this stream drops.
            #[cfg(windows)]
            if let Err(error) = stream.disconnect() {
                log::error!("runnerd sentinel disconnect: {error}");
            }
            drop(stream);
        }
        Err(error) => {
            log::error!("runnerd sentinel accept: {error}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

struct Connected {
    core: AppCore,
    is_app: bool,
}
/// Connected app clients. Admission and a replacing app's takeover share one
/// lock, so a takeover never disconnects an app it did not count.
#[derive(Default)]
struct AppGate(Mutex<AppCount>);
#[derive(Default)]
struct AppCount {
    connected: u32,
    closing: bool,
}
impl AppGate {
    fn connected(&self) -> u32 {
        self.0.lock().unwrap().connected
    }
    fn admit(self: &Arc<Self>) -> Option<AppClient> {
        let mut count = self.0.lock().unwrap();
        if count.closing {
            return None;
        }
        count.connected += 1;
        Some(AppClient(self.clone()))
    }
    fn take_over(&self) -> Result<(), u32> {
        let mut count = self.0.lock().unwrap();
        if count.connected > 0 {
            return Err(count.connected);
        }
        count.closing = true;
        Ok(())
    }
}
struct AppClient(Arc<AppGate>);
impl Drop for AppClient {
    fn drop(&mut self) {
        self.0 .0.lock().unwrap().connected -= 1;
    }
}
impl Drop for Connected {
    fn drop(&mut self) {
        self.core.usage.client_disconnected();
        if self.is_app {
            self.core.telemetry.app_client_disconnected();
        }
    }
}
const MAX_CONNECTION_IN_FLIGHT_REQUESTS: usize = 8;
const MAX_CONNECTION_QUEUED_REQUESTS: usize = 64;
const DEFAULT_CONTROL_CAPACITY: usize = 128;
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
struct CleanClientDisconnect(std::io::Error);

impl std::fmt::Display for CleanClientDisconnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "client disconnected: {}", self.0)
    }
}

impl std::error::Error for CleanClientDisconnect {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

#[derive(Debug)]
struct WriteFrameIoError(std::io::Error);

impl std::fmt::Display for WriteFrameIoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "write_frame failed: {}", self.0)
    }
}

impl std::error::Error for WriteFrameIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

fn classify_write_outcome(result: Result<()>, is_app_client: bool, reader_eof: bool) -> Result<()> {
    let Err(error) = result else {
        return Ok(());
    };
    if !is_app_client || reader_eof {
        let is_peer_close = error
            .downcast_ref::<WriteFrameIoError>()
            .is_some_and(|write_err| {
                matches!(
                    write_err.0.kind(),
                    std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::UnexpectedEof
                )
            });
        if is_peer_close {
            let write_err = error
                .downcast::<WriteFrameIoError>()
                .expect("checked WriteFrameIoError");
            return Err(CleanClientDisconnect(write_err.0).into());
        }
    }
    Err(error)
}

#[cfg(test)]
type ConnectionLogObserver = Arc<dyn Fn(log::Level, String) + Send + Sync>;

fn log_connection_outcome(
    conn_id: u64,
    result: &Result<()>,
    #[cfg(test)] observer: Option<&ConnectionLogObserver>,
) {
    let Err(error) = result else {
        return;
    };
    if error.is::<CleanClientDisconnect>() {
        let message = format!("runnerd client connection={conn_id}: {error}");
        log::debug!("{message}");
        #[cfg(test)]
        if let Some(observer) = observer {
            observer(log::Level::Debug, message);
        }
    } else {
        let message =
            format!("runnerd client connection={conn_id} disconnected with error: {error}");
        log::warn!("{message}");
        #[cfg(test)]
        if let Some(observer) = observer {
            observer(log::Level::Warn, message);
        }
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DispatchStage {
    WaitingForInput,
    Queued,
    Submitted,
    Entered,
    Finished,
}

#[cfg(test)]
type DispatchObserver = Arc<dyn Fn(u64, DispatchStage) + Send + Sync>;

#[cfg(test)]
struct WriteGate {
    target_kind: u8,
    entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release: tokio::sync::watch::Receiver<bool>,
}

#[cfg(test)]
impl WriteGate {
    async fn maybe_pause(
        &self,
        kind: u8,
        cancel: &CancellationToken,
        shutdown: &CancellationToken,
    ) -> bool {
        if kind != self.target_kind {
            return true;
        }
        let tx = self.entered.lock().unwrap().take();
        if let Some(tx) = tx {
            let _ = tx.send(());
            let mut release = self.release.clone();
            tokio::select! {
                _ = cancel.cancelled() => return false,
                _ = shutdown.cancelled() => return false,
                _ = release.wait_for(|released| *released) => {}
            }
        }
        true
    }
}

#[cfg(test)]
struct ReadGate {
    entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release: tokio::sync::watch::Receiver<bool>,
}

#[cfg(test)]
impl ReadGate {
    async fn wait(&self, shutdown: &CancellationToken) -> bool {
        if let Some(tx) = self.entered.lock().unwrap().take() {
            let _ = tx.send(());
        }
        let mut release = self.release.clone();
        tokio::select! {
            _ = shutdown.cancelled() => false,
            _ = release.wait_for(|released| *released) => true,
        }
    }
}

#[cfg(test)]
struct InputHandoffGate {
    entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    exited: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    released: Mutex<bool>,
    cond: std::sync::Condvar,
}

#[cfg(test)]
impl InputHandoffGate {
    fn new() -> (
        Arc<Self>,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Receiver<()>,
    ) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (exited_tx, exited_rx) = std::sync::mpsc::channel();
        (
            Arc::new(Self {
                entered: Mutex::new(Some(entered_tx)),
                exited: Mutex::new(Some(exited_tx)),
                released: Mutex::new(false),
                cond: std::sync::Condvar::new(),
            }),
            entered_rx,
            exited_rx,
        )
    }

    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.cond.notify_all();
    }

    fn mark_exited(&self) {
        if let Some(tx) = self.exited.lock().unwrap().take() {
            let _ = tx.send(());
        }
    }

    fn wait_blocking(&self, cancel: &CancellationToken) {
        if let Some(tx) = self.entered.lock().unwrap().take() {
            let _ = tx.send(());
        }
        let mut released = self.released.lock().unwrap();
        while !*released && !cancel.is_cancelled() {
            let (next, _) = self
                .cond
                .wait_timeout(released, Duration::from_millis(20))
                .unwrap();
            released = next;
        }
    }
}

#[derive(Clone)]
struct ConnectionRequestLimits {
    max_in_flight: usize,
    max_queued: usize,
    request_timeout: Duration,
    write_timeout: Duration,
    #[cfg(test)]
    control_capacity: usize,
    #[cfg(test)]
    deadline_overrides: Option<Arc<Mutex<HashMap<u64, tokio::time::Instant>>>>,
    #[cfg(test)]
    dispatch_observer: Option<DispatchObserver>,
    #[cfg(test)]
    log_observer: Option<ConnectionLogObserver>,
    #[cfg(test)]
    read_gate: Option<Arc<ReadGate>>,
    #[cfg(test)]
    write_gate: Option<Arc<WriteGate>>,
    #[cfg(test)]
    input_handoff_gate: Option<Arc<InputHandoffGate>>,
    #[cfg(test)]
    forwarder_done: Option<mpsc::UnboundedSender<u64>>,
}
impl Default for ConnectionRequestLimits {
    fn default() -> Self {
        Self {
            max_in_flight: MAX_CONNECTION_IN_FLIGHT_REQUESTS,
            max_queued: MAX_CONNECTION_QUEUED_REQUESTS,
            request_timeout: runner_core::protocol::socket::REQUEST_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            #[cfg(test)]
            control_capacity: DEFAULT_CONTROL_CAPACITY,
            #[cfg(test)]
            deadline_overrides: None,
            #[cfg(test)]
            dispatch_observer: None,
            #[cfg(test)]
            log_observer: None,
            #[cfg(test)]
            read_gate: None,
            #[cfg(test)]
            write_gate: None,
            #[cfg(test)]
            input_handoff_gate: None,
            #[cfg(test)]
            forwarder_done: None,
        }
    }
}

enum InputWork {
    Frame(Frame, Option<crate::session::manager::PendingDesktopInput>),
    Barrier(tokio::sync::oneshot::Sender<()>),
}

struct QueuedCall {
    input_barrier: Option<tokio::sync::oneshot::Receiver<()>>,
    call: wire::Call,
    arrived: tokio::time::Instant,
    timeout: Option<Duration>,
    deadline: Option<tokio::time::Instant>,
}

fn timeout_frame_and_log(
    connection_id: u64,
    id: u64,
    method: &'static str,
    path: Option<&str>,
    timeout: Duration,
) -> std::io::Result<Frame> {
    let ms = timeout.as_millis();
    log::warn!("connection={connection_id} request {id} ({method}) timed out after {ms} ms");
    let message = runner_core::protocol::socket::request_timeout_message(method, path, timeout);
    Frame::json(wire::REQUEST_ERROR, &wire::RequestError { id, message })
}

async fn send_control(
    control_tx: &mpsc::Sender<Frame>,
    cancel: &CancellationToken,
    frame: Frame,
) -> bool {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => false,
        sent = control_tx.send(frame) => sent.is_ok(),
    }
}

async fn expire_queued_requests(
    request_queue: &mut VecDeque<QueuedCall>,
    control_tx: &mpsc::Sender<Frame>,
    cancel: &CancellationToken,
    connection_id: u64,
) -> Result<bool> {
    let now = tokio::time::Instant::now();
    let mut index = 0;
    while index < request_queue.len() {
        if request_queue[index].deadline.is_some_and(|d| now >= d) {
            let expired = request_queue.remove(index).unwrap();
            let method = expired.call.request.method_name();
            let path = runner_core::protocol::socket::request_path(&expired.call.request);
            let frame = timeout_frame_and_log(
                connection_id,
                expired.call.id,
                method,
                path.as_deref(),
                expired.timeout.unwrap_or_default(),
            )?;
            if !send_control(control_tx, cancel, frame).await {
                return Ok(false);
            }
        } else {
            index += 1;
        }
    }
    Ok(true)
}

struct DetachedAttachments {
    sessions: Arc<crate::session::SessionManager>,
    cancels: Vec<Arc<dyn Fn() + Send + Sync>>,
    detached: Vec<(String, u64)>,
    resyncing: Vec<Box<dyn TerminalSubscription>>,
}
impl DetachedAttachments {
    fn is_empty(&self) -> bool {
        self.cancels.is_empty() && self.detached.is_empty() && self.resyncing.is_empty()
    }
    fn run(self) {
        for cancel in self.cancels {
            cancel();
        }
        for (session, subscriber) in self.detached {
            if subscriber != 0 {
                self.sessions.detach_terminal(&session, subscriber);
            }
        }
        drop(self.resyncing);
    }
}

struct Attachments {
    core: AppCore,
    ids: Mutex<HashMap<u64, (String, u64)>>,
    remote: Mutex<HashMap<u64, Arc<dyn Fn() + Send + Sync>>>,
    resyncing: Mutex<HashMap<u64, Box<dyn TerminalSubscription>>>,
}
impl Attachments {
    fn replace_pending(&self, id: u64, session: String) -> DetachedAttachments {
        let detached_item = {
            let mut ids = self.ids.lock().unwrap();
            ids.insert(id, (session, 0))
        };
        let cancel_item = {
            let mut remote = self.remote.lock().unwrap();
            remote.remove(&id)
        };
        let resync_item = {
            let mut resyncing = self.resyncing.lock().unwrap();
            resyncing.remove(&id)
        };
        DetachedAttachments {
            sessions: self.core.sessions.clone(),
            cancels: cancel_item.into_iter().collect(),
            detached: detached_item.into_iter().collect(),
            resyncing: resync_item.into_iter().collect(),
        }
    }
    fn retain_resync(&self, id: u64, frames: Box<dyn TerminalSubscription>) {
        let mut displaced = Some(frames);
        {
            let ids = self.ids.lock().unwrap();
            if ids.contains_key(&id) {
                if let Some(frames) = displaced.take() {
                    let mut resyncing = self.resyncing.lock().unwrap();
                    displaced = resyncing.insert(id, frames);
                }
            }
        }
        drop(displaced);
    }
    fn take_one(&self, id: u64) -> DetachedAttachments {
        let detached_item = {
            let mut ids = self.ids.lock().unwrap();
            ids.remove(&id)
        };
        let cancel_item = {
            let mut remote = self.remote.lock().unwrap();
            remote.remove(&id)
        };
        let resync_item = {
            let mut resyncing = self.resyncing.lock().unwrap();
            resyncing.remove(&id)
        };
        DetachedAttachments {
            sessions: self.core.sessions.clone(),
            cancels: cancel_item.into_iter().collect(),
            detached: detached_item.into_iter().collect(),
            resyncing: resync_item.into_iter().collect(),
        }
    }
    fn remove(&self, id: u64) {
        self.take_one(id).run();
    }
    fn remove_nonblocking(&self, id: u64) {
        let cleanup = self.take_one(id);
        if !cleanup.is_empty() {
            offload_cleanup(move || cleanup.run());
        }
    }
    fn take_cleanup(&self) -> DetachedAttachments {
        let mut detached = Vec::new();
        let mut cancels = Vec::new();
        let mut resyncing = Vec::new();
        {
            let mut ids = self.ids.lock().unwrap();
            detached.extend(ids.drain().map(|(_, pair)| pair));
        }
        {
            let mut remote = self.remote.lock().unwrap();
            cancels.extend(remote.drain().map(|(_, cancel)| cancel));
        }
        {
            let mut frames = self.resyncing.lock().unwrap();
            resyncing.extend(frames.drain().map(|(_, sub)| sub));
        }
        DetachedAttachments {
            sessions: self.core.sessions.clone(),
            cancels,
            detached,
            resyncing,
        }
    }
}
impl Drop for Attachments {
    fn drop(&mut self) {
        let detached: Vec<_> = self
            .ids
            .get_mut()
            .unwrap()
            .drain()
            .map(|(_, pair)| pair)
            .collect();
        let cancels: Vec<_> = self
            .remote
            .get_mut()
            .unwrap()
            .drain()
            .map(|(_, cancel)| cancel)
            .collect();
        let resyncing: Vec<_> = self
            .resyncing
            .get_mut()
            .unwrap()
            .drain()
            .map(|(_, frames)| frames)
            .collect();
        let cleanup = DetachedAttachments {
            sessions: self.core.sessions.clone(),
            cancels,
            detached,
            resyncing,
        };
        if !cleanup.is_empty() {
            offload_cleanup(move || cleanup.run());
        }
    }
}

struct ConnectionCleanup {
    cancel: CancellationToken,
    attachments: Arc<Attachments>,
    reader: tokio::task::AbortHandle,
    writer: tokio::task::AbortHandle,
    windows: Arc<ConnectionWindows>,
}
impl Drop for ConnectionCleanup {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.reader.abort();
        self.writer.abort();
        self.windows.closed.cancel();
        let attachments = self.attachments.clone();
        let windows = self.windows.clone();
        offload_cleanup(move || {
            let cleanup = attachments.take_cleanup();
            windows.remove();
            cleanup.run();
        });
    }
}

struct ConnectionWindows {
    core: AppCore,
    owners: Arc<Mutex<HashMap<String, u64>>>,
    id: u64,
    closed: CancellationToken,
}

impl ConnectionWindows {
    #[cfg(test)]
    fn dispatch(&self, request: Request) -> Option<Response> {
        self.dispatch_with_context(
            request,
            CancellationToken::new(),
            tokio::time::Instant::now(),
        )
    }

    fn dispatch_with_context(
        &self,
        request: Request,
        request_cancel: CancellationToken,
        arrived: tokio::time::Instant,
    ) -> Option<Response> {
        #[cfg(test)]
        let scope_buf = format!("core:{}", self.core.app_data_dir.display());
        #[cfg(test)]
        let scope = scope_buf.as_str();
        #[cfg(not(test))]
        let scope = "";
        let method = request.method_name();
        let timer = crate::slow_stage::StageClock::start(scope);
        let response = self.dispatch_inner(request, request_cancel, arrived);
        let elapsed = timer.elapsed();
        let id = self.id;
        let cancelled = response.is_none();
        crate::slow_stage::warn_if_slow(
            scope,
            elapsed,
            crate::slow_stage::SLOW_STAGE_THRESHOLD,
            || {
                format!(
                    "slow ConnectionWindows::dispatch: connection={id} method={method} elapsed_ms={} cancelled={cancelled}",
                    elapsed.as_millis()
                )
            },
        );
        response
    }

    fn dispatch_inner(
        &self,
        request: Request,
        request_cancel: CancellationToken,
        arrived: tokio::time::Instant,
    ) -> Option<Response> {
        if matches!(
            request,
            Request::terminal_observe_input { .. }
                | Request::terminal_take_back { .. }
                | Request::terminal_reclaim_if_free { .. }
        ) {
            let _owners = self.owners.lock().unwrap();
            if self.closed.is_cancelled() {
                return None;
            }
            return Some(match request {
                Request::terminal_observe_input { session_id, input } => {
                    Response::terminal_observe_input(
                        self.core
                            .sessions
                            .observe_terminal_input(&session_id, self.id, input)
                            .map_err(|error| ClientError::msg(error.to_string())),
                    )
                }
                Request::terminal_take_back { ref session_id, .. } => {
                    if let Err(error) = self.core.sessions.take_terminal_input_control(
                        session_id,
                        self.id,
                        &self.core.db,
                    ) {
                        return Some(Response::terminal_take_back(Err(ClientError::msg(
                            error.to_string(),
                        ))));
                    }
                    super::dispatch(&self.core, request)
                }
                Request::terminal_reclaim_if_free {
                    session_id,
                    cols,
                    rows,
                    cell_width,
                    cell_height,
                } => {
                    let result = self
                        .core
                        .sessions
                        .reclaim_terminal_if_free(
                            &session_id,
                            cols,
                            rows,
                            cell_width,
                            cell_height,
                            &self.core.db,
                        )
                        .and_then(|reclaimed| {
                            if reclaimed {
                                self.core.sessions.take_terminal_input_control(
                                    &session_id,
                                    self.id,
                                    &self.core.db,
                                )?;
                            }
                            Ok(reclaimed)
                        })
                        .map_err(|error| ClientError::msg(error.to_string()));
                    Response::terminal_reclaim_if_free(result)
                }
                _ => unreachable!(),
            });
        }
        if let Request::files_watch { root } = request {
            // Before the owners lock, since typing in any window waits on it.
            let prepared = self.core.files.prepare_watch(&root);
            // Under it, so a watch in flight cannot outlive `remove`.
            let subscribed = {
                let _owners = self.owners.lock().unwrap();
                if self.closed.is_cancelled() {
                    return None;
                }
                prepared.and_then(|prepared| self.core.files.subscribe(self.id, root, prepared))
            };
            let result = match subscribed {
                Ok(readiness) => {
                    // Wait outside `owners` so OS watch installation never blocks typing.
                    readiness.wait_watches_installed();
                    Ok(())
                }
                Err(error) => Err(ClientError::msg(error.to_string())),
            };
            return Some(Response::files_watch(result));
        }
        if let Request::files_unwatch { root } = request {
            self.core.files.unwatch(self.id, &root);
            return Some(Response::files_unwatch(Ok(())));
        }
        if let Request::remote_terminal_paste_files {
            computer,
            session,
            files,
        } = request
        {
            if self.closed.is_cancelled() {
                return None;
            }
            let result = super::block_on(self.core.remote.remote_terminal_paste_files(
                computer,
                session,
                files,
                request_cancel,
                Some(arrived),
            ))
            .map_err(ClientError::upload);
            return Some(Response::remote_terminal_paste_files(result));
        }
        if let Request::remote_mission_post_attachments {
            computer,
            mission,
            to,
            text,
            files,
            op_id,
        } = request
        {
            if self.closed.is_cancelled() {
                return None;
            }
            let result = super::block_on(self.core.remote.remote_mission_post_attachments(
                computer,
                mission,
                to,
                text,
                files,
                op_id,
                request_cancel,
                Some(arrived),
            ))
            .map_err(ClientError::upload);
            return Some(Response::remote_mission_post_attachments(result));
        }
        if let Request::remote_mission_attachment_fetch {
            computer,
            mission,
            event_id,
            index,
            variant,
            op_id,
        } = request
        {
            if self.closed.is_cancelled() {
                return None;
            }
            let result = super::block_on(self.core.remote.remote_mission_attachment_fetch(
                computer,
                mission,
                event_id,
                index,
                variant,
                op_id,
                request_cancel,
            ))
            .map_err(ClientError::msg);
            return Some(Response::remote_mission_attachment_fetch(result));
        }
        if let Request::remote_mission_attachment_save {
            computer,
            mission,
            event_id,
            index,
            dest_path,
            op_id,
        } = request
        {
            if self.closed.is_cancelled() {
                return None;
            }
            let result = super::block_on(self.core.remote.remote_mission_attachment_save(
                computer,
                mission,
                event_id,
                index,
                dest_path,
                op_id,
                request_cancel,
            ))
            .map_err(ClientError::msg);
            return Some(Response::remote_mission_attachment_save(result));
        }
        if let Request::remote_overview { computer } = request {
            return Some(Response::remote_overview(
                super::block_on(async {
                    tokio::select! {
                        biased;
                        _ = self.closed.cancelled() => Err("Remote overview client disconnected.".into()),
                        result = self.core.remote.overview(computer, Some(self.id)) => result.map(runner_core::remote::RemoteOverview),
                    }
                })
                .map_err(ClientError::msg),
            ));
        }
        if let Request::remote_follow { computer, follow } = request {
            return Some(Response::remote_follow(
                super::block_on(async {
                    tokio::select! {
                        biased;
                        _ = self.closed.cancelled() => { self.core.remote.owner_gone(self.id); Err("Remote overview client disconnected.".into()) }
                        result = self.core.remote.follow(computer, self.id, follow) => result,
                    }
                }).map_err(ClientError::msg),
            ));
        }
        if let Request::remote_tailscale_cancel { attempt_id } = request {
            self.core.remote.tailscale_cancel_owned(self.id, attempt_id);
            return Some(Response::remote_tailscale_cancel(Ok(())));
        }
        if let Request::remote_tailscale_preview { input, attempt_id } = request {
            let result = super::block_on(async {
                tokio::select! {
                    biased;
                    _ = self.closed.cancelled() => {
                        self.core.remote.tailscale_cancel_owned(self.id, attempt_id);
                        Err("Remote pairing client disconnected.".into())
                    }
                    result = self.core.remote.tailscale_preview_owned(self.id, input, attempt_id) => result,
                }
            })
            .map_err(ClientError::msg);
            return Some(Response::remote_tailscale_preview(result));
        }
        if let Request::remote_tailscale_confirm {
            review_handle,
            attempt_id,
        } = request
        {
            let result = super::block_on(async {
                tokio::select! {
                    biased;
                    _ = self.closed.cancelled() => {
                        self.core.remote.tailscale_cancel_owned(self.id, attempt_id);
                        Err("Remote pairing client disconnected.".into())
                    }
                    result = self.core.remote.tailscale_confirm_owned(self.id, review_handle, attempt_id) => result,
                }
            })
            .map_err(ClientError::msg);
            return Some(Response::remote_tailscale_confirm(result));
        }
        if let Request::remote_enroll_start {
            origin,
            confirm_account,
        } = request
        {
            let result = super::block_on(async {
                tokio::select! {
                    biased;
                    _ = self.closed.cancelled() => {
                        self.core.remote.owner_gone(self.id);
                        Err("Enrollment client disconnected.".into())
                    }
                    result = self.core.remote.start_owned(origin, confirm_account, Some(self.id)) => result,
                }
            })
            .map_err(ClientError::msg);
            return Some(Response::remote_enroll_start(result));
        }
        if let Request::node_mark_viewed {
            window_label,
            id,
            member_ids,
            viewed_session_id,
        } = request
        {
            let response = crate::ops::node::node_mark_viewed_with(
                &self.core,
                &id,
                viewed_session_id.as_deref(),
                || {
                    let mut owners = self.owners.lock().unwrap();
                    if self.closed.is_cancelled()
                        || owners
                            .get(&window_label)
                            .is_some_and(|owner| *owner != self.id)
                    {
                        return Err(crate::error::Error::msg(
                            "window connection closed or replaced",
                        ));
                    }
                    owners.insert(window_label.clone(), self.id);
                    self.core.windows.mark_focused(&window_label);
                    self.core.windows.set_subjects(
                        &window_label,
                        member_ids
                            .into_iter()
                            .map(crate::windows::Subject::DirectChat)
                            .collect(),
                    );
                    self.core
                        .windows
                        .set_viewed_session(&window_label, viewed_session_id.as_deref());
                    Ok(())
                },
            )
            .map_err(|error| ClientError::msg(error.to_string()));
            return Some(Response::node_mark_viewed(response));
        }
        let label = match &request {
            Request::window_register { label }
            | Request::window_take_control { label, .. }
            | Request::report_subjects { label, .. }
            | Request::remote_report_visibility { label, .. }
            | Request::mark_focused { label }
            | Request::mark_blurred { label }
            | Request::unregister { label }
            | Request::window_set_mission { label, .. } => label,
            _ => return Some(super::dispatch(&self.core, request)),
        };
        // Keep cleanup and window mutations atomic, including requests already in flight.
        let mut owners = self.owners.lock().unwrap();
        if self.closed.is_cancelled() {
            return None;
        }
        if !matches!(request, Request::window_register { .. })
            && owners.get(label).is_some_and(|owner| *owner != self.id)
        {
            let error = Err(ClientError::msg("window belongs to another connection"));
            return Some(match request {
                Request::window_take_control { .. } => Response::window_take_control(error),
                Request::report_subjects { .. } => Response::report_subjects(error),
                Request::remote_report_visibility { .. } => {
                    Response::remote_report_visibility(error)
                }
                Request::mark_focused { .. } => Response::mark_focused(error),
                Request::mark_blurred { .. } => Response::mark_blurred(error),
                Request::unregister { .. } => Response::unregister(error),
                Request::window_set_mission { .. } => Response::window_set_mission(error),
                _ => unreachable!(),
            });
        }
        if matches!(request, Request::unregister { .. }) {
            owners.remove(label);
        } else {
            let previous_owner = owners.insert(label.clone(), self.id);
            if matches!(request, Request::window_register { .. })
                && previous_owner.is_some_and(|owner| owner != self.id)
            {
                self.core.remote.clear_window_visibility(label);
            }
        }
        Some(match request {
            Request::report_subjects {
                label,
                subjects,
                viewed_session_id,
            } => {
                self.core.windows.set_subjects(&label, subjects);
                self.core
                    .windows
                    .set_viewed_session(&label, viewed_session_id.as_deref());
                let visible = self.core.windows.focused_direct_sessions(&label);
                drop(owners);
                Response::report_subjects(self.mark_viewed(&visible))
            }
            Request::mark_focused { label } => {
                self.core.windows.mark_focused(&label);
                let visible = self.core.windows.focused_direct_sessions(&label);
                drop(owners);
                Response::mark_focused(self.mark_viewed(&visible))
            }
            _ => super::dispatch(&self.core, request),
        })
    }

    fn mark_viewed(&self, visible: &[String]) -> std::result::Result<(), ClientError> {
        let result = crate::ops::node::mark_direct_sessions_viewed(&self.core, visible)
            .map_err(|error| ClientError::msg(error.to_string()));
        self.core.broadcast_focus_map();
        result
    }

    fn remove(&self) {
        self.core.remote.owner_gone(self.id);
        let mut owners = self.owners.lock().unwrap();
        self.core.files.client_gone(self.id);
        self.core.sessions.clear_connection_compositions(self.id);
        owners.retain(|label, owner| {
            if *owner != self.id {
                return true;
            }
            self.core.windows.unregister(label);
            self.core.remote.clear_window_visibility(label);
            false
        });
        self.core.broadcast_focus_map();
    }

    fn delivers_event(&self, event: &crate::events::AppEvent) -> bool {
        if event.name != runner_core::protocol::changes::CHANGES_VIEWED_EVENT {
            return true;
        }
        let Some(checkout_top) = event
            .payload
            .get("checkout_top")
            .and_then(|value| value.as_str())
        else {
            return false;
        };
        self.core
            .files
            .is_client_watching_checkout(self.id, std::path::Path::new(checkout_top))
    }
}

#[cfg(test)]
async fn read_frame(read: &mut (impl tokio::io::AsyncRead + Unpin)) -> std::io::Result<Frame> {
    read_frame_bounded(read, wire::MAX_FRAME).await
}
async fn read_frame_or_eof(
    read: &mut (impl tokio::io::AsyncRead + Unpin),
    maximum: usize,
) -> std::io::Result<Option<Frame>> {
    let mut header = [0u8; 4];
    let mut got = 0usize;
    while got < 4 {
        match read.read(&mut header[got..]).await {
            Ok(0) => {
                if got == 0 {
                    return Ok(None);
                }
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "truncated frame header",
                ));
            }
            Ok(n) => got += n,
            #[cfg(windows)]
            Err(error) if got == 0 && error.kind() == std::io::ErrorKind::BrokenPipe => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
    let len = u32::from_le_bytes(header) as usize;
    if !(1..=maximum).contains(&len) {
        return Err(wire::invalid("invalid frame length"));
    }
    let kind = read.read_u8().await?;
    let mut payload = vec![0; len - 1];
    read.read_exact(&mut payload).await?;
    Ok(Some(Frame { kind, payload }))
}
#[cfg(test)]
async fn read_frame_bounded(
    read: &mut (impl tokio::io::AsyncRead + Unpin),
    maximum: usize,
) -> std::io::Result<Frame> {
    read_frame_or_eof(read, maximum).await?.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "client closed connection",
        )
    })
}
#[cfg(test)]
async fn write_frame(write: &mut (impl tokio::io::AsyncWrite + Unpin), frame: Frame) -> Result<()> {
    write_frame_with_timeout(write, frame, DEFAULT_WRITE_TIMEOUT).await
}
async fn write_frame_with_timeout(
    write: &mut (impl tokio::io::AsyncWrite + Unpin),
    frame: Frame,
    timeout: Duration,
) -> Result<()> {
    let encoded = frame
        .encode()
        .map_err(|err| anyhow::anyhow!("write_frame encode failed: {err}"))?;
    match tokio::time::timeout(timeout, write.write_all(&encoded)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(WriteFrameIoError(err).into()),
        Err(_) => Err(anyhow::anyhow!(
            "write_frame timed out after {} ms",
            timeout.as_millis()
        )),
    }
}
fn response_frame(id: u64, response: Response) -> std::io::Result<Frame> {
    let frame = Frame::json(wire::RESPONSE, &wire::Reply { id, response })?;
    match frame.check_size() {
        Ok(_) => Ok(frame),
        Err(error) => Frame::json(
            wire::REQUEST_ERROR,
            &wire::RequestError {
                id,
                message: format!("response too large from runnerd: {error}"),
            },
        ),
    }
}
/// An event too large for a frame cannot reach the client, which hears that
/// it missed one, as when it lags, and keeps its connection.
fn event_frame(event: &wire::Event) -> std::io::Result<Frame> {
    let frame = Frame::json(wire::EVENT, event)?;
    match frame.check_size() {
        Ok(_) => Ok(frame),
        Err(error) => {
            let name = event.event.as_ref().map_or("", |event| event.name.as_str());
            log::warn!("dropping event {name}: {error}");
            Frame::json(
                wire::EVENT,
                &wire::Event {
                    event: None,
                    lagged: Some(1),
                },
            )
        }
    }
}
enum DispatchOutcome {
    Reply(Frame),
    TimedOut,
    Closed,
}

async fn acquire_dispatch_slot(
    workers: &Arc<Semaphore>,
    control_tx: &mpsc::Sender<Frame>,
) -> Option<(OwnedSemaphorePermit, mpsc::OwnedPermit<Frame>)> {
    let worker = workers.clone().acquire_owned().await.ok()?;
    let reply = control_tx.clone().reserve_owned().await.ok()?;
    Some((worker, reply))
}

fn spawn_connection_request(
    queued: QueuedCall,
    permit: OwnedSemaphorePermit,
    reply_slot: mpsc::OwnedPermit<Frame>,
    windows: Arc<ConnectionWindows>,
    cancel: CancellationToken,
    #[cfg(test)] observer: Option<DispatchObserver>,
) {
    let deadline = queued.deadline;
    spawn_connection_request_with_timer(
        queued,
        permit,
        reply_slot,
        windows,
        cancel,
        #[cfg(test)]
        observer,
        async move {
            match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        },
    );
}

fn spawn_connection_request_with_timer<F>(
    queued: QueuedCall,
    permit: OwnedSemaphorePermit,
    reply_slot: mpsc::OwnedPermit<Frame>,
    windows: Arc<ConnectionWindows>,
    cancel: CancellationToken,
    #[cfg(test)] observer: Option<DispatchObserver>,
    timer: F,
) where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let id = queued.call.id;
    let method = queued.call.request.method_name();
    let path = runner_core::protocol::socket::request_path(&queued.call.request);
    let arrived = queued.arrived;
    let timeout = queued.timeout;
    let deadline = queued.deadline;
    let request = queued.call.request;
    tokio::spawn(async move {
        let mut permit = Some(permit);
        if cancel.is_cancelled() {
            return;
        }
        let request_cancel = cancel.child_token();
        tokio::pin!(timer);
        // Wait before dispatch takes owners. A stopped input worker drops the
        // sender, leaving no preceding frames to wait for.
        let timed_out = if let Some(barrier) = queued.input_barrier {
            #[cfg(test)]
            if let Some(obs) = observer.as_ref() {
                obs(id, DispatchStage::WaitingForInput);
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                _ = &mut timer, if deadline.is_some() => true,
                _ = barrier => false,
            }
        } else {
            false
        };
        let frame = if timed_out || deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
            timeout_frame_and_log(
                windows.id,
                id,
                method,
                path.as_deref(),
                timeout.unwrap_or_default(),
            )
            .ok()
        } else {
            #[cfg(test)]
            let submitted_observer = observer.clone();
            let mut work = tokio::task::spawn_blocking({
                let windows = windows.clone();
                let cancel = cancel.clone();
                let request_cancel = request_cancel.clone();
                move || {
                    if cancel.is_cancelled() {
                        return DispatchOutcome::Closed;
                    }
                    if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                        return DispatchOutcome::TimedOut;
                    }
                    #[cfg(test)]
                    if let Some(obs) = observer.as_ref() {
                        obs(id, DispatchStage::Entered);
                    }
                    let outcome =
                        match windows.dispatch_with_context(request, request_cancel, arrived) {
                            Some(response) => match response_frame(id, response) {
                                Ok(frame) => DispatchOutcome::Reply(frame),
                                Err(_) => DispatchOutcome::Closed,
                            },
                            None => DispatchOutcome::Closed,
                        };
                    #[cfg(test)]
                    if let Some(obs) = observer.as_ref() {
                        obs(id, DispatchStage::Finished);
                    }
                    outcome
                }
            });
            #[cfg(test)]
            if let Some(obs) = submitted_observer.as_ref() {
                obs(id, DispatchStage::Submitted);
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    request_cancel.cancel();
                    return;
                }
                _ = &mut timer, if deadline.is_some() => {
                    request_cancel.cancel();
                    timeout_frame_and_log(windows.id, id, method, path.as_deref(), timeout.unwrap_or_default()).ok()
                }
                result = &mut work => match result {
                    Ok(DispatchOutcome::Reply(_))
                        if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) =>
                    {
                        timeout_frame_and_log(
                            windows.id,
                            id,
                            method,
                            path.as_deref(),
                            timeout.unwrap_or_default(),
                        )
                        .ok()
                    }
                    Ok(DispatchOutcome::Reply(frame)) => Some(frame),
                    Ok(DispatchOutcome::TimedOut) => timeout_frame_and_log(
                        windows.id,
                        id,
                        method,
                        path.as_deref(),
                        timeout.unwrap_or_default(),
                    )
                    .ok(),
                    Ok(DispatchOutcome::Closed) | Err(_) => return,
                }
            }
        };
        // Release the worker permit before enqueueing the reply so follow-up
        // requests observe the freed slot immediately, while the pre-reserved
        // `reply_slot` keeps completed replies bounded to `control_tx` capacity.
        drop(permit.take());
        if let Some(frame) = frame {
            reply_slot.send(frame);
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn connection(
    stream: IpcStream,
    core: AppCore,
    welcome: wire::Welcome,
    apps: Arc<AppGate>,
    shutdown: CancellationToken,
    isolated: bool,
    windows: Arc<ConnectionWindows>,
    resume_report: tokio::sync::watch::Receiver<Option<runner_core::protocol::AutoResumeReport>>,
) -> Result<()> {
    connection_with_limits(
        stream,
        core,
        welcome,
        apps,
        shutdown,
        isolated,
        windows,
        resume_report,
        ConnectionRequestLimits::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn connection_with_limits(
    stream: IpcStream,
    core: AppCore,
    welcome: wire::Welcome,
    apps: Arc<AppGate>,
    shutdown: CancellationToken,
    isolated: bool,
    windows: Arc<ConnectionWindows>,
    resume_report: tokio::sync::watch::Receiver<Option<runner_core::protocol::AutoResumeReport>>,
    limits: ConnectionRequestLimits,
) -> Result<()> {
    let conn_id = windows.id;
    #[cfg(test)]
    let log_observer = limits.log_observer.clone();
    let result = connection_with_limits_inner(
        stream,
        core,
        welcome,
        apps,
        shutdown,
        isolated,
        windows,
        resume_report,
        limits,
    )
    .await;
    log_connection_outcome(
        conn_id,
        &result,
        #[cfg(test)]
        log_observer.as_ref(),
    );
    result
}

#[allow(clippy::too_many_arguments)]
async fn connection_with_limits_inner(
    stream: IpcStream,
    core: AppCore,
    welcome: wire::Welcome,
    apps: Arc<AppGate>,
    shutdown: CancellationToken,
    _isolated: bool,
    windows: Arc<ConnectionWindows>,
    mut resume_report: tokio::sync::watch::Receiver<
        Option<runner_core::protocol::AutoResumeReport>,
    >,
    limits: ConnectionRequestLimits,
) -> Result<()> {
    let (mut read, mut write) = stream.into_split();
    let Some(hello) = tokio::time::timeout(
        Duration::from_millis(500),
        read_frame_or_eof(&mut read, wire::MAX_FRAME),
    )
    .await??
    else {
        return Err(CleanClientDisconnect(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "client closed before Hello",
        ))
        .into());
    };
    if hello.kind != wire::HELLO {
        anyhow::bail!("expected Hello");
    }
    let hello: wire::Hello = hello.decode()?;
    // The listener can still accept once a stop has begun; an app welcomed then would
    // reconnect to a daemon about to exit instead of meeting the one that replaces it.
    if shutdown.is_cancelled() {
        return Ok(());
    }
    let is_app_client = hello.client == "app";
    let matches = hello.exe_sha256.is_empty() || hello.exe_sha256 == welcome.exe_sha256;
    // An app is counted before its welcome, so a takeover cannot slip in between.
    let _app = match (matches && is_app_client).then(|| apps.admit()) {
        Some(None) => return Ok(()),
        admitted => admitted.flatten(),
    };
    let welcome = wire::Welcome {
        app_clients: apps.connected(),
        ..welcome
    };
    classify_write_outcome(
        write_frame_with_timeout(
            &mut write,
            Frame::json(
                if matches {
                    wire::WELCOME
                } else {
                    wire::MISMATCH
                },
                &welcome,
            )?,
            limits.write_timeout,
        )
        .await,
        is_app_client,
        false,
    )?;
    // Mismatched clients must still be able to stop any daemon version.
    if !matches {
        let Some(frame) = tokio::time::timeout(
            Duration::from_secs(10),
            read_frame_or_eof(&mut read, wire::MAX_FRAME),
        )
        .await??
        else {
            return Err(CleanClientDisconnect(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "mismatched client closed connection",
            ))
            .into());
        };
        if frame.kind == wire::SHUTDOWN && frame.decode::<wire::Shutdown>()?.stop_sessions {
            shutdown.cancel();
        }
        return Ok(());
    }
    if hello.client == "hook" {
        return tokio::select! {
            _ = shutdown.cancelled() => Ok(()),
            result = tokio::time::timeout(runner_core::protocol::hook::DEADLINE, async {
                let Some(frame) = read_frame_or_eof(
                    &mut read,
                    runner_core::protocol::hook::MAX_ENVELOPE_BYTES + 1024,
                )
                .await?
                else {
                    return Err(CleanClientDisconnect(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "hook client closed before request",
                    ))
                    .into());
                };
                if frame.kind != wire::REQUEST { anyhow::bail!("expected hook request"); }
                let call: wire::Call = frame.decode()?;
                let Request::hook_report { report } = call.request else { anyhow::bail!("expected hook admission"); };
                let admission = core.sessions.admit_hook(report);
                let response = Response::hook_report(admission.as_ref().map(|_| ()).map_err(|error| ClientError::msg(error.to_string())));
                classify_write_outcome(
                    write_frame_with_timeout(&mut write, Frame::json(wire::RESPONSE, &wire::Reply { id: call.id, response })?, limits.write_timeout).await,
                    false,
                    false,
                )?;
                drop(admission);
                Ok(())
            }) => result?,
        };
    }
    let is_app = _app.is_some();
    let _connected = Connected {
        core: core.clone(),
        is_app,
    };
    core.usage.client_connected(core.clone());
    if is_app {
        core.telemetry.app_client_connected();
    }
    let local = CancellationToken::new();
    let attachments = Arc::new(Attachments {
        core: core.clone(),
        ids: Mutex::default(),
        remote: Mutex::default(),
        resyncing: Mutex::default(),
    });
    #[cfg(test)]
    let control_capacity = limits.control_capacity.max(1);
    #[cfg(not(test))]
    let control_capacity = DEFAULT_CONTROL_CAPACITY;
    let (control_tx, controls) = mpsc::channel::<Frame>(control_capacity);
    let (terminal_tx, terminals) = mpsc::channel::<Frame>(64);
    let mut events = core.events.subscribe();
    let report_tx = control_tx.clone();
    let report_cancel = local.clone();
    tokio::spawn(async move {
        let report = tokio::select! {
            _ = report_cancel.cancelled() => return,
            report = resume_report.wait_for(|report| report.is_some()) => report.ok().and_then(|report| report.clone()),
        };
        if let Some(report) = report {
            let event = wire::Event {
                event: Some(runner_core::protocol::ClientEvent {
                    name: "daemon/launch-resumed".into(),
                    payload: serde_json::to_value(report).unwrap(),
                }),
                lagged: None,
            };
            if let Ok(frame) = Frame::json(wire::EVENT, &event) {
                let _ = send_control(&report_tx, &report_cancel, frame).await;
            }
        }
    });
    let (input_tx, input_rx) = std::sync::mpsc::channel::<InputWork>();
    let input_core = core.clone();
    let input_cancel = local.clone();
    #[cfg(test)]
    let input_handoff_gate = limits.input_handoff_gate.clone();
    tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        struct InputExitSignal(Option<Arc<InputHandoffGate>>);
        #[cfg(test)]
        impl Drop for InputExitSignal {
            fn drop(&mut self) {
                if let Some(gate) = self.0.take() {
                    gate.mark_exited();
                }
            }
        }
        #[cfg(test)]
        let _exit_signal = InputExitSignal(input_handoff_gate.clone());
        while let Ok(work) = input_rx.recv() {
            if input_cancel.is_cancelled() {
                break;
            }
            let (frame, _pending_input) = match work {
                InputWork::Frame(frame, pending) => (frame, pending),
                InputWork::Barrier(tx) => {
                    let _ = tx.send(());
                    continue;
                }
            };
            #[cfg(test)]
            if matches!(frame.kind, wire::INPUT | wire::TYPED_INPUT) {
                if let Some(gate) = input_handoff_gate.as_ref() {
                    gate.wait_blocking(&input_cancel);
                    if input_cancel.is_cancelled() {
                        break;
                    }
                }
            }
            let mut binary = Binary(&frame.payload);
            let session = match binary.string() {
                Ok(session) => session,
                Err(_) => break,
            };
            let remote = runner_core::remote::terminal_target(&session);
            let remote_input = |computer: &str, target: &str, bytes: &[u8]| {
                super::block_on(input_core.remote.remote_input(
                    computer.into(),
                    target.into(),
                    bytes.into(),
                ))
                .map_err(anyhow::Error::msg)
            };
            let result = match frame.kind {
                wire::TYPED_INPUT => (|| -> Result<()> {
                    let event = binary.input_event()?;
                    if let Some((computer, target)) = remote {
                        if binary.0.is_empty() {
                            return Ok(());
                        }
                        return remote_input(computer, target, binary.0);
                    }
                    let input = match serde_json::from_slice(event) {
                        Ok(InputEvent::Composing { .. }) => {
                            log::debug!("ignoring composition on typed input for {session}");
                            None
                        }
                        Ok(input) => Some(input),
                        Err(error) => {
                            log::debug!("invalid typed input event for {session}: {error}");
                            None
                        }
                    };
                    input_core
                        .sessions
                        .desktop_typed_input(&session, input, binary.0)?;
                    Ok(())
                })(),
                wire::INPUT => match remote {
                    Some((computer, target)) => remote_input(computer, target, binary.0),
                    None => input_core
                        .sessions
                        .desktop_input(&session, binary.0)
                        .map_err(Into::into),
                },
                wire::RESIZE => (|| -> Result<()> {
                    let origin = binary.u64()?;
                    let cols = binary.u16()?;
                    let rows = binary.u16()?;
                    let cell_width = binary.u16()?;
                    let cell_height = binary.u16()?;
                    if let Some((computer, target)) = remote {
                        super::block_on(input_core.remote.remote_resize(
                            computer.into(),
                            target.into(),
                            cols,
                            rows,
                            cell_width,
                            cell_height,
                        ))
                        .map_err(anyhow::Error::msg)?;
                    } else {
                        input_core.sessions.resize_terminal(
                            &session,
                            origin,
                            cols,
                            rows,
                            cell_width,
                            cell_height,
                            &input_core.db,
                        )?;
                    }
                    Ok(())
                })(),
                _ => break,
            };
            if let Err(error) = result {
                input_core.events.emit(
                    "session/input-error",
                    &serde_json::json!({"session_id": session, "message": error.to_string()}),
                );
            }
        }
    });
    let (read_tx, mut incoming) = mpsc::channel(64);
    let reader_eof = Arc::new(AtomicBool::new(false));
    let reader_eof_flag = Arc::clone(&reader_eof);
    let reader_core = core.clone();
    #[cfg(test)]
    let reader_gate = limits.read_gate.clone();
    #[cfg(test)]
    let reader_shutdown = shutdown.clone();
    let reader = tokio::spawn(async move {
        loop {
            #[cfg(test)]
            if let Some(gate) = reader_gate.as_ref() {
                if !gate.wait(&reader_shutdown).await {
                    break;
                }
            }
            let frame = read_frame_or_eof(&mut read, wire::MAX_FRAME).await;
            let arrived = tokio::time::Instant::now();
            let pending_input = match &frame {
                Ok(Some(frame)) if matches!(frame.kind, wire::INPUT | wire::TYPED_INPUT) => {
                    let mut binary = Binary(&frame.payload);
                    binary.string().ok().and_then(|session| {
                        runner_core::remote::terminal_target(&session)
                            .is_none()
                            .then(|| reader_core.sessions.begin_pending_desktop_input(&session))
                    })
                }
                _ => None,
            };
            let end = matches!(frame, Ok(None) | Err(_));
            if matches!(frame, Ok(None)) {
                reader_eof_flag.store(true, Ordering::Release);
            }
            if read_tx.send((frame, pending_input, arrived)).await.is_err() || end {
                break;
            }
        }
    });
    // Decouple outbound socket writes from inbound frame draining so slow client
    // reads or bursts of events/controls never starve `incoming` and trigger a
    // client-side write timeout.
    let writer_cancel = local.clone();
    let writer_shutdown = shutdown.clone();
    let writer_windows = windows.clone();
    let writer_timeout = limits.write_timeout;
    #[cfg(test)]
    let writer_core = core.clone();
    #[cfg(test)]
    let writer_gate = limits.write_gate.clone();
    let mut writer = tokio::spawn(async move {
        let mut controls = controls;
        let mut terminals = terminals;
        let mut write = write;
        // Drops BEFORE `terminals`/`controls`/`write`, guaranteeing `forward_terminal`
        // observes `cancel.is_cancelled()` before `terminals` closes.
        let _cancel_first = CancelOnDrop(writer_cancel.clone());
        let outcome: Result<()> = async {
            loop {
                tokio::select! {
                    biased;
                    _ = writer_shutdown.cancelled() => break,
                    _ = writer_cancel.cancelled() => break,
                    Some(frame) = controls.recv() => {
                        #[cfg(test)]
                        if let Some(gate) = writer_gate.as_ref() {
                            if !gate.maybe_pause(frame.kind, &writer_cancel, &writer_shutdown).await {
                                break;
                            }
                        }
                        write_frame_with_timeout(&mut write, frame, writer_timeout).await?;
                    }
                    event = events.recv() => {
                        let event = match event {
                            Ok(event) => {
                                if !writer_windows.delivers_event(&event) {
                                    continue;
                                }
                                wire::Event {
                                    event: Some(runner_core::protocol::ClientEvent {
                                        name: event.name.into(),
                                        payload: event.payload,
                                    }),
                                    lagged: None,
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                                wire::Event {
                                    event: None,
                                    lagged: Some(count),
                                }
                            }
                            Err(_) => break,
                        };
                        let frame = event_frame(&event)?;
                        #[cfg(test)]
                        if let Some(gate) = writer_gate.as_ref() {
                            if !gate.maybe_pause(frame.kind, &writer_cancel, &writer_shutdown).await {
                                break;
                            }
                        }
                        write_frame_with_timeout(&mut write, frame, writer_timeout).await?;
                    }
                    Some(frame) = terminals.recv() => {
                        #[cfg(test)]
                        let kind = frame.kind;
                        #[cfg(test)]
                        if let Some(gate) = writer_gate.as_ref() {
                            if !gate.maybe_pause(frame.kind, &writer_cancel, &writer_shutdown).await {
                                break;
                            }
                        }
                        write_frame_with_timeout(&mut write, frame, writer_timeout).await?;
                        #[cfg(test)]
                        writer_core.events.emit(
                            "test/terminal-written",
                            &serde_json::json!({"kind": kind}),
                        );
                    }
                }
            }
            Ok(())
        }
        .await;
        outcome
    });
    let _cleanup = ConnectionCleanup {
        cancel: local.clone(),
        attachments: attachments.clone(),
        reader: reader.abort_handle(),
        writer: writer.abort_handle(),
        windows: windows.clone(),
    };
    let request_workers = Arc::new(Semaphore::new(limits.max_in_flight.max(1)));
    let mut request_queue = VecDeque::<QueuedCall>::new();
    let result = async {
        loop {
            let next_queue_deadline = request_queue
                .iter()
                .filter_map(|queued| queued.deadline)
                .min();
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                writer_result = &mut writer => {
                    match writer_result {
                        Ok(Ok(())) => break,
                        Ok(Err(err)) => {
                            return classify_write_outcome(
                                Err(err),
                                is_app_client,
                                reader_eof.load(Ordering::Acquire),
                            );
                        }
                        Err(err) if err.is_cancelled() => break,
                        Err(err) => return Err(anyhow::anyhow!("connection writer panicked: {err}")),
                    }
                }
                _ = async {
                    match next_queue_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                }, if next_queue_deadline.is_some() => {
                    if !expire_queued_requests(&mut request_queue, &control_tx, &local, windows.id).await? {
                        continue;
                    }
                }
                Some((permit, reply_slot)) = acquire_dispatch_slot(&request_workers, &control_tx), if !request_queue.is_empty() => {
                    let now = tokio::time::Instant::now();
                    if request_queue
                        .iter()
                        .any(|queued| queued.deadline.is_some_and(|d| now >= d))
                    {
                        drop((permit, reply_slot));
                        if !expire_queued_requests(&mut request_queue, &control_tx, &local, windows.id).await? {
                            continue;
                        }
                        continue;
                    }
                    if let Some(queued) = request_queue.pop_front() {
                        spawn_connection_request(
                            queued,
                            permit,
                            reply_slot,
                            windows.clone(),
                            local.clone(),
                            #[cfg(test)]
                            limits.dispatch_observer.clone(),
                        );
                    }
                }
                received = incoming.recv() => {
                    let (frame, pending_input, arrived) = received.context("client reader closed")?;
                    let Some(frame) = frame? else {
                        return Err(CleanClientDisconnect(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "client closed connection",
                        ))
                        .into());
                    };
                    match frame.kind {
                        wire::SHUTDOWN => {
                            let request: wire::Shutdown = frame.decode()?;
                            if !request.stop_sessions { continue; }
                            if request.takeover {
                                if let Err(connected) = apps.take_over() {
                                    let refused = wire::Event { event: Some(runner_core::protocol::ClientEvent { name: wire::TAKEOVER_REFUSED.into(), payload: serde_json::json!({"app_clients":connected}) }), lagged: None };
                                    if !send_control(&control_tx, &local, Frame::json(wire::EVENT, &refused)?).await {
                                        continue;
                                    }
                                    continue;
                                }
                            }
                            shutdown.cancel();
                            break;
                        }
                        wire::REQUEST => {
                            let call: wire::Call = match frame.decode() {
                                Ok(call) => call,
                                Err(_) => {
                                    let value: serde_json::Value = frame.decode()?;
                                    let id = value.get("id").and_then(serde_json::Value::as_u64).context("request has no id")?;
                                    if !send_control(&control_tx, &local, Frame::json(wire::REQUEST_ERROR, &wire::RequestError { id, message: wire::PROTOCOL_MISMATCH.into() })?).await {
                                        continue;
                                    }
                                    continue;
                                }
                            };
                            let timeout = runner_core::protocol::socket::request_timeout(
                                &call.request,
                                limits.request_timeout,
                            );
                            let deadline = {
                                #[cfg(test)]
                                let overridden = limits
                                    .deadline_overrides
                                    .as_ref()
                                    .and_then(|map| map.lock().unwrap().get(&call.id).copied());
                                #[cfg(not(test))]
                                let overridden = None;
                                overridden.or_else(|| timeout.map(|timeout| arrived + timeout))
                            };
                            if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                                let method = call.request.method_name();
                                let path = runner_core::protocol::socket::request_path(&call.request);
                                let frame = timeout_frame_and_log(
                                    windows.id,
                                    call.id,
                                    method,
                                    path.as_deref(),
                                    timeout.unwrap_or_default(),
                                )?;
                                if !send_control(&control_tx, &local, frame).await {
                                    continue;
                                }
                                continue;
                            }
                            let input_barrier = matches!(
                                call.request,
                                Request::terminal_observe_input { .. }
                                    | Request::remote_terminal_paste_files { .. }
                            )
                            .then(|| {
                                let (tx, rx) = tokio::sync::oneshot::channel();
                                let _ = input_tx.send(InputWork::Barrier(tx));
                                rx
                            });
                            let queued = QueuedCall {
                                input_barrier,
                                call,
                                arrived,
                                timeout,
                                deadline,
                            };
                            if request_queue.is_empty() {
                                if let Ok(permit) = request_workers.clone().try_acquire_owned() {
                                    if let Ok(reply_slot) = control_tx.clone().try_reserve_owned() {
                                        spawn_connection_request(
                                            queued,
                                            permit,
                                            reply_slot,
                                            windows.clone(),
                                            local.clone(),
                                            #[cfg(test)]
                                            limits.dispatch_observer.clone(),
                                        );
                                        continue;
                                    }
                                    drop(permit);
                                }
                            }
                            if request_queue.len() >= limits.max_queued
                                && !expire_queued_requests(&mut request_queue, &control_tx, &local, windows.id).await?
                            {
                                continue;
                            }
                            if request_queue.len() < limits.max_queued {
                                #[cfg(test)]
                                let queued_id = queued.call.id;
                                request_queue.push_back(queued);
                                #[cfg(test)]
                                if let Some(observer) = limits.dispatch_observer.as_ref() {
                                    observer(queued_id, DispatchStage::Queued);
                                }
                            } else {
                                let overflow = Frame::json(
                                    wire::REQUEST_ERROR,
                                    &wire::RequestError {
                                        id: queued.call.id,
                                        message: "too many pending requests on connection".into(),
                                    },
                                )?;
                                if !send_control(&control_tx, &local, overflow).await {
                                    continue;
                                }
                            }
                        }
                        wire::ATTACH => {
                            let mut binary = Binary(&frame.payload); let id = binary.u64()?; let session = binary.string()?;
                            let (config, claim_graphics, replaces): (Option<runner_core::remote::RemoteTerminal>, bool, u64) = match binary.0 {
                                [] => (None, false, 0),
                                [claim @ 0..=1, rest @ ..] if rest.len() == 8 => (None,*claim != 0, Binary(rest).u64()?),
                                _ => (Some(serde_json::from_slice(binary.0).map_err(|_| anyhow::anyhow!("Invalid remote terminal configuration"))?), false, 0)
                            };
                            if config.as_ref().is_some_and(|c| c.address() != session) { anyhow::bail!("Remote terminal address does not match"); }
                            let displaced = attachments.replace_pending(id, session.clone());
                            if !displaced.is_empty() {
                                offload_cleanup(move || displaced.run());
                            }
                            let core = core.clone(); let tx = terminal_tx.clone(); let controls = control_tx.clone(); let attachments = attachments.clone(); let cancel = local.clone();
                            #[cfg(test)]
                            let forward_log_observer = limits.log_observer.clone();
                            #[cfg(test)]
                            let forwarder_done = limits.forwarder_done.clone();
                            tokio::task::spawn_blocking(move || {
                                #[cfg(test)]
                                struct ForwarderDoneGuard(u64, Option<mpsc::UnboundedSender<u64>>);
                                #[cfg(test)]
                                impl Drop for ForwarderDoneGuard {
                                    fn drop(&mut self) {
                                        if let Some(tx) = self.1.take() {
                                            let _ = tx.send(self.0);
                                        }
                                    }
                                }
                                #[cfg(test)]
                                let _forwarder_done = ForwarderDoneGuard(id, forwarder_done);
                                if cancel.is_cancelled() { return; }
                                let remote = config.is_some();
                                let attached = match config {
                                    Some(config) => super::block_on(core.remote.attach_remote(config)).map_err(crate::error::Error::msg),
                                    None => core.sessions.attach_terminal_with_graphics(&session, claim_graphics, replaces),
                                };
                                match attached {
                                    Ok(attachment) => {
                                        let cancel_fn = attachment.frames.cancellation();
                                        let mut displaced_cancel = None;
                                        let registered = {
                                            let mut ids = attachments.ids.lock().unwrap();
                                            if let Some(entry) = ids.get_mut(&id) {
                                                entry.1 = attachment.subscriber_id;
                                                let mut remote = attachments.remote.lock().unwrap();
                                                displaced_cancel = remote.insert(id, cancel_fn);
                                                true
                                            } else {
                                                false
                                            }
                                        };
                                        drop(displaced_cancel);
                                        if !registered {
                                            (attachment.frames.cancellation())();
                                            core.sessions.detach_terminal(&session, attachment.subscriber_id);
                                            return;
                                        }
                                        match forward_terminal(id, attachment, &tx, &cancel) {
                                            Ok(Some(frames)) if remote => {
                                                // Resync ownership lasts until the client replaces or detaches it.
                                                attachments.retain_resync(id, frames);
                                                return;
                                            }
                                            Ok(_) => {}
                                            Err(err) => {
                                                if cancel.is_cancelled() {
                                                    let msg = format!(
                                                        "terminal {session} stream_id={id} forwarding stopped: {err}"
                                                    );
                                                    log::debug!("{msg}");
                                                    #[cfg(test)]
                                                    if let Some(observer) = forward_log_observer.as_ref() {
                                                        observer(log::Level::Debug, msg);
                                                    }
                                                } else {
                                                    let msg = format!(
                                                        "terminal {session} stream_id={id} forwarding failed: {err}"
                                                    );
                                                    log::warn!("{msg}");
                                                    #[cfg(test)]
                                                    if let Some(observer) = forward_log_observer.as_ref() {
                                                        observer(log::Level::Warn, msg);
                                                    }
                                                }
                                            }
                                        }
                                        attachments.remove(id);
                                    }
                                    Err(error) => { attachments.remove(id); let mut frame = wire::numbered(wire::ATTACH_ERROR, id); frame.payload.extend_from_slice(error.to_string().as_bytes()); let _ = controls.blocking_send(frame); }
                                }
                            });
                        }
                        wire::DETACH => { attachments.remove_nonblocking(Binary(&frame.payload).u64()?); }
                        wire::GRAPHICS_ACK => {
                            let mut binary = Binary(&frame.payload);
                            let session = binary.string()?;
                            let subscriber_id = binary.u64()?;
                            let fence_id = binary.u64()?;
                            let cursor_advance = match binary.take(1)?[0] {
                                0 => None,
                                1 => Some((binary.u32()?, binary.u16()?)),
                                _ => anyhow::bail!("invalid graphics cursor"),
                            };
                            let reply = binary.0;
                            if !valid_graphics_replies(reply) {
                                anyhow::bail!("invalid graphics reply");
                            }
                            if attachments.ids.lock().unwrap().values().any(|(id,sub)| *id == session && *sub == subscriber_id) {
                                let core = core.clone();
                                let ack = runner_core::protocol::terminal::GraphicsAck {
                                    subscriber_id, fence_id, reply_bytes: reply.to_vec(), cursor_advance,
                                };
                                tokio::task::spawn_blocking(move || core.sessions.graphics_ack(&session, ack));
                            }
                        }
                        wire::INPUT | wire::TYPED_INPUT | wire::RESIZE => { input_tx.send(InputWork::Frame(frame, pending_input))?; }
                        _ => anyhow::bail!("unexpected client frame"),
                    }
                }
            }
        }
        Ok(())
    }.await;
    local.cancel();
    reader.abort();
    writer.abort();
    drop(input_tx);
    result
}
fn valid_graphics_replies(mut replies: &[u8]) -> bool {
    while let Some(body) = replies.strip_prefix(b"\x1b_G") {
        let end = body
            .iter()
            .take_while(|&&b| b.is_ascii_graphic() || b == b' ')
            .count();
        let Some(rest) = body[end..].strip_prefix(b"\x1b\\") else {
            return false;
        };
        replies = rest;
    }
    replies.is_empty()
}

fn forward_terminal(
    id: u64,
    mut attachment: TerminalAttachment,
    tx: &mpsc::Sender<Frame>,
    cancel: &CancellationToken,
) -> Result<Option<Box<dyn TerminalSubscription>>> {
    tx.blocking_send(wire::snapshot_header(
        id,
        attachment.subscriber_id,
        &attachment.snapshot,
    ))?;
    let mut reader = attachment.snapshot.take_reader();
    if let Err(err) = send_reader_chunks(tx, wire::SNAPSHOT_DATA, id, &mut reader, cancel) {
        drop(reader);
        if !cancel.is_cancelled() {
            let mut frame = wire::numbered(wire::SNAPSHOT_ERROR, id);
            frame.payload.extend_from_slice(err.to_string().as_bytes());
            let _ = tx.blocking_send(frame);
        }
        return Err(err);
    }
    drop(reader);
    while !cancel.is_cancelled() {
        let frame = match attachment.frames.recv() {
            Ok(TerminalFrame::Output { seq, bytes }) => {
                send_chunks(tx, wire::OUTPUT, id, Some(seq), &bytes)?;
                continue;
            }
            Ok(TerminalFrame::Graphics { seq, graphics }) => {
                wire::terminal_graphics(id, seq, &graphics)?
            }
            Ok(TerminalFrame::RawStaticGraphics { .. }) => continue,
            Ok(TerminalFrame::Resized {
                seq,
                cols,
                rows,
                cell_width,
                cell_height,
                controller,
            }) => {
                let mut frame = wire::numbered(wire::RESIZED, id);
                frame.payload.extend_from_slice(&seq.to_le_bytes());
                frame.payload.extend_from_slice(&cols.to_le_bytes());
                frame.payload.extend_from_slice(&rows.to_le_bytes());
                frame.payload.extend_from_slice(&cell_width.to_le_bytes());
                frame.payload.extend_from_slice(&cell_height.to_le_bytes());
                frame.payload.extend(serde_json::to_vec(&controller)?);
                frame
            }
            Ok(TerminalFrame::GraphicsSync {
                fence_id,
                report_cursor,
            }) => {
                let mut frame = wire::numbered(wire::GRAPHICS_SYNC, id);
                frame.payload.extend_from_slice(&fence_id.to_le_bytes());
                frame.payload.push(u8::from(report_cursor));
                frame
            }
            Ok(TerminalFrame::Resync) => wire::numbered(wire::RESYNC, id),
            Err(_) => wire::numbered(wire::TERMINAL_CLOSED, id),
        };
        let resync = frame.kind == wire::RESYNC;
        let end = frame.kind == wire::TERMINAL_CLOSED;
        tx.blocking_send(frame)?;
        if resync {
            return Ok(Some(attachment.frames));
        }
        if end {
            break;
        }
    }
    Ok(None)
}
fn send_reader_chunks(
    tx: &mpsc::Sender<Frame>,
    kind: u8,
    id: u64,
    reader: &mut dyn std::io::Read,
    cancel: &CancellationToken,
) -> Result<()> {
    let size = wire::TERMINAL_CHUNK - 17;
    let mut buf = vec![0u8; size];
    loop {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let mut filled = 0usize;
        let mut eof = false;
        while filled < size {
            match reader.read(&mut buf[filled..]) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => filled += n,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err.into()),
            }
        }
        let mut frame = wire::numbered(kind, id);
        frame.payload.push(u8::from(eof));
        frame.payload.extend_from_slice(&buf[..filled]);
        tx.blocking_send(frame)?;
        if eof {
            return Ok(());
        }
    }
}
fn send_chunks(
    tx: &mpsc::Sender<Frame>,
    kind: u8,
    id: u64,
    seq: Option<u64>,
    bytes: &[u8],
) -> Result<()> {
    let size = wire::TERMINAL_CHUNK - 17;
    let chunks = bytes.len().max(1).div_ceil(size);
    for index in 0..chunks {
        let mut frame = wire::numbered(kind, id);
        if let Some(seq) = seq {
            frame.payload.extend_from_slice(&seq.to_le_bytes());
        }
        frame.payload.push(u8::from(index + 1 == chunks));
        let start = (index * size).min(bytes.len());
        let end = ((index + 1) * size).min(bytes.len());
        frame.payload.extend_from_slice(&bytes[start..end]);
        tx.blocking_send(frame)?;
    }
    Ok(())
}

pub(super) async fn os_shutdown(
    #[cfg(windows)] window: Option<&mut tokio::sync::oneshot::Receiver<()>>,
) {
    #[cfg(unix)]
    {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    }
    #[cfg(windows)]
    {
        let mut close = tokio::signal::windows::ctrl_close().expect("CTRL_CLOSE handler");
        let mut logoff = tokio::signal::windows::ctrl_logoff().expect("CTRL_LOGOFF handler");
        let mut shutdown = tokio::signal::windows::ctrl_shutdown().expect("CTRL_SHUTDOWN handler");
        let window = async {
            if let Some(window) = window {
                if window.await.is_err() {
                    log::warn!("runnerd shutdown window closed; stopping");
                }
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = close.recv() => (),
            _ = logoff.recv() => (),
            _ = shutdown.recv() => (),
            _ = window => (),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub async fn serve_for_bench(
    core: AppCore,
    endpoint: IpcEndpoint,
    mut shutdown_rx: tokio::sync::oneshot::Receiver<()>,
) -> Result<()> {
    let mut listener = IpcListener::bind(&endpoint)?;
    let shutdown = CancellationToken::new();
    let next_conn = std::sync::atomic::AtomicU64::new(1);
    let welcome = wire::Welcome {
        exe_sha256: "bench".into(),
        pid: std::process::id(),
        started_at: chrono::Utc::now().to_rfc3339(),
        app_clients: 0,
    };
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut shutdown_rx => {
                shutdown.cancel();
                break;
            }
            accepted = listener.accept() => {
                let Ok(stream) = accepted else { break };
                let id = next_conn.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let conn_core = core.clone();
                let conn_shutdown = shutdown.clone();
                let conn_welcome = welcome.clone();
                tasks.spawn(async move {
                    let windows = Arc::new(ConnectionWindows {
                        core: conn_core.clone(),
                        owners: Arc::new(Mutex::default()),
                        id,
                        closed: CancellationToken::new(),
                    });
                    let (_tx, report) = tokio::sync::watch::channel(None);
                    let _ = connection(
                        stream,
                        conn_core,
                        conn_welcome,
                        Default::default(),
                        conn_shutdown,
                        true,
                        windows,
                        report,
                    )
                    .await;
                });
            }
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    Ok(())
}

#[cfg(test)]
pub(crate) async fn remote_test_connection(
    stream: crate::ipc::IpcStream,
    core: AppCore,
    id: u64,
    cancel: CancellationToken,
) -> Result<()> {
    remote_test_connection_inner(stream, core, id, Default::default(), cancel).await
}

#[cfg(test)]
pub(crate) async fn remote_test_connection_with_observer(
    stream: crate::ipc::IpcStream,
    core: AppCore,
    id: u64,
    observer: Arc<dyn Fn(u64, DispatchStage) + Send + Sync>,
    cancel: CancellationToken,
) -> Result<()> {
    remote_test_connection_inner(
        stream,
        core,
        id,
        ConnectionRequestLimits {
            dispatch_observer: Some(observer),
            ..Default::default()
        },
        cancel,
    )
    .await
}

#[cfg(test)]
async fn remote_test_connection_inner(
    stream: crate::ipc::IpcStream,
    core: AppCore,
    id: u64,
    limits: ConnectionRequestLimits,
    cancel: CancellationToken,
) -> Result<()> {
    let windows = Arc::new(ConnectionWindows {
        core: core.clone(),
        owners: Arc::new(Mutex::default()),
        id,
        closed: CancellationToken::new(),
    });
    let (_tx, report) = tokio::sync::watch::channel(None);
    connection_with_limits(
        stream,
        core,
        wire::Welcome {
            exe_sha256: "remote-test".into(),
            pid: 1,
            started_at: "now".into(),
            app_clients: 0,
        },
        Default::default(),
        cancel,
        true,
        windows,
        report,
        limits,
    )
    .await
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
