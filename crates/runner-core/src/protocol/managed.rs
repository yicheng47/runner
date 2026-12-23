use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use super::socket::SocketTransport;
use super::terminal::*;
use super::*;
use crate::daemon_process::{system_is_shutting_down, wait_unlocked, Launch, DAEMON_STOP_TIMEOUT};

pub const RESTART_LIMIT_NOTICE: &str =
    "Runner's background service keeps crashing. Sessions are stopped until it runs again.";
pub const IN_USE_NOTICE: &str = "Another Runner build is using this data. Quit it, then try again.";
pub const TRANSPORT_LIMIT_NOTICE: &str =
    "Runner lost its connection to the background service repeatedly. Running sessions were not stopped.";

const RESTART_WINDOW: Duration = Duration::from_secs(300);
const TRANSPORT_DROP_WINDOW: Duration = Duration::from_secs(60);
const TRANSPORT_DROP_LIMIT: usize = 5;
const TRANSPORT_BACKOFF_3RD: Duration = Duration::from_millis(250);
const TRANSPORT_BACKOFF_4TH: Duration = Duration::from_millis(1000);

struct ManagedPolicy {
    restart_window: Duration,
    transport_drop_window: Duration,
    backoff_3rd: Duration,
    backoff_4th: Duration,
    now: Arc<dyn Fn() -> Instant + Send + Sync>,
    #[cfg(any(test, feature = "test-support"))]
    before_reprobe: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for ManagedPolicy {
    fn default() -> Self {
        Self {
            restart_window: RESTART_WINDOW,
            transport_drop_window: TRANSPORT_DROP_WINDOW,
            backoff_3rd: TRANSPORT_BACKOFF_3RD,
            backoff_4th: TRANSPORT_BACKOFF_4TH,
            now: Arc::new(Instant::now),
            #[cfg(any(test, feature = "test-support"))]
            before_reprobe: None,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub struct ManagedTestPolicy {
    pub restart_window: Duration,
    pub transport_drop_window: Duration,
    pub backoff_3rd: Duration,
    pub backoff_4th: Duration,
    pub now: Arc<dyn Fn() -> Instant + Send + Sync>,
    pub before_reprobe: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for ManagedTestPolicy {
    fn default() -> Self {
        let default = ManagedPolicy::default();
        Self {
            restart_window: default.restart_window,
            transport_drop_window: default.transport_drop_window,
            backoff_3rd: default.backoff_3rd,
            backoff_4th: default.backoff_4th,
            now: default.now,
            before_reprobe: None,
        }
    }
}

fn wait_backoff(stop_signal: &(Mutex<bool>, Condvar), delay: Duration) -> bool {
    if delay.is_zero() {
        return *stop_signal.0.lock().unwrap();
    }
    let deadline = Instant::now() + delay;
    let mut stopped = stop_signal.0.lock().unwrap();
    while !*stopped {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let (next, _) = stop_signal.1.wait_timeout(stopped, remaining).unwrap();
        stopped = next;
    }
    *stopped
}

pub struct ManagedTransport {
    active: Mutex<(u64, Arc<SocketTransport>)>,
    launch: Launch,
    events: tokio::sync::broadcast::Sender<ClientEvent>,
    observer: Mutex<Option<Weak<dyn TerminalLifecycle>>>,
    stopping: AtomicBool,
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
    restart_notice: Mutex<Option<usize>>,
    recovery_paused: AtomicBool,
    in_use: AtomicBool,
    transport_paused: AtomicBool,
    manual_recovery: Mutex<()>,
    resume_recovery: mpsc::Sender<mpsc::Sender<Result<(), ClientError>>>,
    #[cfg(any(test, feature = "test-support"))]
    reconnect_exited: Arc<(Mutex<bool>, Condvar)>,
}
impl ManagedTransport {
    pub fn connect(launch: Launch, hash: String) -> Result<Arc<Self>, super::socket::ConnectError> {
        Self::connect_with_policy(launch, hash, ManagedPolicy::default())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn connect_with_policy_for_test(
        launch: Launch,
        hash: String,
        policy: ManagedTestPolicy,
    ) -> Result<Arc<Self>, super::socket::ConnectError> {
        Self::connect_with_policy(
            launch,
            hash,
            ManagedPolicy {
                restart_window: policy.restart_window,
                transport_drop_window: policy.transport_drop_window,
                backoff_3rd: policy.backoff_3rd,
                backoff_4th: policy.backoff_4th,
                now: policy.now,
                before_reprobe: policy.before_reprobe,
            },
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn drop_active_socket_for_test(&self) {
        self.active().interrupt_for_test();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn active_pid_for_test(&self) -> u32 {
        self.active().welcome.pid
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_reconnect_exit_for_test(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut exited = self.reconnect_exited.0.lock().unwrap();
        while !*exited {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next, _) = self
                .reconnect_exited
                .1
                .wait_timeout(exited, remaining)
                .unwrap();
            exited = next;
        }
        *exited
    }

    fn connect_with_policy(
        launch: Launch,
        hash: String,
        policy: ManagedPolicy,
    ) -> Result<Arc<Self>, super::socket::ConnectError> {
        let (active, mut restarted) = launch.connect_or_spawn_with_restart(&hash)?;
        let mut prev_identity = (active.welcome.pid, active.welcome.started_at.clone());
        let mut stream = active.event_stream();
        let restart_notice = restarted
            .then(|| active.launch_resume_report())
            .flatten()
            .map(|report| report.resumed.len());
        restarted &= restart_notice.is_none();
        let (events, _) = tokio::sync::broadcast::channel(8192);
        let (resume_recovery, resumes) = mpsc::channel::<mpsc::Sender<Result<(), ClientError>>>();
        let stop_signal = Arc::new((Mutex::new(false), Condvar::new()));
        #[cfg(any(test, feature = "test-support"))]
        let reconnect_exited = Arc::new((Mutex::new(false), Condvar::new()));
        #[cfg(any(test, feature = "test-support"))]
        let thread_exited = Arc::clone(&reconnect_exited);
        let launch_app = launch.app;
        let transport = Arc::new(Self {
            active: Mutex::new((0, active)),
            launch,
            events,
            observer: Mutex::default(),
            stopping: AtomicBool::new(false),
            stop_signal: Arc::clone(&stop_signal),
            restart_notice: Mutex::new(restart_notice),
            recovery_paused: AtomicBool::new(false),
            in_use: AtomicBool::new(false),
            transport_paused: AtomicBool::new(false),
            manual_recovery: Mutex::new(()),
            resume_recovery,
            #[cfg(any(test, feature = "test-support"))]
            reconnect_exited,
        });
        let weak = Arc::downgrade(&transport);
        std::thread::Builder::new()
            .name("runnerd-reconnect".into())
            .spawn(move || {
                #[cfg(any(test, feature = "test-support"))]
                struct ExitSignal(Arc<(Mutex<bool>, Condvar)>);
                #[cfg(any(test, feature = "test-support"))]
                impl Drop for ExitSignal {
                    fn drop(&mut self) {
                        *self.0 .0.lock().unwrap() = true;
                        self.0 .1.notify_all();
                    }
                }
                #[cfg(any(test, feature = "test-support"))]
                let _exit_signal = ExitSignal(thread_exited);
                let mut restarts = VecDeque::new();
                let mut same_daemon_drops = VecDeque::new();
                let mut manual_retry_at: Option<Instant> = None;
                let mut paused_for_transport = false;
                let hello = || super::wire::Hello {
                    exe_sha256: hash.clone(),
                    client: if launch_app { "app" } else { "cli" }.into(),
                };
                'events: loop {
                    let disconnected = weak
                        .upgrade()
                        .is_none_or(|owner| owner.active().is_closed());
                    let received = if disconnected {
                        match stream.try_recv() {
                            Ok(event) => Ok(event),
                            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(count)) => {
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(count))
                            }
                            Err(_) => Err(tokio::sync::broadcast::error::RecvError::Closed),
                        }
                    } else {
                        stream.blocking_recv()
                    };
                    let Some(mut owner) = weak.upgrade() else {
                        break;
                    };
                    if owner.stopping.load(Ordering::Acquire) {
                        break;
                    }
                    let event = match received {
                        Ok(event) => match event.event {
                            Some(event) => event,
                            None => ClientEvent {
                                name: "daemon/lagged".into(),
                                payload: serde_json::Value::Null,
                            },
                        },
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => ClientEvent {
                            name: "daemon/lagged".into(),
                            payload: serde_json::Value::Null,
                        },
                        Err(_) => ClientEvent {
                            name: "daemon/disconnected".into(),
                            payload: serde_json::Value::Null,
                        },
                    };
                    if event.name == "daemon/launch-resumed" {
                        if restarted {
                            let count = event.payload["resumed"].as_array().map_or(0, Vec::len);
                            *owner.restart_notice.lock().unwrap() = Some(count);
                            owner.emit(restart_event(count));
                            restarted = false;
                        }
                        continue;
                    }
                    if event.name != "daemon/disconnected" {
                        owner.emit(event);
                        continue;
                    }
                    if system_is_shutting_down() {
                        log::info!("Windows is shutting down; runnerd recovery stopped");
                        owner.disconnect();
                        break;
                    }
                    owner.emit(ClientEvent {
                        name: "daemon/disconnected".into(),
                        payload: serde_json::Value::Null,
                    });
                    // Probe once without spawning so a socket drop against a live
                    // runnerd does not count toward the daemon-crash cap.
                    let mut probe =
                        SocketTransport::connect(&owner.launch.daemon_endpoint, hello());
                    if owner.stopping.load(Ordering::Acquire) {
                        if let Ok(socket) = probe {
                            socket.mark_intentional_close();
                        }
                        break;
                    }
                    if system_is_shutting_down() {
                        if let Ok(socket) = probe {
                            socket.mark_intentional_close();
                        }
                        log::info!("Windows is shutting down; runnerd recovery stopped");
                        owner.disconnect();
                        break;
                    }
                    let mut paused_at_transport_limit = false;
                    if let Ok(probed) = probe {
                        let probed_identity =
                            (probed.welcome.pid, probed.welcome.started_at.clone());
                        if probed_identity == prev_identity {
                            let now = (policy.now)();
                            while same_daemon_drops.front().is_some_and(|time| {
                                now.saturating_duration_since(*time) > policy.transport_drop_window
                            }) {
                                same_daemon_drops.pop_front();
                            }
                            same_daemon_drops.push_back(now);
                            if same_daemon_drops.len() >= TRANSPORT_DROP_LIMIT {
                                probed.mark_intentional_close();
                                drop(probed);
                                owner.in_use.store(false, Ordering::Release);
                                owner.transport_paused.store(true, Ordering::Release);
                                owner.recovery_paused.store(true, Ordering::Release);
                                paused_for_transport = true;
                                paused_at_transport_limit = true;
                                owner.emit(ClientEvent {
                                    name: "daemon/disconnected".into(),
                                    payload: serde_json::json!({"transport_limit":true}),
                                });
                                probe = Err(super::socket::ConnectError::NotRunning);
                            } else {
                                let backoff = match same_daemon_drops.len() {
                                    3 => Some(policy.backoff_3rd),
                                    4 => Some(policy.backoff_4th),
                                    _ => None,
                                };
                                let ready = if let Some(delay) = backoff {
                                    probed.mark_intentional_close();
                                    drop(probed);
                                    let endpoint = owner.launch.daemon_endpoint.clone();
                                    drop(owner);
                                    if wait_backoff(&stop_signal, delay) {
                                        break 'events;
                                    }
                                    let Some(next_owner) = weak.upgrade() else {
                                        break 'events;
                                    };
                                    owner = next_owner;
                                    if owner.stopping.load(Ordering::Acquire) {
                                        break 'events;
                                    }
                                    if system_is_shutting_down() {
                                        log::info!(
                                            "Windows is shutting down; runnerd recovery stopped"
                                        );
                                        owner.disconnect();
                                        break 'events;
                                    }
                                    #[cfg(any(test, feature = "test-support"))]
                                    if let Some(hook) = policy.before_reprobe.as_ref() {
                                        hook();
                                    }
                                    let re_probe = SocketTransport::connect(&endpoint, hello());
                                    if owner.stopping.load(Ordering::Acquire) {
                                        if let Ok(socket) = re_probe {
                                            socket.mark_intentional_close();
                                        }
                                        break 'events;
                                    }
                                    if system_is_shutting_down() {
                                        if let Ok(socket) = re_probe {
                                            socket.mark_intentional_close();
                                        }
                                        log::info!(
                                            "Windows is shutting down; runnerd recovery stopped"
                                        );
                                        owner.disconnect();
                                        break 'events;
                                    }
                                    match re_probe {
                                        Ok(fresh)
                                            if (
                                                fresh.welcome.pid,
                                                fresh.welcome.started_at.clone(),
                                            ) == prev_identity =>
                                        {
                                            Ok(fresh)
                                        }
                                        other => Err(other),
                                    }
                                } else {
                                    Ok(probed)
                                };
                                match ready {
                                    Ok(reconnected) => {
                                        restarted = false;
                                        stream = reconnected.event_stream();
                                        {
                                            let mut slot = owner.active.lock().unwrap();
                                            slot.0 = slot.0.wrapping_add(1);
                                            slot.1 = reconnected;
                                        }
                                        owner.in_use.store(false, Ordering::Release);
                                        owner.transport_paused.store(false, Ordering::Release);
                                        owner.recovery_paused.store(false, Ordering::Release);
                                        paused_for_transport = false;
                                        owner.emit(ClientEvent {
                                            name: "daemon/reconnected".into(),
                                            payload: serde_json::json!({"same_daemon":true}),
                                        });
                                        continue 'events;
                                    }
                                    Err(next_probe) => {
                                        probe = next_probe;
                                    }
                                }
                            }
                        } else {
                            probe = Ok(probed);
                        }
                    }
                    let mut probed_replacement = None;
                    if !paused_at_transport_limit {
                        same_daemon_drops.clear();
                        let now = (policy.now)();
                        while restarts.front().is_some_and(|time| {
                            now.saturating_duration_since(*time) > policy.restart_window
                        }) {
                            restarts.pop_front();
                        }
                        if manual_retry_at.is_some_and(|at| {
                            now.saturating_duration_since(at) > policy.restart_window
                        }) {
                            manual_retry_at = None;
                        }
                        if manual_retry_at.is_some() || restarts.len() >= 2 {
                            if let Ok(socket) = probe {
                                socket.mark_intentional_close();
                            }
                            owner.in_use.store(false, Ordering::Release);
                            owner.transport_paused.store(false, Ordering::Release);
                            owner.recovery_paused.store(true, Ordering::Release);
                            paused_for_transport = false;
                            owner.emit(ClientEvent {
                                name: "daemon/disconnected".into(),
                                payload: serde_json::json!({"restart_limit":true}),
                            });
                        } else {
                            restarts.push_back(now);
                            if let Ok(socket) = probe {
                                probed_replacement = Some(socket);
                            }
                        }
                    }
                    loop {
                        let reply = if owner.recovery_paused.load(Ordering::Acquire) {
                            drop(owner);
                            let Ok(reply) = resumes.recv() else {
                                break 'events;
                            };
                            let Some(next_owner) = weak.upgrade() else {
                                break 'events;
                            };
                            owner = next_owner;
                            if owner.stopping.load(Ordering::Acquire) {
                                let _ =
                                    reply.send(Err(ClientError::msg("runnerd connection closed")));
                                break 'events;
                            }
                            Some(reply)
                        } else {
                            None
                        };
                        if reply.is_some() {
                            let was_crash_pause =
                                !paused_for_transport && !owner.in_use.load(Ordering::Acquire);
                            restarts.clear();
                            same_daemon_drops.clear();
                            if was_crash_pause {
                                manual_retry_at = Some((policy.now)());
                            }
                        }
                        if owner.stopping.load(Ordering::Acquire) {
                            if let Some(socket) = probed_replacement.take() {
                                socket.mark_intentional_close();
                            }
                            if let Some(reply) = reply {
                                let _ =
                                    reply.send(Err(ClientError::msg("runnerd connection closed")));
                            }
                            break 'events;
                        }
                        if system_is_shutting_down() {
                            if let Some(socket) = probed_replacement.take() {
                                socket.mark_intentional_close();
                            }
                            owner.disconnect();
                            if let Some(reply) = reply {
                                let _ =
                                    reply.send(Err(ClientError::msg("Windows is shutting down")));
                            }
                            break 'events;
                        }
                        let connect_result = if reply.is_none() {
                            match probed_replacement.take() {
                                Some(active) => Ok((active, false)),
                                None => owner.launch.connect_or_spawn_with_restart(&hash),
                            }
                        } else {
                            owner.launch.connect_or_spawn_with_restart(&hash)
                        };
                        if owner.stopping.load(Ordering::Acquire) {
                            if let Ok((active, _)) = connect_result {
                                active.mark_intentional_close();
                            }
                            if let Some(reply) = reply {
                                let _ =
                                    reply.send(Err(ClientError::msg("runnerd connection closed")));
                            }
                            break 'events;
                        }
                        if system_is_shutting_down() {
                            if let Ok((active, _)) = connect_result {
                                active.mark_intentional_close();
                            }
                            owner.disconnect();
                            if let Some(reply) = reply {
                                let _ =
                                    reply.send(Err(ClientError::msg("Windows is shutting down")));
                            }
                            break 'events;
                        }
                        match connect_result {
                            Ok((active, did_restart)) => {
                                let next_identity =
                                    (active.welcome.pid, active.welcome.started_at.clone());
                                let same_daemon = next_identity == prev_identity;
                                prev_identity = next_identity;
                                restarted = !same_daemon && did_restart;
                                stream = active.event_stream();
                                if restarted {
                                    if let Some(report) = active.launch_resume_report() {
                                        *owner.restart_notice.lock().unwrap() =
                                            Some(report.resumed.len());
                                        owner.emit(restart_event(report.resumed.len()));
                                        restarted = false;
                                    }
                                }
                                {
                                    let mut slot = owner.active.lock().unwrap();
                                    slot.0 = slot.0.wrapping_add(1);
                                    slot.1 = active;
                                }
                                owner.in_use.store(false, Ordering::Release);
                                owner.transport_paused.store(false, Ordering::Release);
                                owner.recovery_paused.store(false, Ordering::Release);
                                paused_for_transport = false;
                                owner.emit(ClientEvent {
                                    name: "daemon/reconnected".into(),
                                    payload: serde_json::json!({"same_daemon":same_daemon}),
                                });
                                if let Some(reply) = reply {
                                    let _ = reply.send(Ok(()));
                                }
                                break;
                            }
                            Err(error) => {
                                if system_is_shutting_down() {
                                    owner.disconnect();
                                    if let Some(reply) = reply {
                                        let _ = reply.send(Err(ClientError::msg(
                                            "Windows is shutting down",
                                        )));
                                    }
                                    break 'events;
                                }
                                log::error!(
                                    "runnerd reconnect failed: {error}; log: {}",
                                    owner.launch.paths.log_dir.join("runnerd.log").display()
                                );
                                let in_use =
                                    matches!(error, super::socket::ConnectError::InUse(_));
                                let was_in_use = owner.in_use.swap(in_use, Ordering::AcqRel);
                                let was_transport_paused =
                                    owner.transport_paused.swap(false, Ordering::AcqRel);
                                owner.recovery_paused.store(true, Ordering::Release);
                                paused_for_transport = false;
                                if reply.is_none() || in_use != was_in_use || was_transport_paused {
                                    owner.emit(ClientEvent {
                                        name: "daemon/disconnected".into(),
                                        payload: serde_json::json!({"restart_limit":true,"in_use":in_use}),
                                    });
                                }
                                if let Some(reply) = reply {
                                    let _ = reply.send(Err(ClientError::msg(error.to_string())));
                                }
                            }
                        }
                    }
                }
            })
            .map_err(|error| super::socket::ConnectError::Protocol(error.to_string()))?;
        Ok(transport)
    }
    fn active(&self) -> Arc<SocketTransport> {
        Arc::clone(&self.active.lock().unwrap().1)
    }
    pub fn connection_generation(&self) -> u64 {
        self.active.lock().unwrap().0
    }
    pub fn pinned_connection(&self) -> (u64, DaemonClient) {
        let slot = self.active.lock().unwrap();
        (
            slot.0,
            DaemonClient::new(Arc::clone(&slot.1) as Arc<dyn Transport>),
        )
    }
    fn connected(&self) -> Result<Arc<SocketTransport>, ClientError> {
        let active = self.active();
        if active.is_closed() && self.recovery_paused.load(Ordering::Acquire) {
            return Err(ClientError::msg(if self.in_use.load(Ordering::Acquire) {
                IN_USE_NOTICE
            } else if self.transport_paused.load(Ordering::Acquire) {
                TRANSPORT_LIMIT_NOTICE
            } else {
                RESTART_LIMIT_NOTICE
            }));
        }
        Ok(active)
    }
    fn emit(&self, event: ClientEvent) {
        let observer = self
            .observer
            .lock()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(observer) = observer {
            observer.event(event.clone());
        }
        let _ = self.events.send(event);
    }
    pub fn client(self: &Arc<Self>) -> DaemonClient {
        DaemonClient::new(self.clone())
    }
    pub fn disconnect(&self) {
        self.stopping.store(true, Ordering::Release);
        self.active().mark_intentional_close();
        *self.stop_signal.0.lock().unwrap() = true;
        self.stop_signal.1.notify_all();
    }
    pub fn shutdown(&self) -> Result<(), ClientError> {
        let started = Instant::now();
        if !self.stopping.swap(true, Ordering::AcqRel) {
            *self.stop_signal.0.lock().unwrap() = true;
            self.stop_signal.1.notify_all();
            self.active().shutdown(true)?;
        }
        wait_unlocked(
            &self.launch.paths.app_data_dir,
            DAEMON_STOP_TIMEOUT.saturating_sub(started.elapsed()),
        )
        .map_err(|error| ClientError::msg(format!("wait for runnerd exit: {error}")))
    }
}
impl Drop for ManagedTransport {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        *self.stop_signal.0.lock().unwrap() = true;
        self.stop_signal.1.notify_all();
    }
}
impl Transport for ManagedTransport {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        self.connected()?.call(request)
    }
    fn reconnect(&self) -> Result<(), ClientError> {
        if self.active().is_closed() {
            let _recovery = self.manual_recovery.lock().unwrap();
            if self.recovery_paused.load(Ordering::Acquire)
                && !self.stopping.load(Ordering::Acquire)
            {
                let (done, result) = mpsc::channel();
                self.resume_recovery
                    .send(done)
                    .map_err(|_| ClientError::msg("runnerd recovery stopped"))?;
                result
                    .recv()
                    .map_err(|_| ClientError::msg("runnerd recovery stopped"))??;
            }
        }
        Ok(())
    }
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        let stream = self.events.subscribe();
        let initial = self.restart_notice.lock().unwrap().map(restart_event);
        Box::new(Events { stream, initial })
    }
    fn attach(&self, id: &str) -> Result<TerminalAttachment, ClientError> {
        self.connected()?.attach(id)
    }
    fn attach_with_graphics(
        &self,
        id: &str,
        claim_graphics: bool,
        replaces_subscriber: u64,
    ) -> Result<TerminalAttachment, ClientError> {
        self.connected()?
            .attach_with_graphics(id, claim_graphics, replaces_subscriber)
    }
    fn attach_remote(
        &self,
        config: crate::remote::RemoteTerminal,
    ) -> Result<TerminalAttachment, ClientError> {
        self.connected()?.attach_remote(config)
    }
    fn input(&self, id: &str, bytes: &[u8]) -> Result<(), ClientError> {
        self.connected()?.input(id, bytes)
    }
    fn typed_input(&self, id: &str, input: InputEvent, bytes: &[u8]) -> Result<(), ClientError> {
        self.connected()?.typed_input(id, input, bytes)
    }
    fn resize(
        &self,
        id: &str,
        origin: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) {
        self.active()
            .resize(id, origin, cols, rows, cell_width, cell_height);
    }
    fn graphics_ack(&self, id: &str, ack: GraphicsAck) {
        self.active().graphics_ack(id, ack);
    }
    fn observe_terminals(&self, observer: Weak<dyn TerminalLifecycle>) {
        *self.observer.lock().unwrap() = Some(observer);
    }
}
fn restart_event(count: usize) -> ClientEvent {
    ClientEvent {
        name: "daemon/restarted".into(),
        payload: serde_json::json!({"count":count}),
    }
}
struct Events {
    stream: tokio::sync::broadcast::Receiver<ClientEvent>,
    initial: Option<ClientEvent>,
}
impl EventSubscription for Events {
    fn recv(
        &mut self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
    > {
        Box::pin(async move {
            if let Some(initial) = self.initial.take() {
                return Ok(initial);
            }
            match self.stream.recv().await {
                Ok(event) if event.name == "daemon/lagged" => Err(EventError::Lagged(1)),
                Ok(event) => Ok(event),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                    Err(EventError::Lagged(count))
                }
                Err(_) => Err(EventError::Closed),
            }
        })
    }
}
