mod channels;
mod client;
#[cfg(test)]
pub(crate) use client::TestClientDecoder;
mod direct_config;
mod direct_listener;
mod liveness;
mod machine;
mod pairing_window;
mod persistence;
pub mod store;
mod tailscale;
mod transport;
mod trust;

use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use machine::{Command, Effect, Input, Machine};
use persistence::Saved;
use runner_core::remote::{self, RemoteLogout, RemoteStatus, RemoteTrust, SLEEPING_ERROR};
use std::time::Duration;
use std::{path::PathBuf, sync::Arc};
#[cfg(test)]
use store::Secrets;
use store::{Identity, OsStore, SecretStore};
use tokio::sync::{mpsc, oneshot, watch, Mutex};
use tokio_tungstenite::tungstenite::{
    protocol::{frame::coding::CloseCode, CloseFrame},
    Message,
};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
pub(in crate::remote) struct TestGate {
    entered_tx: watch::Sender<bool>,
    release_tx: watch::Sender<bool>,
}

#[cfg(test)]
impl TestGate {
    pub(in crate::remote) fn new() -> Arc<Self> {
        let (entered_tx, _) = watch::channel(false);
        let (release_tx, _) = watch::channel(false);
        Arc::new(Self {
            entered_tx,
            release_tx,
        })
    }

    pub(in crate::remote) async fn wait(&self) {
        self.entered_tx.send_replace(true);
        let mut rx = self.release_tx.subscribe();
        let _ = rx.wait_for(|&released| released).await;
    }

    pub(in crate::remote) async fn entered(&self) {
        let mut rx = self.entered_tx.subscribe();
        let _ = rx.wait_for(|&entered| entered).await;
    }

    pub(in crate::remote) fn release(&self) {
        self.release_tx.send_replace(true);
    }
}

#[cfg(test)]
#[derive(Clone, Default)]
struct TestHooks {
    save_trust_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    hello_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    post_hello_before_install_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    pre_step_reconcile_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    delete_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    store_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    identity_save_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    poll_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    retry_before_release_wait_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    wake_refresh_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    preparation_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    reset_after_identity_save_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    reset_after_trust_save_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    reset_cleanup_gate: Arc<std::sync::Mutex<Option<Arc<TestGate>>>>,
    fail_reset_trust_save: Arc<std::sync::atomic::AtomicBool>,
    fail_reset_direct_config_save: Arc<std::sync::atomic::AtomicBool>,
    fail_reset_flag_clear: Arc<std::sync::atomic::AtomicBool>,
    last_host_sleep_outcome: Arc<std::sync::Mutex<Option<Option<liveness::CloseOutcome>>>>,
    tailscale_disconnected_override: bool,
    tailscale_provider: Option<Arc<dyn tailscale::TailscaleProvider>>,
    loopback_tailscale: Option<(String, Arc<std::sync::atomic::AtomicBool>)>,
    fresh_profile_before_db: bool,
    fail_tailscale_grant_save: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(test)]
impl TestHooks {
    fn take(slot: &std::sync::Mutex<Option<Arc<TestGate>>>) -> Option<Arc<TestGate>> {
        slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

pub(in crate::remote) struct CloseRequest {
    pub(in crate::remote) frame: CloseFrame,
    pub(in crate::remote) deadline: tokio::time::Instant,
    pub(in crate::remote) sleep_gen: Option<u64>,
    pub(in crate::remote) on_done: Option<Box<dyn FnOnce(liveness::CloseOutcome) + Send>>,
}

pub(in crate::remote) struct DoneGuard {
    done_tx: watch::Sender<Option<liveness::CloseOutcome>>,
}

impl DoneGuard {
    pub(in crate::remote) fn new(done_tx: watch::Sender<Option<liveness::CloseOutcome>>) -> Self {
        Self { done_tx }
    }

    pub(in crate::remote) fn finish(&self, outcome: liveness::CloseOutcome) {
        self.done_tx.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(outcome);
                true
            } else {
                false
            }
        });
    }
}

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.finish(liveness::CloseOutcome::AlreadyClosed);
    }
}

struct WriterCloseInner {
    close_tx: std::sync::Mutex<Option<oneshot::Sender<CloseRequest>>>,
    sleep_gen: std::sync::atomic::AtomicU64,
    abort: tokio::task::AbortHandle,
    done_tx: watch::Sender<Option<liveness::CloseOutcome>>,
}

#[derive(Clone)]
pub(in crate::remote) struct WriterCloseHandle {
    inner: Arc<WriterCloseInner>,
}

impl WriterCloseHandle {
    pub(in crate::remote) fn new(
        close_tx: oneshot::Sender<CloseRequest>,
        abort: tokio::task::AbortHandle,
        done_tx: watch::Sender<Option<liveness::CloseOutcome>>,
    ) -> Self {
        Self {
            inner: Arc::new(WriterCloseInner {
                close_tx: std::sync::Mutex::new(Some(close_tx)),
                sleep_gen: std::sync::atomic::AtomicU64::new(0),
                abort,
                done_tx,
            }),
        }
    }

    pub(in crate::remote) fn sleep_gen(&self) -> u64 {
        self.inner
            .sleep_gen
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::remote) fn is_sleep_closed(&self) -> bool {
        self.sleep_gen() > 0
    }

    pub(in crate::remote) fn outcome(&self) -> Option<liveness::CloseOutcome> {
        *self.inner.done_tx.borrow()
    }

    pub(in crate::remote) fn trigger_close(
        &self,
        sleep_gen: Option<u64>,
        code: CloseCode,
        deadline: tokio::time::Instant,
        on_done: Option<Box<dyn FnOnce(liveness::CloseOutcome) + Send>>,
    ) {
        if let Some(g) = sleep_gen {
            self.inner
                .sleep_gen
                .fetch_max(g, std::sync::atomic::Ordering::AcqRel);
        }
        let tx = self
            .inner
            .close_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(tx) = tx {
            let req = CloseRequest {
                frame: CloseFrame {
                    code,
                    reason: "".into(),
                },
                deadline,
                sleep_gen,
                on_done,
            };
            if let Err(req) = tx.send(req) {
                let outcome = self
                    .inner
                    .done_tx
                    .borrow()
                    .unwrap_or(liveness::CloseOutcome::AlreadyClosed);
                self.inner.done_tx.send_if_modified(|slot| {
                    if slot.is_none() {
                        *slot = Some(outcome);
                        true
                    } else {
                        false
                    }
                });
                if let Some(on_done) = req.on_done {
                    on_done(outcome);
                }
            }
        } else if let Some(on_done) = on_done {
            if let Some(outcome) = *self.inner.done_tx.borrow() {
                on_done(outcome);
            }
        }
    }

    pub(in crate::remote) fn abort_timeout(&self) -> liveness::CloseOutcome {
        let mut outcome = liveness::CloseOutcome::TimedOut;
        self.inner.done_tx.send_if_modified(|slot| {
            if let Some(existing) = *slot {
                outcome = existing;
                false
            } else {
                *slot = Some(liveness::CloseOutcome::TimedOut);
                true
            }
        });
        if outcome == liveness::CloseOutcome::TimedOut {
            self.inner.abort.abort();
        }
        outcome
    }

    pub(in crate::remote) async fn wait_done(
        &self,
        deadline: tokio::time::Instant,
    ) -> liveness::CloseOutcome {
        let mut rx = self.inner.done_tx.subscribe();
        if let Some(outcome) = *rx.borrow_and_update() {
            return outcome;
        }
        match tokio::time::timeout_at(deadline, rx.wait_for(|v| v.is_some())).await {
            Ok(Ok(guard)) => guard.unwrap_or(liveness::CloseOutcome::AlreadyClosed),
            Ok(Err(_)) => liveness::CloseOutcome::AlreadyClosed,
            Err(_) => self.abort_timeout(),
        }
    }
}

struct HostGateState {
    active_close: Option<WriterCloseHandle>,
    sleep_requested: Option<(u64, tokio::time::Instant)>,
    dialing: bool,
    last_sleep_outcome: Option<(u64, Option<liveness::CloseOutcome>)>,
}

struct HostSleepGate {
    state: std::sync::Mutex<HostGateState>,
    parked_tx: watch::Sender<u64>,
}

struct HostSleepSnapshot {
    active_close: Option<WriterCloseHandle>,
    dialing: bool,
    parked_rx: watch::Receiver<u64>,
}

struct DialGuard<'a> {
    gate: &'a HostSleepGate,
    disarmed: bool,
}

impl<'a> DialGuard<'a> {
    fn finish_install(
        mut self,
        admitted_sleep_gen: u64,
        handle: WriterCloseHandle,
        power_rx: &watch::Receiver<liveness::PowerSnapshot>,
        wake_released_rx: &watch::Receiver<u64>,
    ) -> Result<(), (Self, u64, tokio::time::Instant)> {
        let mut state = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((req_gen, deadline)) = state
            .sleep_requested
            .filter(|(req_gen, _)| *req_gen > admitted_sleep_gen)
        {
            state.active_close = Some(handle);
            drop(state);
            return Err((self, req_gen, deadline));
        }
        let snap = *power_rx.borrow();
        if snap.sleeping
            || snap.last_sleep_gen > admitted_sleep_gen
            || *wake_released_rx.borrow() < snap.generation
        {
            state.active_close = Some(handle);
            drop(state);
            return Err((self, snap.last_sleep_gen, snap.close_deadline()));
        }
        state.dialing = false;
        state.active_close = Some(handle);
        self.disarmed = true;
        Ok(())
    }

    fn finish_park(
        mut self,
        completed_sleep_gen: Option<u64>,
        park_gen: u64,
        outcome: Option<liveness::CloseOutcome>,
        clear_active: bool,
    ) {
        self.disarmed = true;
        {
            let mut state = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
            if clear_active {
                state.active_close = None;
                if let Some(g) = completed_sleep_gen {
                    if state
                        .sleep_requested
                        .is_some_and(|(req_gen, _)| req_gen <= g)
                    {
                        state.sleep_requested = None;
                    }
                }
            }
            state.dialing = false;
            if outcome.is_some()
                || state
                    .last_sleep_outcome
                    .is_none_or(|(prev_gen, _)| park_gen > prev_gen)
            {
                state.last_sleep_outcome = Some((park_gen, outcome));
            }
        }
        self.gate.mark_parked(park_gen);
    }
}

impl Drop for DialGuard<'_> {
    fn drop(&mut self) {
        if !self.disarmed {
            let mut state = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
            state.dialing = false;
        }
    }
}

impl HostSleepGate {
    fn new() -> Arc<Self> {
        let (parked_tx, _) = watch::channel(0u64);
        Arc::new(Self {
            state: std::sync::Mutex::new(HostGateState {
                active_close: None,
                sleep_requested: None,
                dialing: false,
                last_sleep_outcome: None,
            }),
            parked_tx,
        })
    }

    fn try_begin_dial(
        &self,
        power_rx: &watch::Receiver<liveness::PowerSnapshot>,
        wake_released_rx: &watch::Receiver<u64>,
        applied_sleep_gen: u64,
    ) -> Option<(DialGuard<'_>, u64, u64)> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let snap = *power_rx.borrow();
        if snap.sleeping
            || snap.last_sleep_gen > applied_sleep_gen
            || *wake_released_rx.borrow() < snap.generation
        {
            return None;
        }
        state.dialing = true;
        Some((
            DialGuard {
                gate: self,
                disarmed: false,
            },
            snap.generation,
            snap.last_sleep_gen,
        ))
    }

    #[cfg(test)]
    fn install_active_for_test(&self, handle: WriterCloseHandle) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active_close = Some(handle);
    }

    fn clear_active(
        &self,
        completed_sleep_gen: Option<u64>,
        outcome: Option<liveness::CloseOutcome>,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active_close = None;
        if let Some(g) = completed_sleep_gen {
            if state
                .sleep_requested
                .is_some_and(|(req_gen, _)| req_gen <= g)
            {
                state.sleep_requested = None;
            }
            if let Some(close_outcome) = outcome {
                if state.last_sleep_outcome.is_none_or(|(prev_gen, prev)| {
                    g > prev_gen || (g == prev_gen && prev.is_none())
                }) {
                    state.last_sleep_outcome = Some((g, Some(close_outcome)));
                }
            }
        }
    }

    fn mark_parked(&self, generation: u64) {
        self.parked_tx.send_if_modified(|parked| {
            if generation > *parked {
                *parked = generation;
                true
            } else {
                false
            }
        });
    }

    fn begin_sleep(&self, generation: u64, deadline: tokio::time::Instant) -> HostSleepSnapshot {
        let (active_close, dialing) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.sleep_requested = Some((generation, deadline));
            (state.active_close.clone(), state.dialing)
        };
        if let Some(handle) = &active_close {
            handle.trigger_close(Some(generation), CloseCode::Away, deadline, None);
        }
        HostSleepSnapshot {
            active_close,
            dialing,
            parked_rx: self.parked_tx.subscribe(),
        }
    }

    async fn wait_parked(
        &self,
        mut snapshot: HostSleepSnapshot,
        generation: u64,
        deadline: tokio::time::Instant,
    ) -> Option<liveness::CloseOutcome> {
        let mut outcome = None;
        if let Some(handle) = snapshot.active_close {
            let close_outcome = handle.wait_done(deadline).await;
            if close_outcome == liveness::CloseOutcome::TimedOut {
                log::warn!("remote: host relay close timed out on sleep (gen={generation})");
            }
            outcome = Some(close_outcome);
        }
        if snapshot.dialing {
            let timed_out = tokio::time::timeout_at(
                deadline,
                snapshot.parked_rx.wait_for(|&parked| parked >= generation),
            )
            .await
            .is_err();
            if timed_out {
                let late_handle = {
                    let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.active_close.clone()
                };
                if let Some(handle) = late_handle {
                    outcome = Some(handle.abort_timeout());
                } else if outcome.is_none() {
                    outcome = Some(liveness::CloseOutcome::TimedOut);
                }
                log::warn!("remote: host dial park timed out on sleep (gen={generation})");
            }
        }
        if outcome.is_none() {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((gen_recorded, recorded_outcome)) = state.last_sleep_outcome {
                if gen_recorded >= generation {
                    outcome = recorded_outcome;
                }
            }
        }
        outcome
    }
}

pub(in crate::remote) struct ResetGate {
    blocked: std::sync::atomic::AtomicBool,
    startup_verified: std::sync::atomic::AtomicBool,
}

impl ResetGate {
    pub(in crate::remote) fn new() -> Arc<Self> {
        Arc::new(Self {
            blocked: std::sync::atomic::AtomicBool::new(false),
            startup_verified: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(in crate::remote) fn is_blocked(&self) -> bool {
        self.blocked.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::remote) fn set_blocked(&self, blocked: bool) {
        self.blocked
            .store(blocked, std::sync::atomic::Ordering::Release);
    }

    pub(in crate::remote) fn is_startup_verified(&self) -> bool {
        self.startup_verified
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::remote) fn mark_startup_verified(&self) {
        self.startup_verified
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

pub(in crate::remote) struct ClientIdentityRequest {
    pub(in crate::remote) deadline: tokio::time::Instant,
    pub(in crate::remote) reply: oneshot::Sender<Option<(remote::HostKey, u64)>>,
}

#[derive(Clone)]
pub(in crate::remote) struct ClientIdentityRequester {
    tx: mpsc::Sender<ClientIdentityRequest>,
    actor_ready: Arc<std::sync::atomic::AtomicBool>,
    reset_gate: Arc<ResetGate>,
    identity_generation: Arc<std::sync::atomic::AtomicU64>,
}

impl ClientIdentityRequester {
    pub(in crate::remote) fn new(
        tx: mpsc::Sender<ClientIdentityRequest>,
        actor_ready: Arc<std::sync::atomic::AtomicBool>,
        reset_gate: Arc<ResetGate>,
        identity_generation: Arc<std::sync::atomic::AtomicU64>,
    ) -> Self {
        Self {
            tx,
            actor_ready,
            reset_gate,
            identity_generation,
        }
    }

    pub(in crate::remote) fn is_generation_current(&self, identity_generation: u64) -> bool {
        !self.reset_gate.is_blocked()
            && self
                .identity_generation
                .load(std::sync::atomic::Ordering::Acquire)
                == identity_generation
    }

    pub(in crate::remote) async fn request(
        &self,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Option<(remote::HostKey, u64)> {
        if cancel.is_cancelled()
            || !self.actor_ready.load(std::sync::atomic::Ordering::Acquire)
            || self.reset_gate.is_blocked()
        {
            return None;
        }
        let deadline = tokio::time::Instant::now() + timeout;
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .try_send(ClientIdentityRequest { deadline, reply })
            .is_err()
        {
            return None;
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            res = tokio::time::timeout_at(deadline, rx) => res.ok().and_then(Result::ok).flatten(),
        }
    }
}

const CLIENT_IDENTITY_QUEUE_CAPACITY: usize = 8;

pub(in crate::remote) fn emit_device_matches_changed(
    events: &crate::events::EventChannel,
    match_revision: &std::sync::atomic::AtomicU64,
) -> u64 {
    let revision = match_revision.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    events.emit(
        remote::REMOTE_DEVICE_MATCHES_CHANGED_EVENT,
        &serde_json::json!({ "revision": revision }),
    );
    revision
}

struct Envelope {
    command: Command,
    reply: oneshot::Sender<Result<Reply, String>>,
}
struct Inbox {
    commands: Mutex<mpsc::Receiver<Envelope>>,
    identity_requests: Mutex<mpsc::Receiver<ClientIdentityRequest>>,
    actor_ready: Arc<std::sync::atomic::AtomicBool>,
    actor_ready_tx: watch::Sender<bool>,
    reset_gate: Arc<ResetGate>,
    identity_generation: Arc<std::sync::atomic::AtomicU64>,
    match_revision: Arc<std::sync::atomic::AtomicU64>,
    client: std::sync::OnceLock<client::Client>,
    watcher: Mutex<liveness::Watcher>,
    trust_writes: Arc<channels::TrustWrites>,
    pairing_window: pairing_window::PairingWindow,
    companion: Arc<std::sync::OnceLock<Arc<dyn crate::companion::core::Core>>>,
    route_usage_recorder: Arc<std::sync::OnceLock<channels::RouteUsageRecorder>>,
    direct_listener: direct_listener::DirectListenerHandle,
    direct_accepted: Mutex<mpsc::Receiver<direct_listener::AcceptedDirect>>,
    tailscale_provider: Arc<dyn tailscale::TailscaleProvider>,
    fresh_profile_before_db: std::sync::atomic::AtomicBool,
    priority_tx: watch::Sender<Vec<remote::RouteKind>>,
    signal: Arc<liveness::Signal>,
    host_gate: Arc<HostSleepGate>,
    wake_released_rx: watch::Receiver<u64>,
    test_host_name: Option<String>,
    #[cfg(any(test, feature = "test-support"))]
    test_features: Option<Vec<&'static str>>,
    #[cfg(test)]
    hooks: TestHooks,
}
pub enum Reply {
    Status(Box<RemoteStatus>),
    Logout(RemoteLogout),
    Trust(RemoteTrust),
    Revoke(remote::RemoteRevokeResult),
    PairingWindowOpen(remote::PairingWindowOpen),
    TailscaleProbe(Box<remote::TailscaleAdmissionProbe>),
    TailscaleAdmissionSet(Box<remote::TailscaleAdmissionSetResult>),
}
#[derive(Clone)]
pub struct RemoteHandle {
    client: Option<client::Client>,
    companion: Arc<std::sync::OnceLock<Arc<dyn crate::companion::core::Core>>>,
    route_usage_recorder: Arc<std::sync::OnceLock<channels::RouteUsageRecorder>>,
    pairing_window: pairing_window::PairingWindow,
    tx: mpsc::Sender<Envelope>,
    status: watch::Receiver<RemoteStatus>,
    trust: watch::Receiver<RemoteTrust>,
    cancel: CancellationToken,
    stopped: watch::Receiver<bool>,
    reset_gate: Arc<ResetGate>,
    trust_writes: Arc<channels::TrustWrites>,
    match_revision: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    restarts: watch::Receiver<u32>,
    #[cfg(test)]
    signal: Arc<liveness::Signal>,
    #[cfg(test)]
    wake_released: watch::Receiver<u64>,
    #[cfg(test)]
    http: transport::HttpClient,
    #[cfg(test)]
    hooks: TestHooks,
    #[cfg(test)]
    host_gate: Arc<HostSleepGate>,
    #[cfg(test)]
    direct_listener: Option<direct_listener::DirectListenerHandle>,
    #[cfg(test)]
    identity_req_tx: mpsc::Sender<ClientIdentityRequest>,
    #[cfg(test)]
    actor_ready: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    actor_ready_rx: watch::Receiver<bool>,
}
impl Default for RemoteHandle {
    fn default() -> Self {
        let (tx, _) = mpsc::channel(16);
        let (_, status) = watch::channel(RemoteStatus::default());
        let (_, stopped) = watch::channel(true);
        #[cfg(test)]
        let (identity_req_tx, _) = mpsc::channel(CLIENT_IDENTITY_QUEUE_CAPACITY);
        Self {
            client: None,
            companion: Default::default(),
            route_usage_recorder: Default::default(),
            pairing_window: pairing_window::PairingWindow::new(),
            tx,
            status,
            trust: watch::channel(RemoteTrust::default()).1,
            cancel: CancellationToken::new(),
            stopped,
            reset_gate: ResetGate::new(),
            trust_writes: Arc::new(channels::TrustWrites::default()),
            match_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            #[cfg(test)]
            restarts: watch::channel(0).1,
            #[cfg(test)]
            signal: Default::default(),
            #[cfg(test)]
            wake_released: watch::channel(0).1,
            #[cfg(test)]
            http: transport::HttpClient::new(),
            #[cfg(test)]
            hooks: TestHooks::default(),
            #[cfg(test)]
            host_gate: HostSleepGate::new(),
            #[cfg(test)]
            direct_listener: None,
            #[cfg(test)]
            identity_req_tx,
            #[cfg(test)]
            actor_ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(test)]
            actor_ready_rx: watch::channel(false).1,
        }
    }
}
impl RemoteHandle {
    fn client(&self) -> Result<&client::Client, String> {
        self.client
            .as_ref()
            .ok_or_else(|| "Remote client is unavailable".into())
    }
    pub async fn computers(&self) -> Result<Vec<remote::Computer>, String> {
        self.client()?.computers().await
    }
    pub async fn pair(&self, computer: String, pin: remote::Secret) -> Result<(), String> {
        self.client()?.pair(computer, pin).await
    }
    pub async fn pair_link(&self, link: remote::Secret) -> Result<remote::Computer, String> {
        self.client()?.pair_link(link).await
    }
    pub async fn forget(&self, computer: String) -> Result<(), String> {
        self.client()?.forget(computer).await
    }
    pub async fn overview(
        &self,
        computer: String,
        owner: Option<u64>,
    ) -> Result<runner_core::companion::Overview, String> {
        self.client()?.overview_for(computer, owner).await
    }
    pub async fn companion_request(
        &self,
        computer: String,
        request: runner_core::companion::ClientMessage,
    ) -> runner_core::protocol::ClientResult<runner_core::remote::RemoteResult> {
        self.client()
            .map_err(runner_core::protocol::ClientError::remote_unsent)?
            .request(computer, request)
            .await
    }
    pub async fn follow(&self, computer: String, owner: u64, follow: bool) -> Result<(), String> {
        self.client()?.follow(computer, owner, follow).await
    }
    pub async fn attach_remote(
        &self,
        config: remote::RemoteTerminal,
    ) -> Result<runner_core::protocol::terminal::TerminalAttachment, String> {
        self.client()?.attach(config).await
    }
    pub async fn remote_input(
        &self,
        computer: String,
        session: String,
        bytes: Vec<u8>,
    ) -> Result<(), String> {
        self.client()?.input(computer, session, bytes).await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn remote_resize(
        &self,
        computer: String,
        session: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> Result<(), String> {
        self.client()?
            .queue_viewport(computer, session, cols, rows, cell_width, cell_height)
            .await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn remote_viewport(
        &self,
        computer: String,
        session: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        take: bool,
    ) -> Result<(), String> {
        self.client()?
            .viewport(computer, session, cols, rows, cell_width, cell_height, take)
            .await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn remote_claim_control(
        &self,
        computer: String,
        session: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> Result<(), String> {
        self.client()?
            .claim_control(computer, session, cols, rows, cell_width, cell_height)
            .await
    }
    pub async fn remote_terminal_paste_files(
        &self,
        computer: String,
        session: String,
        files: Vec<runner_core::attachments::AttachmentSource>,
        cancel: CancellationToken,
        started_at: Option<tokio::time::Instant>,
    ) -> Result<u32, runner_core::attachments::RemoteUploadError> {
        let client = self
            .client
            .as_ref()
            .ok_or(runner_core::attachments::RemoteUploadError::Disconnected)?;
        client
            .remote_terminal_paste_files(computer, session, files, cancel, started_at)
            .await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn remote_mission_post_attachments(
        &self,
        computer: String,
        mission: String,
        to: Vec<String>,
        text: String,
        files: Vec<runner_core::attachments::AttachmentSource>,
        op_id: String,
        cancel: CancellationToken,
        started_at: Option<tokio::time::Instant>,
    ) -> Result<(), runner_core::attachments::RemoteUploadError> {
        let client = self
            .client
            .as_ref()
            .ok_or(runner_core::attachments::RemoteUploadError::Disconnected)?;
        client
            .remote_mission_post_attachments(
                computer, mission, to, text, files, op_id, cancel, started_at,
            )
            .await
    }
    pub fn remote_mission_post_cancel(&self, op_id: &str) -> bool {
        self.client
            .as_ref()
            .is_some_and(|client| client.remote_mission_post_cancel(op_id))
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn remote_mission_attachment_fetch(
        &self,
        computer: String,
        mission: String,
        event_id: String,
        index: u32,
        variant: remote::RemoteAttachmentVariant,
        op_id: String,
        cancel: CancellationToken,
    ) -> Result<remote::RemoteAttachmentFile, String> {
        self.client()?
            .remote_mission_attachment_fetch(
                computer, mission, event_id, index, variant, op_id, cancel,
            )
            .await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn remote_mission_attachment_save(
        &self,
        computer: String,
        mission: String,
        event_id: String,
        index: u32,
        dest_path: PathBuf,
        op_id: String,
        cancel: CancellationToken,
    ) -> Result<u64, String> {
        self.client()?
            .remote_mission_attachment_save(
                computer, mission, event_id, index, dest_path, op_id, cancel,
            )
            .await
    }
    pub fn remote_mission_attachment_cancel(&self, op_id: &str) -> bool {
        self.client
            .as_ref()
            .is_some_and(|client| client.remote_mission_attachment_cancel(op_id))
    }
    pub fn set_companion_core(&self, core: Arc<dyn crate::companion::core::Core>) {
        let _ = self.companion.set(core);
    }
    pub fn set_route_usage_recorder(&self, recorder: Arc<dyn Fn(remote::RouteKind) + Send + Sync>) {
        let _ = self.route_usage_recorder.set(recorder);
    }
    pub fn has_paired_computers(&self) -> bool {
        self.client
            .as_ref()
            .is_some_and(client::Client::has_paired_computers)
    }
    pub async fn set_lan(&self, enabled: bool, port: Option<u16>) -> Result<RemoteStatus, String> {
        self.status_command(Command::SetLan { enabled, port }).await
    }
    pub async fn set_tailscale(
        &self,
        enabled: bool,
        port: Option<u16>,
    ) -> Result<RemoteStatus, String> {
        self.status_command(Command::SetTailscale { enabled, port })
            .await
    }
    pub async fn tailscale_probe(&self) -> Result<remote::TailscaleAdmissionProbe, String> {
        match self.request(Command::TailscaleProbe).await? {
            Reply::TailscaleProbe(probe) => Ok(*probe),
            _ => Err("Invalid remote reply".into()),
        }
    }
    pub async fn set_tailscale_admission(
        &self,
        enable_listener: bool,
        allow_my_devices: bool,
        port: Option<u16>,
        probe_ref: Option<remote::Secret>,
    ) -> Result<remote::TailscaleAdmissionSetResult, String> {
        match self
            .request(Command::SetTailscaleAdmission {
                enable_listener,
                allow_my_devices,
                port,
                probe_ref,
            })
            .await?
        {
            Reply::TailscaleAdmissionSet(result) => Ok(*result),
            _ => Err("Invalid remote reply".into()),
        }
    }
    pub async fn disable_tailscale_admission(&self) -> Result<RemoteStatus, String> {
        self.status_command(Command::DisableTailscaleAdmission)
            .await
    }
    pub async fn tailscale_preview(
        &self,
        input: remote::Secret,
        attempt_id: u64,
    ) -> Result<remote::MagicDnsPreviewResult, String> {
        self.tailscale_preview_owned(0, input, attempt_id).await
    }
    pub(crate) async fn tailscale_preview_owned(
        &self,
        caller_id: u64,
        input: remote::Secret,
        attempt_id: u64,
    ) -> Result<remote::MagicDnsPreviewResult, String> {
        self.client()?
            .tailscale_preview(caller_id, input, attempt_id)
            .await
    }
    pub async fn tailscale_confirm(
        &self,
        review_handle: remote::Secret,
        attempt_id: u64,
    ) -> Result<remote::MagicDnsConfirmResult, String> {
        self.tailscale_confirm_owned(0, review_handle, attempt_id)
            .await
    }
    pub(crate) async fn tailscale_confirm_owned(
        &self,
        caller_id: u64,
        review_handle: remote::Secret,
        attempt_id: u64,
    ) -> Result<remote::MagicDnsConfirmResult, String> {
        self.client()?
            .tailscale_confirm(caller_id, review_handle, attempt_id)
            .await
    }
    pub fn tailscale_cancel(&self, attempt_id: u64) {
        self.tailscale_cancel_owned(0, attempt_id);
    }
    pub(crate) fn tailscale_cancel_owned(&self, caller_id: u64, attempt_id: u64) {
        if let Some(client) = &self.client {
            client.tailscale_cancel(caller_id, attempt_id);
        }
    }
    pub async fn set_route_priority(
        &self,
        order: Vec<remote::RouteKind>,
    ) -> Result<RemoteStatus, String> {
        self.status_command(Command::SetRoutePriority(order)).await
    }
    pub async fn set_computer_routes(
        &self,
        computer: String,
        policy: remote::ComputerRoutePolicy,
    ) -> Result<remote::Computer, String> {
        self.client()?.set_computer_routes(computer, policy).await
    }
    pub async fn save_computer_endpoint(
        &self,
        computer: String,
        route: remote::RouteKind,
        address: String,
        port: u16,
        attempt_id: Option<u64>,
    ) -> Result<remote::DirectEndpointSaveResult, String> {
        self.client()?
            .save_computer_endpoint(computer, route, address, port, attempt_id)
            .await
    }
    pub async fn import_computer_routes(
        &self,
        computer: String,
        fingerprint: String,
        lan: Option<remote::DirectEndpoint>,
        tailscale: Option<remote::DirectEndpoint>,
    ) -> Result<remote::Computer, String> {
        self.client()?
            .import_computer_routes(computer, fingerprint, lan, tailscale)
            .await
    }
    pub async fn test_computer_endpoint(
        &self,
        computer: String,
        route: remote::RouteKind,
        address: String,
        port: u16,
        attempt_id: Option<u64>,
    ) -> Result<remote::DirectEndpointTestResult, String> {
        self.client()?
            .test_computer_endpoint(computer, route, address, port, attempt_id)
            .await
    }
    pub async fn cancel_computer_endpoint_test(
        &self,
        computer: String,
        route: remote::RouteKind,
        attempt_id: u64,
    ) -> Result<(), String> {
        self.client()?
            .cancel_computer_endpoint_test(computer, route, attempt_id)
            .await;
        Ok(())
    }
    pub async fn retry_computer_route(
        &self,
        computer: String,
        route: remote::RouteKind,
    ) -> Result<remote::DirectEndpointTestResult, String> {
        self.client()?.retry_computer_route(computer, route).await
    }
    pub fn status(&self) -> RemoteStatus {
        self.status.borrow().clone()
    }
    pub fn trust(&self) -> RemoteTrust {
        self.trust.borrow().clone()
    }
    pub async fn set_pin(&self, pin: remote::Secret) -> Result<RemoteTrust, String> {
        trust::validate_pin(&pin.0)?;
        self.trust_command(Command::SetPin(pin)).await
    }
    pub async fn unlock_pin(&self) -> Result<RemoteTrust, String> {
        self.trust_command(Command::UnlockPin).await
    }
    pub async fn open_pairing_window(&self) -> Result<remote::PairingWindowOpen, String> {
        match self.request(Command::OpenPairingWindow).await? {
            Reply::PairingWindowOpen(opened) => Ok(opened),
            _ => Err("Invalid remote reply".into()),
        }
    }
    pub async fn close_pairing_window(&self) -> Result<RemoteStatus, String> {
        self.status_command(Command::ClosePairingWindow).await
    }
    pub async fn revoke_device_with_coverage(
        &self,
        fingerprint: String,
    ) -> Result<remote::RemoteRevokeResult, String> {
        if let Some(client) = &self.client {
            client.wipe_attachment_cache(&fingerprint);
        }
        match self.request(Command::RevokeDevice(fingerprint)).await? {
            Reply::Revoke(result) => Ok(result),
            _ => Err("Invalid remote reply".into()),
        }
    }
    pub async fn revoke_device(&self, fingerprint: String) -> Result<RemoteTrust, String> {
        self.revoke_device_with_coverage(fingerprint)
            .await
            .map(|result| result.trust)
    }
    pub async fn device_matches(&self) -> Result<remote::RemoteDeviceMatches, String> {
        let revision = self
            .match_revision
            .load(std::sync::atomic::Ordering::Acquire);
        if self.reset_gate.is_blocked() {
            return Ok(remote::RemoteDeviceMatches {
                revision,
                matches: Vec::new(),
            });
        }
        let Some((host_pub, durable_bindings)) =
            self.trust_writes.verified_durable_bindings_snapshot()
        else {
            return Ok(remote::RemoteDeviceMatches {
                revision,
                matches: Vec::new(),
            });
        };
        if durable_bindings.is_empty() {
            return Ok(remote::RemoteDeviceMatches {
                revision,
                matches: Vec::new(),
            });
        }
        let Ok(host_pub_bytes) = remote::decode_key(&host_pub) else {
            return Ok(remote::RemoteDeviceMatches {
                revision,
                matches: Vec::new(),
            });
        };
        let trust = self.trust.borrow().clone();
        let mut fingerprint_counts: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for device in &trust.devices {
            *fingerprint_counts
                .entry(device.fingerprint.as_str())
                .or_default() += 1;
        }
        let active_devices: std::collections::HashMap<&str, &remote::PairedDevice> = trust
            .devices
            .iter()
            .filter(|device| {
                fingerprint_counts
                    .get(device.fingerprint.as_str())
                    .copied()
                    .unwrap_or(0)
                    == 1
            })
            .map(|device| (device.public_key.as_str(), device))
            .collect();

        let mut incoming_by_install: std::collections::BTreeMap<[u8; 32], Vec<String>> =
            std::collections::BTreeMap::new();
        for (pairing_pub, inst_pub) in durable_bindings {
            let Some(device) = active_devices.get(pairing_pub.as_str()) else {
                continue;
            };
            let Ok(inst_bytes) = remote::decode_key(&inst_pub) else {
                continue;
            };
            if inst_bytes == host_pub_bytes {
                continue;
            }
            incoming_by_install
                .entry(inst_bytes)
                .or_default()
                .push(device.fingerprint.clone());
        }
        if incoming_by_install.is_empty() {
            return Ok(remote::RemoteDeviceMatches {
                revision,
                matches: Vec::new(),
            });
        }
        let outgoing_keys = self.client()?.local_paired_outgoing_keys().await?;
        let mut outgoing_by_pub: std::collections::BTreeMap<[u8; 32], Vec<String>> =
            std::collections::BTreeMap::new();
        for (computer_id, pub_bytes) in outgoing_keys {
            let Ok(key_arr): Result<[u8; 32], _> = pub_bytes.try_into() else {
                continue;
            };
            if key_arr == host_pub_bytes {
                continue;
            }
            outgoing_by_pub
                .entry(key_arr)
                .or_default()
                .push(computer_id);
        }
        let mut matches = Vec::new();
        for (inst_bytes, mut incoming_fps) in incoming_by_install {
            if incoming_fps.len() != 1 {
                continue;
            }
            let Some(outgoing_ids) = outgoing_by_pub.get(&inst_bytes) else {
                continue;
            };
            if outgoing_ids.len() != 1 {
                continue;
            }
            matches.push(remote::RemoteDeviceMatch {
                computer_id: outgoing_ids[0].clone(),
                device_fingerprint: incoming_fps.pop().unwrap(),
            });
        }
        matches.sort_by(|a, b| {
            a.computer_id
                .cmp(&b.computer_id)
                .then_with(|| a.device_fingerprint.cmp(&b.device_fingerprint))
        });
        Ok(remote::RemoteDeviceMatches { revision, matches })
    }
    pub async fn record_paired(
        &self,
        public_key: Vec<u8>,
        name: String,
    ) -> Result<RemoteTrust, String> {
        self.trust_command(Command::RecordPaired { public_key, name })
            .await
    }
    async fn trust_command(&self, command: Command) -> Result<RemoteTrust, String> {
        match self.request(command).await? {
            Reply::Trust(trust) => Ok(trust),
            _ => Err("Invalid remote reply".into()),
        }
    }
    pub async fn start(
        &self,
        origin: Option<String>,
        confirm_account: bool,
    ) -> Result<RemoteStatus, String> {
        self.start_owned(origin, confirm_account, None).await
    }
    pub(crate) async fn start_owned(
        &self,
        origin: Option<String>,
        confirm_account: bool,
        owner: Option<u64>,
    ) -> Result<RemoteStatus, String> {
        self.status_command(Command::Start {
            origin,
            confirm_account,
            owner,
        })
        .await
    }
    pub async fn confirm(&self, allow: bool) -> Result<RemoteStatus, String> {
        self.status_command(Command::Confirm(allow)).await
    }
    pub async fn cancel(&self) -> Result<RemoteStatus, String> {
        self.status_command(Command::Cancel).await
    }
    pub async fn pause(&self, paused: bool) -> Result<RemoteStatus, String> {
        self.status_command(Command::Pause(paused)).await
    }
    pub async fn retry(&self) -> Result<RemoteStatus, String> {
        self.status_command(Command::Retry).await
    }
    pub async fn logout(&self) -> Result<RemoteLogout, String> {
        match self.request(Command::Logout).await? {
            Reply::Logout(r) => Ok(r),
            _ => Err("Invalid remote reply".into()),
        }
    }
    pub async fn reset_identity(&self) -> Result<RemoteTrust, String> {
        let identity = Identity::generate()?;
        self.trust_command(Command::ResetIdentity(identity)).await
    }
    #[cfg(test)]
    pub(super) async fn request_client_identity(
        &self,
        timeout: Duration,
    ) -> Option<(remote::HostKey, u64)> {
        if !self.actor_ready.load(std::sync::atomic::Ordering::Acquire)
            || self.reset_gate.is_blocked()
        {
            return None;
        }
        let deadline = tokio::time::Instant::now() + timeout;
        let (reply, rx) = oneshot::channel();
        self.identity_req_tx
            .try_send(ClientIdentityRequest { deadline, reply })
            .ok()?;
        tokio::time::timeout_at(deadline, rx)
            .await
            .ok()?
            .ok()
            .flatten()
    }
    #[cfg(test)]
    pub(super) async fn wait_ready(&self) {
        let mut rx = self.actor_ready_rx.clone();
        tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|&ready| ready))
            .await
            .expect("remote actor must become ready")
            .unwrap();
    }
    #[cfg(test)]
    pub(super) fn set_fail_directory_save(&self, fail: bool) {
        if let Some(client) = &self.client {
            client.set_fail_directory_save(fail);
        }
    }
    #[cfg(test)]
    pub(in crate::remote) fn client_hooks(&self) -> &client::ClientTestHooks {
        self.client
            .as_ref()
            .expect("remote client")
            .hooks_for_test()
    }
    pub async fn shutdown(&self) {
        self.pairing_window.close();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        let client_routes = self
            .client
            .as_ref()
            .map(client::Client::snapshot_shutdown_routes);
        self.cancel.cancel();
        let client_close = async {
            if let Some(routes) = client_routes {
                client::Client::finish_shutdown_routes(routes).await;
            }
        };
        let mut stopped = self.stopped.clone();
        let host_close = tokio::time::timeout_at(deadline, async {
            while !*stopped.borrow_and_update() {
                if stopped.changed().await.is_err() {
                    break;
                }
            }
        });
        let (_, _) = tokio::join!(client_close, host_close);
    }
    pub fn owner_gone(&self, owner: u64) {
        if let Some(client) = self.client.clone() {
            tokio::spawn(async move {
                client.owner_gone(owner).await;
            });
        }
        let (reply, _) = oneshot::channel();
        let envelope = Envelope {
            command: Command::OwnerGone(owner),
            reply,
        };
        if let Err(mpsc::error::TrySendError::Full(envelope)) = self.tx.try_send(envelope) {
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let _ = tx.send(envelope).await;
            });
        }
    }
    pub fn report_window_visibility(
        &self,
        label: String,
        computer: Option<String>,
        focused: Option<String>,
        visible: Vec<String>,
    ) {
        if let Some(client) = &self.client {
            client.report_window_visibility(label, computer, focused, visible);
        }
    }
    pub fn clear_window_visibility(&self, label: &str) {
        if let Some(client) = &self.client {
            client.clear_window_visibility(label);
        }
    }
    #[cfg(test)]
    pub(crate) fn with_test_client(root: PathBuf, events: crate::events::EventChannel) -> Self {
        let mut handle = Self::default();
        let signal = Arc::new(liveness::Signal::default());
        let (_wake_tx, wake_rx) = watch::channel(0u64);
        let client = client::Client::new(
            root,
            Arc::new(store::MemoryStore::default()),
            handle.status.clone(),
            events,
            handle.cancel.child_token(),
            transport::HttpClient::new(),
            signal.subscribe_power(),
            wake_rx,
            Clock::default(),
        );
        handle.client = Some(client);
        handle
    }
    #[cfg(test)]
    pub(crate) fn desired_stream_priority(
        &self,
        computer: &str,
    ) -> Option<(Vec<String>, Vec<String>)> {
        let merged = self
            .client
            .as_ref()?
            .desired_stream_priority(computer, None, &[])?;
        Some((merged.focused, merged.visible))
    }
    async fn status_command(&self, command: Command) -> Result<RemoteStatus, String> {
        match self.request(command).await? {
            Reply::Status(s) => Ok(*s),
            _ => Err("Invalid remote reply".into()),
        }
    }
    async fn request(&self, command: Command) -> Result<Reply, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Envelope { command, reply })
            .await
            .map_err(|_| "Remote access task is unavailable")?;
        rx.await
            .map_err(|_| "Remote access task restarted; try again".to_owned())?
    }
}

/// Inspects `app_data_dir` BEFORE `db::open_pool` to check whether this profile is brand new:
/// no `runner.db` (or SQLite sidecars) and no `remote-*` files (including `.bad` and recovery
/// markers). Any read error conservatively returns `false`.
pub(crate) fn is_fresh_profile_before_db(app_data_dir: &std::path::Path) -> bool {
    for db_name in ["runner.db", "runner.db-wal", "runner.db-shm"] {
        match app_data_dir.join(db_name).try_exists() {
            Ok(false) => {}
            _ => return false,
        }
    }
    let Ok(entries) = std::fs::read_dir(app_data_dir) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("remote-") {
            return false;
        }
    }
    true
}

pub fn spawn(root: PathBuf, events: crate::events::EventChannel, isolated: bool) -> RemoteHandle {
    spawn_with_fresh_profile(root, events, isolated, false)
}

pub fn spawn_with_fresh_profile(
    root: PathBuf,
    events: crate::events::EventChannel,
    isolated: bool,
    fresh_profile_before_db: bool,
) -> RemoteHandle {
    let store: Arc<dyn SecretStore> = if isolated {
        Arc::new(store::MemoryStore::default())
    } else {
        Arc::new(OsStore::new(&root, cfg!(debug_assertions)))
    };
    spawn_with_signal_and_fresh_profile(
        root,
        store,
        events,
        Clock::default(),
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        None,
        fresh_profile_before_db,
        #[cfg(any(test, feature = "test-support"))]
        None,
        #[cfg(test)]
        TestHooks::default(),
    )
}

#[cfg(any(test, feature = "test-support"))]
pub fn spawn_loopback_for_test(
    root: PathBuf,
    events: crate::events::EventChannel,
    host_name: Option<String>,
) -> RemoteHandle {
    spawn_loopback_for_test_with_features(root, events, host_name, None)
}

#[cfg(any(test, feature = "test-support"))]
pub fn spawn_loopback_for_test_with_features(
    root: PathBuf,
    events: crate::events::EventChannel,
    host_name: Option<String>,
    features: Option<Vec<&'static str>>,
) -> RemoteHandle {
    spawn_with_signal_and_fresh_profile(
        root,
        Arc::new(store::MemoryStore::default()),
        events,
        Clock::default(),
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        host_name,
        false,
        features,
        #[cfg(test)]
        TestHooks::default(),
    )
}
#[cfg(test)]
fn spawn_with_store(
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    events: crate::events::EventChannel,
) -> RemoteHandle {
    spawn_with_clock(root, store, events, Clock::default())
}
#[cfg(test)]
fn spawn_with_clock(
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    events: crate::events::EventChannel,
    clock: Clock,
) -> RemoteHandle {
    spawn_with_http(root, store, events, clock, transport::HttpClient::new())
}
#[cfg(test)]
fn spawn_with_http(
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    events: crate::events::EventChannel,
    clock: Clock,
    http: transport::HttpClient,
) -> RemoteHandle {
    spawn_with_signal(
        root,
        store,
        events,
        clock,
        http,
        Arc::new(liveness::Signal::default()),
        TestHooks::default(),
    )
}

#[cfg(test)]
fn spawn_with_signal(
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    events: crate::events::EventChannel,
    clock: Clock,
    http: transport::HttpClient,
    signal: Arc<liveness::Signal>,
    hooks: TestHooks,
) -> RemoteHandle {
    let fresh = hooks.fresh_profile_before_db;
    spawn_with_signal_and_fresh_profile(
        root, store, events, clock, http, signal, false, None, fresh, None, hooks,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn spawn_with_signal_and_options(
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    events: crate::events::EventChannel,
    clock: Clock,
    http: transport::HttpClient,
    signal: Arc<liveness::Signal>,
    loopback_lan: bool,
    test_host_name: Option<String>,
    test_features: Option<Vec<&'static str>>,
    hooks: TestHooks,
) -> RemoteHandle {
    let fresh = hooks.fresh_profile_before_db;
    spawn_with_signal_and_fresh_profile(
        root,
        store,
        events,
        clock,
        http,
        signal,
        loopback_lan,
        test_host_name,
        fresh,
        test_features,
        hooks,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_with_signal_and_fresh_profile(
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    events: crate::events::EventChannel,
    clock: Clock,
    http: transport::HttpClient,
    signal: Arc<liveness::Signal>,
    loopback_lan: bool,
    test_host_name: Option<String>,
    fresh_profile_before_db: bool,
    #[cfg(any(test, feature = "test-support"))] test_features: Option<Vec<&'static str>>,
    #[cfg(test)] hooks: TestHooks,
) -> RemoteHandle {
    let (tx, rx) = mpsc::channel(16);
    let (identity_req_tx, identity_req_rx) = mpsc::channel(CLIENT_IDENTITY_QUEUE_CAPACITY);
    let actor_ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (actor_ready_tx, actor_ready_rx) = watch::channel(false);
    #[cfg(not(test))]
    let _ = actor_ready_rx;
    let reset_gate = ResetGate::new();
    let match_revision = Arc::new(std::sync::atomic::AtomicU64::new(0));
    // Register the OS/liveness watcher before reading the initial power snapshot or exposing the
    // shared HTTP client so startup-in-DarkWake and early proxy/power signals are never lost.
    let watcher = liveness::Watcher::new_with_signal(signal.clone(), clock.native_watch());
    let mut coord_power_rx = signal.subscribe_power();
    let initial_power = *coord_power_rx.borrow_and_update();
    let initial_released = if initial_power.sleeping {
        0
    } else {
        initial_power.generation
    };
    let (wake_released_tx, wake_released_rx) = watch::channel(initial_released);
    let initial_direct = direct_config::DirectConfig::peek(&root);
    let (priority_tx, priority_rx) = watch::channel(initial_direct.route_priority.clone());
    let initial_status = Saved::peek(&root)
        .map(|saved| RemoteStatus {
            state: if let Some(reason) = saved.stopped {
                remote::RemoteState::Stopped { reason }
            } else if saved.paused {
                remote::RemoteState::Paused
            } else if initial_power.sleeping {
                remote::RemoteState::Reconnecting {
                    attempt: 0,
                    next_retry_at: clock.now(),
                }
            } else {
                remote::RemoteState::Connecting { attempt: 0 }
            },
            origin: saved.origin,
            account: Some(saved.account),
            host_name: Some(saved.host_name),
            host_id: Some(saved.host_id),
            fingerprint: Some(saved.fingerprint),
            last_error: None,
            pairing_window: remote::PairingWindowStatus::Closed,
            lan: remote::LanListenerStatus::Off,
            tailscale: remote::TailscaleListenerStatus::Off,
            tailscale_admission: remote::TailscaleAdmissionStatus {
                first_use_suggestion: initial_direct.tailscale_first_use_suggestion,
                ..Default::default()
            },
            direct_port: initial_direct.direct_port,
            route_priority: initial_direct.route_priority.clone(),
        })
        .unwrap_or_else(|| RemoteStatus {
            host_name: test_host_name.clone(),
            tailscale_admission: remote::TailscaleAdmissionStatus {
                first_use_suggestion: initial_direct.tailscale_first_use_suggestion,
                ..Default::default()
            },
            direct_port: initial_direct.direct_port,
            route_priority: initial_direct.route_priority.clone(),
            ..RemoteStatus::default()
        });
    let (status_tx, status) = watch::channel(initial_status);
    let (trust_tx, trust) = watch::channel(RemoteTrust::default());
    let status_tx = Snapshots {
        status: status_tx,
        trust: trust_tx,
        match_revision: match_revision.clone(),
    };
    let companion = Arc::new(std::sync::OnceLock::new());
    let route_usage_recorder = Arc::new(std::sync::OnceLock::new());
    let window_clock = clock.clone();
    let pairing_window =
        pairing_window::PairingWindow::with_now(Arc::new(move || window_clock.now()));
    let host_gate = HostSleepGate::new();
    let direct_sleep_gate = direct_listener::DirectSleepGate::new();
    let cancel = CancellationToken::new();
    let (direct_listener_handle, direct_accepted_rx) = {
        #[cfg(test)]
        let loopback_ts = hooks.loopback_tailscale.clone();
        #[cfg(not(test))]
        let loopback_ts: Option<(String, Arc<std::sync::atomic::AtomicBool>)> = None;

        #[cfg(test)]
        if let Some((magic_dns, verified_flag)) = loopback_ts {
            let lan_provider: Arc<
                dyn Fn() -> Result<Vec<direct_listener::InterfaceCandidate>, String> + Send + Sync,
            > = if loopback_lan {
                Arc::new(|| {
                    Ok(vec![direct_listener::InterfaceCandidate {
                        interface: "lo0".into(),
                        ipv4: std::net::Ipv4Addr::LOCALHOST,
                    }])
                })
            } else {
                Arc::new(|| Ok(Vec::new()))
            };
            let ts_ip = if loopback_lan {
                std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
            } else {
                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
            };
            let verified_for_check = verified_flag.clone();
            direct_listener::spawn_with_providers_and_binder(
                direct_listener::ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: false,
                    port: initial_direct.direct_port,
                },
                signal.clone(),
                wake_released_rx.clone(),
                direct_sleep_gate.clone(),
                cancel.clone(),
                lan_provider,
                Arc::new(move || {
                    Ok(vec![direct_listener::TailscaleCandidate {
                        interface: "utun9".into(),
                        ip: ts_ip,
                        if_index: Some(9),
                    }])
                }),
                Arc::new(move || {
                    let dns = magic_dns.clone();
                    Box::pin(async move {
                        direct_listener::TailscaleCliProbe::Running {
                            magic_dns: Some(dns),
                            ips: vec![ts_ip],
                        }
                    })
                }),
                Arc::new(move |addr, _iface| {
                    let std_listener = std::net::TcpListener::bind(addr)?;
                    std_listener.set_nonblocking(true)?;
                    let listener = tokio::net::TcpListener::from_std(std_listener)?;
                    Ok((
                        listener,
                        verified_flag.load(std::sync::atomic::Ordering::Acquire),
                    ))
                }),
                Some(Arc::new(move |_ip, _iface| {
                    verified_for_check.load(std::sync::atomic::Ordering::Acquire)
                })),
                Some((
                    std::net::IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 10)),
                    std::net::IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 20)),
                )),
            )
        } else if loopback_lan {
            direct_listener::spawn_with_providers(
                direct_listener::ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: false,
                    port: initial_direct.direct_port,
                },
                signal.clone(),
                wake_released_rx.clone(),
                direct_sleep_gate.clone(),
                cancel.clone(),
                Arc::new(|| {
                    Ok(vec![direct_listener::InterfaceCandidate {
                        interface: "lo0".into(),
                        ipv4: std::net::Ipv4Addr::LOCALHOST,
                    }])
                }),
                Arc::new(|| Ok(Vec::new())),
                Arc::new(|| Box::pin(async { direct_listener::TailscaleCliProbe::NotInstalled })),
            )
        } else if hooks.tailscale_disconnected_override {
            direct_listener::spawn_with_providers(
                direct_listener::ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: false,
                    port: initial_direct.direct_port,
                },
                signal.clone(),
                wake_released_rx.clone(),
                direct_sleep_gate.clone(),
                cancel.clone(),
                Arc::new(|| Ok(Vec::new())),
                Arc::new(|| Ok(Vec::new())),
                Arc::new(|| Box::pin(async { direct_listener::TailscaleCliProbe::Disconnected })),
            )
        } else {
            direct_listener::spawn(
                direct_listener::ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: false,
                    port: initial_direct.direct_port,
                },
                signal.clone(),
                wake_released_rx.clone(),
                direct_sleep_gate.clone(),
                cancel.clone(),
            )
        }
        #[cfg(not(test))]
        {
            let _ = loopback_ts;
            if loopback_lan {
                direct_listener::spawn_with_providers(
                    direct_listener::ListenerTarget {
                        lan_enabled: false,
                        tailscale_enabled: false,
                        port: initial_direct.direct_port,
                    },
                    signal.clone(),
                    wake_released_rx.clone(),
                    direct_sleep_gate.clone(),
                    cancel.clone(),
                    Arc::new(|| {
                        Ok(vec![direct_listener::InterfaceCandidate {
                            interface: "lo0".into(),
                            ipv4: std::net::Ipv4Addr::LOCALHOST,
                        }])
                    }),
                    Arc::new(|| Ok(Vec::new())),
                    Arc::new(|| {
                        Box::pin(async { direct_listener::TailscaleCliProbe::NotInstalled })
                    }),
                )
            } else {
                direct_listener::spawn(
                    direct_listener::ListenerTarget {
                        lan_enabled: false,
                        tailscale_enabled: false,
                        port: initial_direct.direct_port,
                    },
                    signal.clone(),
                    wake_released_rx.clone(),
                    direct_sleep_gate.clone(),
                    cancel.clone(),
                )
            }
        }
    };
    #[cfg(test)]
    let handle_direct_listener = Some(direct_listener_handle.clone());
    #[cfg(test)]
    let tailscale_provider: Arc<dyn tailscale::TailscaleProvider> = hooks
        .tailscale_provider
        .clone()
        .unwrap_or_else(tailscale::system_tailscale_provider);
    #[cfg(not(test))]
    let tailscale_provider: Arc<dyn tailscale::TailscaleProvider> =
        tailscale::system_tailscale_provider();
    let identity_generation = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let trust_writes = Arc::new(channels::TrustWrites::default());
    trust_writes
        .set_tailscale_binding_generation(direct_listener_handle.tailscale_binding_generation());
    let rx = Arc::new(Inbox {
        companion: companion.clone(),
        route_usage_recorder: route_usage_recorder.clone(),
        commands: Mutex::new(rx),
        identity_requests: Mutex::new(identity_req_rx),
        actor_ready: actor_ready.clone(),
        actor_ready_tx,
        reset_gate: reset_gate.clone(),
        identity_generation: identity_generation.clone(),
        match_revision: match_revision.clone(),
        client: std::sync::OnceLock::new(),
        watcher: Mutex::new(watcher),
        trust_writes: trust_writes.clone(),
        pairing_window: pairing_window.clone(),
        direct_listener: direct_listener_handle,
        direct_accepted: Mutex::new(direct_accepted_rx),
        tailscale_provider: tailscale_provider.clone(),
        fresh_profile_before_db: std::sync::atomic::AtomicBool::new(fresh_profile_before_db),
        priority_tx,
        signal: signal.clone(),
        host_gate: host_gate.clone(),
        wake_released_rx: wake_released_rx.clone(),
        test_host_name,
        #[cfg(any(test, feature = "test-support"))]
        test_features,
        #[cfg(test)]
        hooks: hooks.clone(),
    });
    let stop = cancel.clone();
    let (stopped_tx, stopped) = watch::channel(false);
    #[cfg(test)]
    let (restart_tx, restarts) = watch::channel(0);
    let client_root = root.clone();
    let client_store = store.clone();
    let client_events = events.clone();
    let worker_http = http.clone();
    let client_http = http.clone();
    let identity_requester = ClientIdentityRequester::new(
        identity_req_tx.clone(),
        actor_ready.clone(),
        reset_gate.clone(),
        identity_generation.clone(),
    );
    let client = client::Client::new_with_routes_and_reset_gate(
        client_root,
        client_store,
        reset_gate.clone(),
        Some(identity_requester),
        match_revision.clone(),
        status.clone(),
        trust.clone(),
        priority_rx,
        signal.subscribe_network(),
        route_usage_recorder.clone(),
        client_events,
        cancel.clone(),
        client_http,
        signal.subscribe_power(),
        wake_released_rx.clone(),
        clock.clone(),
    );
    client.set_tailscale_provider(tailscale_provider);
    let _ = rx.client.set(client.clone());
    let coord_signal = signal.clone();
    let coord_http = http.clone();
    let coord_host_gate = host_gate.clone();
    let coord_direct_gate = direct_sleep_gate.clone();
    let coord_client = client.clone();
    let coord_cancel = cancel.clone();
    #[cfg(test)]
    let coord_hooks = hooks.clone();
    tokio::spawn(async move {
        power_coordinator(
            coord_signal,
            coord_power_rx,
            initial_power,
            wake_released_tx,
            coord_http,
            coord_host_gate,
            coord_direct_gate,
            coord_client,
            coord_cancel,
            #[cfg(test)]
            coord_hooks,
        )
        .await;
    });
    let supervisor_signal = signal.clone();
    tokio::spawn(async move {
        let mut attempt = 0;
        loop {
            let mut task = tokio::spawn(run(
                root.clone(),
                store.clone(),
                events.clone(),
                status_tx.clone(),
                rx.clone(),
                stop.clone(),
                clock.clone(),
                worker_http.clone(),
            ));
            let result = tokio::select! {
                result = &mut task => Some(result),
                _ = stop.cancelled() => {
                    if tokio::time::timeout(std::time::Duration::from_secs(2), &mut task).await.is_err() { task.abort(); }
                    None
                }
            };
            let error = match result {
                Some(Ok(Ok(()))) | None => break,
                Some(Ok(Err(error))) => remote::redact(&error),
                Some(Err(error)) => remote::redact(&format!("Remote worker failed: {error}")),
            };
            log::error!(
                "remote task ended unexpectedly: {error}; restarting independently of sessions"
            );
            if !supervisor_signal.is_sleeping() {
                worker_http.refresh();
            }
            let mut status = status_tx.status.borrow().clone();
            let _ = rx
                .direct_listener
                .configure(direct_listener::ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: false,
                    port: status.direct_port,
                })
                .await;
            status.lan = remote::LanListenerStatus::Off;
            status.tailscale = remote::TailscaleListenerStatus::Off;
            status.last_error = Some(error.clone());
            status.pairing_window = remote::PairingWindowStatus::Closed;
            status_tx.status.send_replace(status.clone());
            events.emit("remote/status", &status);
            #[cfg(test)]
            restart_tx.send_modify(|count| *count += 1);
            let delay = machine::backoff(attempt, rand::random());
            attempt = attempt.saturating_add(1);
            rx.actor_ready
                .store(false, std::sync::atomic::Ordering::Release);
            rx.actor_ready_tx.send_replace(false);
            let mut commands = rx.commands.lock().await;
            let mut identity_requests = rx.identity_requests.lock().await;
            while let Ok(req) = identity_requests.try_recv() {
                let _ = req.reply.send(None);
            }
            let delay = tokio::time::sleep(std::time::Duration::from_millis(delay as u64));
            tokio::pin!(delay);
            loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => break,
                    envelope = commands.recv() => {
                        let Some(envelope) = envelope else { break; };
                        let _ = envelope.reply.send(Err(error.clone()));
                    }
                    req = identity_requests.recv() => {
                        let Some(req) = req else { break; };
                        let _ = req.reply.send(None);
                    }
                    _ = &mut delay => break,
                }
            }
            if stop.is_cancelled() || commands.is_closed() {
                while let Ok(req) = identity_requests.try_recv() {
                    let _ = req.reply.send(None);
                }
                break;
            }
        }
        rx.actor_ready
            .store(false, std::sync::atomic::Ordering::Release);
        {
            let mut identity_requests = rx.identity_requests.lock().await;
            while let Ok(req) = identity_requests.try_recv() {
                let _ = req.reply.send(None);
            }
        }
        drop(rx);
        stopped_tx.send_replace(true);
    });
    RemoteHandle {
        client: Some(client),
        companion,
        route_usage_recorder,
        pairing_window,
        tx,
        status,
        trust,
        cancel,
        stopped,
        reset_gate,
        trust_writes,
        match_revision,
        #[cfg(test)]
        restarts,
        #[cfg(test)]
        signal,
        #[cfg(test)]
        wake_released: wake_released_rx,
        #[cfg(test)]
        http,
        #[cfg(test)]
        hooks,
        #[cfg(test)]
        host_gate,
        #[cfg(test)]
        direct_listener: handle_direct_listener,
        #[cfg(test)]
        identity_req_tx,
        #[cfg(test)]
        actor_ready,
        #[cfg(test)]
        actor_ready_rx,
    }
}

#[allow(clippy::too_many_arguments)]
async fn power_coordinator(
    signal: Arc<liveness::Signal>,
    mut power_rx: watch::Receiver<liveness::PowerSnapshot>,
    initial: liveness::PowerSnapshot,
    wake_released_tx: watch::Sender<u64>,
    http: transport::HttpClient,
    host_gate: Arc<HostSleepGate>,
    direct_gate: Arc<direct_listener::DirectSleepGate>,
    client: client::Client,
    cancel: CancellationToken,
    #[cfg(test)] hooks: TestHooks,
) {
    let mut last_processed_gen = initial.generation;
    if initial.sleeping {
        handle_coordinator_sleep(
            initial,
            &signal,
            &host_gate,
            &direct_gate,
            &client,
            #[cfg(test)]
            &hooks,
        )
        .await;
    }
    loop {
        let snap = *power_rx.borrow_and_update();
        if snap.generation <= last_processed_gen {
            tokio::select! {
                _ = cancel.cancelled() => break,
                changed = power_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }
            continue;
        }
        last_processed_gen = snap.generation;
        if snap.sleeping {
            handle_coordinator_sleep(
                snap,
                &signal,
                &host_gate,
                &direct_gate,
                &client,
                #[cfg(test)]
                &hooks,
            )
            .await;
        } else {
            signal.drop_ack_before(snap.generation);
            http.refresh();
            #[cfg(test)]
            if let Some(gate) = TestHooks::take(&hooks.wake_refresh_gate) {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = gate.wait() => {}
                }
            }
            let current = *power_rx.borrow();
            if !current.sleeping && current.generation == snap.generation {
                wake_released_tx.send_if_modified(|released| {
                    if snap.generation > *released {
                        *released = snap.generation;
                        true
                    } else {
                        false
                    }
                });
            }
        }
    }
}

async fn handle_coordinator_sleep(
    snap: liveness::PowerSnapshot,
    signal: &liveness::Signal,
    host_gate: &HostSleepGate,
    direct_gate: &direct_listener::DirectSleepGate,
    client: &client::Client,
    #[cfg(test)] hooks: &TestHooks,
) {
    let deadline = snap.close_deadline();
    let host_snap = host_gate.begin_sleep(snap.generation, deadline);
    let client_snap = client.begin_sleep(snap.generation, deadline);
    let (host_outcome, (), client_summary) = tokio::join!(
        host_gate.wait_parked(host_snap, snap.generation, deadline),
        direct_gate.wait_parked(snap.generation, deadline),
        client.wait_parked(client_snap, snap.generation, deadline),
    );
    #[cfg(test)]
    {
        *hooks.last_host_sleep_outcome.lock().unwrap() = Some(host_outcome);
    }
    log::info!(
        "remote: sleep close completed (gen={}, host={host_outcome:?}, clients_sent={}, clients_timed_out={})",
        snap.generation,
        client_summary.sent,
        client_summary.timed_out,
    );
    if let Some(ack) = signal.take_sleep_ack(snap.generation) {
        ack.complete();
    }
}

#[derive(Clone)]
struct Snapshots {
    status: watch::Sender<RemoteStatus>,
    trust: watch::Sender<RemoteTrust>,
    match_revision: Arc<std::sync::atomic::AtomicU64>,
}

#[derive(Debug)]
enum ApplyError {
    Command(String),
    Persistence(&'static str),
}

async fn apply_input(
    machine: &mut Machine,
    input: Input,
    clock: &Clock,
    root: &std::path::Path,
    trust_writes: &Arc<channels::TrustWrites>,
) -> Result<Vec<Effect>, ApplyError> {
    let generation = machine.pairing_generation;
    let pin_generation = machine.pin_generation;
    let link_generation = machine.link_generation;
    let ts_generation = machine.tailscale_policy_generation;
    let (effects, _) = machine
        .step(input, clock.now(), &mut rand::random)
        .map_err(ApplyError::Command)?;
    if machine.tailscale_policy_generation != ts_generation {
        trust_writes.sync_tailscale_policy_generation(machine.tailscale_policy_generation);
    }
    let scope = if machine.pairing_generation != generation {
        Some(channels::PendingScope::All)
    } else if machine.pin_generation != pin_generation {
        Some(channels::PendingScope::Pin)
    } else if machine.link_generation != link_generation {
        Some(channels::PendingScope::Link)
    } else if machine.tailscale_policy_generation != ts_generation {
        Some(channels::PendingScope::Tailscale)
    } else {
        None
    };
    if let Some(scope) = scope {
        let (removed, receipt) = trust_writes
            .invalidate_pending(machine, machine.trust.clone(), root.to_path_buf(), scope)
            .await
            .map_err(ApplyError::Persistence)?;
        trust_writes.reconcile_receipt(&receipt, machine);
        machine
            .trust
            .devices
            .retain(|device| !removed.contains(&device.public_key));
    }
    Ok(effects)
}

struct CachedHostProbe {
    verified: tailscale::VerifiedLocalTailscale,
    expires_at: tokio::time::Instant,
}

const HOST_PROBE_TTL: Duration = Duration::from_secs(300);
const HOST_PROBE_CACHE_MAX: usize = 8;

fn random_opaque_token() -> String {
    let bytes: [u8; 16] = rand::random();
    let mut out = String::with_capacity(32);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn map_tailscale_unavailable(
    err: tailscale::TailscaleIdentityUnavailable,
) -> (remote::TailscaleOwnerUnavailableReason, String) {
    use remote::TailscaleOwnerUnavailableReason as Reason;
    use tailscale::TailscaleIdentityUnavailable as Err;
    match err {
        Err::NotInstalled => (
            Reason::NotInstalled,
            "Tailscale is not installed on this computer. Install Tailscale or use a pairing link."
                .into(),
        ),
        Err::Disconnected => (
            Reason::NotRunning,
            "Tailscale is not running or signed in on this computer. Start Tailscale or use a pairing link."
                .into(),
        ),
        Err::UserspaceTunnel => (
            Reason::UserspaceNetworking,
            "Tailscale is running in userspace networking mode, so Runner cannot verify the tunnel. Use a pairing link instead."
                .into(),
        ),
        Err::MagicDnsDisabled => (
            Reason::MagicDnsDisabled,
            "MagicDNS is disabled for this tailnet. Enable MagicDNS or use a pairing link."
                .into(),
        ),
        Err::TaggedDevice => (
            Reason::TaggedDevice,
            "This Tailscale device is tagged and has no personal owner. Tagged devices must use a pairing link."
                .into(),
        ),
        Err::ProfileAccessDenied => (
            Reason::ProfileAccessDenied,
            "Tailscale denied access to the active profile for this user, so pairing by name is unavailable. Use a pairing link (runner remote pair) instead."
                .into(),
        ),
        Err::UnverifiedControlAuthority => (
            Reason::UnverifiedControlAuthority,
            "Runner could not verify the active Tailscale owner and control authority for this user. Pairing by name is unavailable; use a pairing link (runner remote pair) instead."
                .into(),
        ),
        Err::IpForwardingEnabled => (
            Reason::IpForwardingEnabled,
            "IP forwarding is enabled on this computer, so macOS cannot verify exclusive Tailscale tunnel binding for pairing by name. Enable the Tailscale listener and use a fresh pairing link (runner remote pair) instead."
                .into(),
        ),
        Err::TunnelProofUnavailable => (
            Reason::TunnelVerificationUnavailable,
            "Runner could not verify exclusive Tailscale tunnel binding on this computer. Enable the Tailscale listener and use a fresh pairing link (runner remote pair) instead."
                .into(),
        ),
        Err::VerificationUnavailable => (
            Reason::Unavailable,
            "Runner could not verify your personal Tailscale owner right now. Use a pairing link instead."
                .into(),
        ),
    }
}

#[derive(Clone, Default)]
enum HostTailscaleOwnerState {
    #[default]
    Pending,
    Verified {
        scope: tailscale::TailscaleOwnerScope,
        magic_dns_name: Option<String>,
    },
    Unavailable {
        reason: remote::TailscaleOwnerUnavailableReason,
        message: String,
    },
}

type HostTailscaleProbeResult = Result<
    (
        tailscale::VerifiedLocalTailscale,
        Result<(), tailscale::TailscaleIdentityUnavailable>,
    ),
    tailscale::TailscaleIdentityUnavailable,
>;

enum HostTailscaleProbeDone {
    Background {
        probe_epoch: u64,
        probe_seq: u64,
        expected_policy_gen: u64,
        result: HostTailscaleProbeResult,
    },
    ProbeCommand {
        probe_epoch: u64,
        probe_seq: u64,
        expected_policy_gen: u64,
        result: HostTailscaleProbeResult,
        reply: Option<oneshot::Sender<Result<Reply, String>>>,
    },
    SetAdmissionVerify {
        probe_epoch: u64,
        probe_seq: u64,
        expected_policy_gen: u64,
        enable_listener: bool,
        port: Option<u16>,
        expected_scope: tailscale::TailscaleOwnerScope,
        result: HostTailscaleProbeResult,
        reply: Option<oneshot::Sender<Result<Reply, String>>>,
    },
}

fn host_owner_scope_changed(
    prev_state: &HostTailscaleOwnerState,
    next_scope: &tailscale::TailscaleOwnerScope,
) -> bool {
    matches!(
        prev_state,
        HostTailscaleOwnerState::Verified { scope, .. }
            if next_scope.compare_to_grant(scope) != tailscale::ScopeComparison::Matches
    )
}

fn is_out_of_order_stale_probe(
    probe_seq: u64,
    latest_ts_state_seq: u64,
    host_owner_state: &HostTailscaleOwnerState,
    result: &HostTailscaleProbeResult,
) -> bool {
    if probe_seq >= latest_ts_state_seq {
        return false;
    }
    !matches!(
        (host_owner_state, result),
        (
            HostTailscaleOwnerState::Verified { scope, .. },
            Ok((verified, Ok(())))
        ) if verified.scope.compare_to_grant(scope) == tailscale::ScopeComparison::Matches
    )
}

fn invalidate_tailscale_probe_and_policy(
    machine: &mut Machine,
    trust_writes: &Arc<channels::TrustWrites>,
    direct_channels: &mut Option<channels::Channels>,
    ts_owner_probe_epoch: &mut u64,
    probe_cache: &mut std::collections::HashMap<String, CachedHostProbe>,
) -> u64 {
    *ts_owner_probe_epoch = ts_owner_probe_epoch.saturating_add(1);
    probe_cache.clear();
    let next_gen = machine.advance_tailscale_policy_generation();
    trust_writes.sync_tailscale_policy_generation(next_gen);
    if let Some(routes) = direct_channels.as_mut() {
        routes.cancel_pending_tailscale();
    }
    next_gen
}

fn spawn_host_tailscale_probe<F>(
    provider: Arc<dyn tailscale::TailscaleProvider>,
    cancel: CancellationToken,
    tx: mpsc::UnboundedSender<HostTailscaleProbeDone>,
    wrap: F,
) where
    F: FnOnce(HostTailscaleProbeResult) -> HostTailscaleProbeDone + Send + 'static,
{
    tokio::spawn(async move {
        let probe_cancel = cancel.child_token();
        let probed = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                probe_cancel.cancel();
                Err(tailscale::TailscaleIdentityUnavailable::VerificationUnavailable)
            }
            res = tokio::time::timeout(
                Duration::from_secs(5),
                provider.probe_local_identity(&probe_cancel),
            ) => match res {
                Ok(res) => res,
                Err(_) => {
                    probe_cancel.cancel();
                    Err(tailscale::TailscaleIdentityUnavailable::VerificationUnavailable)
                }
            },
        };
        let result = match probed {
            Ok(verified) => {
                let ips = verified.tailscale_ips.clone();
                let check_provider = provider.clone();
                let tunnel_check = tokio::task::spawn_blocking(move || {
                    let results: Vec<_> = ips
                        .iter()
                        .map(|ip| check_provider.verify_tunnel_for_ip(*ip))
                        .collect();
                    tailscale::classify_host_tunnel_checks(&results)
                })
                .await
                .unwrap_or(Err(
                    tailscale::TailscaleIdentityUnavailable::TunnelProofUnavailable,
                ));
                Ok((verified, tunnel_check))
            }
            Err(err) => Err(err),
        };
        let _ = tx.send(wrap(result));
    });
}

fn apply_verified_tailscale_dns(
    machine: &mut Machine,
    raw_tailscale: &remote::TailscaleListenerStatus,
    owner_state: &HostTailscaleOwnerState,
) {
    let verified_dns = match owner_state {
        HostTailscaleOwnerState::Verified { magic_dns_name, .. } => magic_dns_name.clone(),
        HostTailscaleOwnerState::Pending | HostTailscaleOwnerState::Unavailable { .. } => None,
    };
    machine.status.tailscale = match raw_tailscale {
        remote::TailscaleListenerStatus::Listening {
            interface,
            magic_dns,
            ipv4,
            port,
        } => remote::TailscaleListenerStatus::Listening {
            interface: interface.clone(),
            magic_dns: verified_dns.or_else(|| magic_dns.clone()),
            ipv4: ipv4.clone(),
            port: *port,
        },
        other => other.clone(),
    };
}

fn format_copyable_magicdns(magic_dns: &str, port: u16) -> String {
    let trimmed = magic_dns.trim().trim_end_matches('.');
    if port == remote::DEFAULT_DIRECT_PORT {
        trimmed.to_owned()
    } else {
        format!("{trimmed}:{port}")
    }
}

fn compute_tailscale_admission_status(
    machine: &Machine,
    direct_config: &direct_config::DirectConfig,
    identity_state: &IdentityState,
    trust_writes: &channels::TrustWrites,
    tunnel_verified: bool,
    owner_state: &HostTailscaleOwnerState,
) -> remote::TailscaleAdmissionStatus {
    let first_use_suggestion = direct_config.tailscale_first_use_suggestion
        && !identity_state.is_recovery()
        && !identity_state.is_reset_pending();
    let saved_grant = matches!(identity_state, IdentityState::Ready)
        .then(|| trust_writes.tailscale_grant())
        .flatten();
    if let Some(err) = identity_state.unavailable_error() {
        let unavailable_reason = Some(if identity_state.is_reset_pending() {
            remote::TailscaleOwnerUnavailableReason::ResetPending
        } else {
            remote::TailscaleOwnerUnavailableReason::Unavailable
        });
        return remote::TailscaleAdmissionStatus {
            first_use_suggestion: false,
            saved_allowed: false,
            state: remote::TailscaleAdmissionState::Unavailable,
            reason: Some(err.to_owned()),
            unavailable_reason,
            can_disable: false,
        };
    }
    if trust_writes.tailscale_history_unreadable()
        || trust_writes.tailscale_reconciliation_pending()
    {
        return remote::TailscaleAdmissionStatus {
            first_use_suggestion,
            saved_allowed: false,
            state: remote::TailscaleAdmissionState::Unavailable,
            reason: Some(
                "Tailscale name-pairing history could not be verified. Use a pairing link or reset remote identity to recover."
                    .into(),
            ),
            unavailable_reason: Some(
                remote::TailscaleOwnerUnavailableReason::TrustHistoryUnavailable,
            ),
            can_disable: false,
        };
    }
    if trust_writes.has_failed_grant_clear() {
        return remote::TailscaleAdmissionStatus {
            first_use_suggestion,
            saved_allowed: true,
            state: remote::TailscaleAdmissionState::Unavailable,
            reason: Some(
                "Could not save disabling Tailscale pairing by name. Pairing by name is stopped while Runner stays running; retry turning it off."
                    .into(),
            ),
            unavailable_reason: None,
            can_disable: true,
        };
    }
    let Some(grant) = saved_grant else {
        return remote::TailscaleAdmissionStatus {
            first_use_suggestion,
            saved_allowed: false,
            state: remote::TailscaleAdmissionState::Off,
            reason: None,
            unavailable_reason: None,
            can_disable: false,
        };
    };
    let (state, reason, unavailable_reason) = match &machine.status.tailscale {
        remote::TailscaleListenerStatus::Listening { .. } if direct_config.tailscale_enabled => {
            match owner_state {
                HostTailscaleOwnerState::Unavailable { reason, message } => {
                    let effective_state = match reason {
                        remote::TailscaleOwnerUnavailableReason::ProfileAccessDenied
                        | remote::TailscaleOwnerUnavailableReason::TaggedDevice
                        | remote::TailscaleOwnerUnavailableReason::UserspaceNetworking
                        | remote::TailscaleOwnerUnavailableReason::MagicDnsDisabled
                        | remote::TailscaleOwnerUnavailableReason::NoPersonalOwner
                        | remote::TailscaleOwnerUnavailableReason::UnverifiedControlAuthority
                        | remote::TailscaleOwnerUnavailableReason::IpForwardingEnabled
                        | remote::TailscaleOwnerUnavailableReason::TunnelVerificationUnavailable
                        | remote::TailscaleOwnerUnavailableReason::TrustHistoryUnavailable => {
                            remote::TailscaleAdmissionState::Unavailable
                        }
                        _ if !tunnel_verified => remote::TailscaleAdmissionState::Unavailable,
                        _ => remote::TailscaleAdmissionState::Suspended,
                    };
                    (effective_state, Some(message.clone()), Some(*reason))
                }
                _ if !tunnel_verified => (
                    remote::TailscaleAdmissionState::Unavailable,
                    Some(
                        "Runner could not verify exclusive Tailscale tunnel binding on this computer. Enable the Tailscale listener and use a fresh pairing link (runner remote pair) instead."
                            .into(),
                    ),
                    Some(remote::TailscaleOwnerUnavailableReason::TunnelVerificationUnavailable),
                ),
                HostTailscaleOwnerState::Verified { scope, .. }
                    if scope.compare_to_grant(&grant.scope())
                        == tailscale::ScopeComparison::Matches =>
                {
                    (remote::TailscaleAdmissionState::Active, None, None)
                }
                HostTailscaleOwnerState::Verified { .. } | HostTailscaleOwnerState::Pending => (
                    remote::TailscaleAdmissionState::Suspended,
                    Some(
                        "Checking your Tailscale account before allowing pairing by name."
                            .into(),
                    ),
                    None,
                ),
            }
        }
        remote::TailscaleListenerStatus::Off => (
            remote::TailscaleAdmissionState::Suspended,
            Some("Turn on Tailscale to let your devices pair by name.".into()),
            None,
        ),
        _ => (
            remote::TailscaleAdmissionState::Suspended,
            Some("Tailscale is not ready to accept name pairings right now.".into()),
            None,
        ),
    };
    remote::TailscaleAdmissionStatus {
        first_use_suggestion,
        saved_allowed: true,
        state,
        reason,
        unavailable_reason,
        can_disable: true,
    }
}

fn spawn_async_tailscale_grant_clear(
    machine: &mut Machine,
    trust_writes: &Arc<channels::TrustWrites>,
    direct_channels: &mut Option<channels::Channels>,
    ts_owner_probe_epoch: &mut u64,
    probe_cache: &mut std::collections::HashMap<String, CachedHostProbe>,
    root: &std::path::Path,
) {
    *ts_owner_probe_epoch = ts_owner_probe_epoch.saturating_add(1);
    probe_cache.clear();
    let next_gen = machine.advance_tailscale_policy_generation();
    trust_writes.begin_tailscale_grant_clear(next_gen);
    if let Some(routes) = direct_channels.as_mut() {
        routes.cancel_pending_tailscale();
    }
    let Some(host_pub) = machine.host_public_key() else {
        trust_writes.mark_grant_clear_failed(machine.identity_generation);
        return;
    };
    let writes = trust_writes.clone();
    let host_generation = machine.identity_generation;
    let trust = machine.trust.clone();
    let save_root = root.to_path_buf();
    tokio::spawn(async move {
        if let Err(err) = writes
            .persist_tailscale_grant_clear(host_generation, host_pub, next_gen, trust, save_root)
            .await
        {
            log::warn!(
                "remote: could not persist Tailscale owner-change grant clear ({err}); keeping name pairing stopped until cleared"
            );
            writes.mark_grant_clear_failed(host_generation);
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn apply_tailscale_admission_commit(
    enable_listener: bool,
    port: Option<u16>,
    verified_for_grant: Option<tailscale::VerifiedLocalTailscale>,
    machine: &mut Machine,
    identity_state: &mut IdentityState,
    direct_config: &mut direct_config::DirectConfig,
    last_raw_direct_tailscale: &mut remote::TailscaleListenerStatus,
    last_ts_binding_gen: &mut u64,
    last_ts_probe_gen: &mut u64,
    last_ts_tunnel_verified: &mut bool,
    host_owner_state: &mut HostTailscaleOwnerState,
    ts_owner_probe_epoch: &mut u64,
    probe_cache: &mut std::collections::HashMap<String, CachedHostProbe>,
    inbox: &Arc<Inbox>,
    store: &Arc<dyn SecretStore>,
    root: &std::path::Path,
    events: &crate::events::EventChannel,
    status_tx: &Snapshots,
    direct_status_rx: &mut watch::Receiver<direct_listener::DirectListenerStatus>,
    trust_writes: &Arc<channels::TrustWrites>,
    linger: &Arc<crate::companion::LingerStore>,
    channels: &mut Option<channels::Channels>,
    direct_channels: &mut Option<channels::Channels>,
    clock: &Clock,
    cancel: &CancellationToken,
) -> Result<Result<remote::TailscaleAdmissionSetResult, String>, String> {
    let allow_my_devices = verified_for_grant.is_some();
    let target_listener_enabled = enable_listener || direct_config.tailscale_enabled;
    if target_listener_enabled || allow_my_devices {
        if let Err(error) = ensure_host_identity(
            machine,
            identity_state,
            store,
            trust_writes,
            #[cfg(test)]
            &inbox.hooks,
        )
        .await
        {
            return Ok(Err(error));
        }
    }

    // Step 1: Save listener state FIRST (consuming `tailscale_first_use_suggestion` on
    // first completed enable, including listener-only setup).
    let mut next_config = direct_config.clone();
    let config_needs_write = enable_listener
        || port.is_some_and(|p| p != direct_config.direct_port)
        || (target_listener_enabled && direct_config.tailscale_first_use_suggestion);
    if config_needs_write {
        if let Err(error) = next_config.set_tailscale(target_listener_enabled, port) {
            return Ok(Err(error.into()));
        }
        let save_cfg = next_config.clone();
        let save_root = root.to_path_buf();
        let saved = tokio::task::spawn_blocking(move || save_cfg.save(&save_root))
            .await
            .map_err(|_| "Direct config worker failed".to_owned())?;
        if let Err(error) = saved {
            return Ok(Err(error.into()));
        }
        if let Err(error) = shutdown_direct_routes_for_config_change(
            direct_config,
            &next_config,
            machine,
            &inbox.pairing_window,
            linger,
            direct_channels,
            root,
            clock,
            events,
            trust_writes,
            cancel,
        )
        .await
        {
            return Err(error.into());
        }
        *direct_config = next_config;
        let allow_listeners = matches!(*identity_state, IdentityState::Ready);
        let _ = inbox
            .direct_listener
            .configure_scoped(
                direct_listener::ListenerTarget {
                    lan_enabled: allow_listeners && direct_config.lan_enabled,
                    tailscale_enabled: allow_listeners && direct_config.tailscale_enabled,
                    port: direct_config.direct_port,
                },
                direct_listener::ReconcileScope::Tailscale,
            )
            .await;
        let latest_direct = direct_status_rx.borrow_and_update().clone();
        machine.status.direct_port = direct_config.direct_port;
        machine.status.lan = latest_direct.lan;
        *last_raw_direct_tailscale = latest_direct.tailscale;
        *last_ts_binding_gen = latest_direct
            .tailscale_binding_generation
            .max(trust_writes.current_tailscale_binding_generation());
        *last_ts_probe_gen = latest_direct.tailscale_probe_generation;
        *last_ts_tunnel_verified = latest_direct.tailscale_tunnel_verified;
        apply_verified_tailscale_dns(machine, last_raw_direct_tailscale, host_owner_state);
        if let Err(error) = reconcile_pairing_window(
            machine,
            direct_config,
            &inbox.pairing_window,
            root,
            trust_writes,
        )
        .await
        {
            return Err(error.into());
        }
        if allow_listeners && (direct_config.lan_enabled || direct_config.tailscale_enabled) {
            machine.status.fingerprint = machine.trust().fingerprint;
        } else if machine.saved.is_none() {
            machine.status.fingerprint = None;
        }
    } else if allow_my_devices
        && matches!(*identity_state, IdentityState::Ready)
        && direct_config.tailscale_enabled
    {
        // Reconcile the already-enabled Tailscale listener before committing a grant so a
        // conventional socket upgrades to exclusive tunnel binding if forwarding was turned
        // off (or downgrades if forwarding was turned on) without churning unchanged sockets.
        let _ = inbox
            .direct_listener
            .configure_scoped(
                direct_listener::ListenerTarget {
                    lan_enabled: direct_config.lan_enabled,
                    tailscale_enabled: direct_config.tailscale_enabled,
                    port: direct_config.direct_port,
                },
                direct_listener::ReconcileScope::Tailscale,
            )
            .await;
        let latest_direct = direct_status_rx.borrow_and_update().clone();
        machine.status.lan = latest_direct.lan;
        *last_raw_direct_tailscale = latest_direct.tailscale;
        *last_ts_binding_gen = latest_direct
            .tailscale_binding_generation
            .max(trust_writes.current_tailscale_binding_generation());
        *last_ts_probe_gen = latest_direct.tailscale_probe_generation;
        *last_ts_tunnel_verified = latest_direct.tailscale_tunnel_verified;
        apply_verified_tailscale_dns(machine, last_raw_direct_tailscale, host_owner_state);
    }

    // Step 2: Save consent SECOND. Always invalidate earlier probes, cached probe tokens, and
    // policy generations on every consent choice (including listener-only). If this second write
    // fails, report actual state and leave admission off (never activate an unsaved grant).
    let mut consent_error: Option<String> = None;
    let next_policy_gen = invalidate_tailscale_probe_and_policy(
        machine,
        trust_writes,
        direct_channels,
        ts_owner_probe_epoch,
        probe_cache,
    );
    let mut verified_copy_dns: Option<String> = None;
    if let Some(live) = verified_for_grant {
        let verified_dns = (!live.magic_dns_name.is_empty()).then(|| live.magic_dns_name.clone());
        *host_owner_state = HostTailscaleOwnerState::Verified {
            scope: live.scope.clone(),
            magic_dns_name: verified_dns.clone(),
        };
        let listener_unverified = matches!(
            last_raw_direct_tailscale,
            remote::TailscaleListenerStatus::Listening { .. }
        ) && !inbox.direct_listener.tailscale_tunnel_verified();
        if listener_unverified {
            let ips = live.tailscale_ips.clone();
            let check_provider = inbox.tailscale_provider.clone();
            let tunnel_err = tokio::task::spawn_blocking(move || {
                let results: Vec<_> = ips
                    .iter()
                    .map(|ip| check_provider.verify_tunnel_for_ip(*ip))
                    .collect();
                tailscale::classify_host_tunnel_checks(&results).err()
            })
            .await
            .ok()
            .flatten()
            .unwrap_or(tailscale::TailscaleIdentityUnavailable::TunnelProofUnavailable);
            let (reason, message) = map_tailscale_unavailable(tunnel_err);
            *host_owner_state = HostTailscaleOwnerState::Unavailable {
                reason,
                message: message.clone(),
            };
            consent_error = Some(match reason {
                remote::TailscaleOwnerUnavailableReason::IpForwardingEnabled => {
                    "IP forwarding is enabled on this computer, so macOS cannot verify exclusive Tailscale tunnel binding. Tailscale is listening for explicit links (runner remote pair), and pairing by name remains off."
                        .into()
                }
                _ => {
                    "Runner could not verify exclusive Tailscale tunnel binding on this computer. Tailscale is listening for explicit links (runner remote pair), and pairing by name remains off."
                        .into()
                }
            });
        } else if let Some(host_pub) = machine.host_public_key() {
            let grant = trust::TailscaleOwnerGrant::from_scope(&live.scope, clock.now());
            #[cfg(test)]
            if inbox
                .hooks
                .fail_tailscale_grant_save
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                trust_writes.set_fail_next_save(true);
            }
            match trust_writes
                .set_tailscale_owner_grant(
                    machine.identity_generation,
                    host_pub,
                    Some(grant),
                    next_policy_gen,
                    machine.trust.clone(),
                    root.to_path_buf(),
                )
                .await
            {
                Ok(receipt) => {
                    trust_writes.reconcile_receipt(&receipt, machine);
                    verified_copy_dns = verified_dns;
                }
                Err(err) => {
                    consent_error = Some(format!(
                        "Could not save Tailscale pairing permission ({err}). Pairing by name remains off."
                    ));
                }
            }
        } else {
            consent_error = Some("Host identity is unavailable.".into());
        }
    } else if let Some(host_pub) = machine.host_public_key() {
        if trust_writes.tailscale_grant().is_some() || trust_writes.has_pending_grant_clear() {
            let clear_res = if trust_writes.has_pending_grant_clear() {
                trust_writes
                    .persist_tailscale_grant_clear(
                        machine.identity_generation,
                        host_pub,
                        next_policy_gen,
                        machine.trust.clone(),
                        root.to_path_buf(),
                    )
                    .await
            } else {
                trust_writes
                    .set_tailscale_owner_grant(
                        machine.identity_generation,
                        host_pub,
                        None,
                        next_policy_gen,
                        machine.trust.clone(),
                        root.to_path_buf(),
                    )
                    .await
            };
            match clear_res {
                Ok(receipt) => {
                    trust_writes.reconcile_receipt(&receipt, machine);
                }
                Err(err) => {
                    trust_writes.mark_grant_clear_failed(machine.identity_generation);
                    consent_error = Some(format!(
                        "Could not save Tailscale pairing change ({err}). Pairing by name is stopped while Runner stays running."
                    ));
                }
            }
        }
    }

    apply_verified_tailscale_dns(machine, last_raw_direct_tailscale, host_owner_state);
    machine.status.tailscale_admission = compute_tailscale_admission_status(
        machine,
        direct_config,
        identity_state,
        trust_writes,
        inbox.direct_listener.tailscale_tunnel_verified(),
        host_owner_state,
    );
    channels::sync_devices(machine, channels.as_ref(), direct_channels.as_ref());
    publish(machine, events, status_tx);
    let copyable_name =
        if machine.status.tailscale_admission.state == remote::TailscaleAdmissionState::Active {
            match &machine.status.tailscale {
                remote::TailscaleListenerStatus::Listening { port, .. } => {
                    verified_copy_dns.map(|name| format_copyable_magicdns(&name, *port))
                }
                _ => None,
            }
        } else {
            None
        };
    Ok(Ok(remote::TailscaleAdmissionSetResult {
        status: machine.status.clone(),
        copyable_name,
        consent_error,
    }))
}

fn active_pairing_routes(
    machine: &Machine,
    direct_config: &direct_config::DirectConfig,
) -> Vec<remote::RouteKind> {
    if machine.shutting_down {
        return Vec::new();
    }
    let mut routes = Vec::new();
    if direct_config.lan_enabled
        && matches!(
            machine.status.lan,
            remote::LanListenerStatus::Listening { .. }
        )
    {
        routes.push(remote::RouteKind::Lan);
    }
    if direct_config.tailscale_enabled
        && matches!(
            machine.status.tailscale,
            remote::TailscaleListenerStatus::Listening { .. }
        )
    {
        routes.push(remote::RouteKind::Tailscale);
    }
    let relay_ready = matches!(
        machine.status.state,
        remote::RemoteState::Connected { .. }
            | remote::RemoteState::Connecting { .. }
            | remote::RemoteState::Reconnecting { .. }
    ) && machine.status.host_id.is_some();
    if relay_ready {
        routes.push(remote::RouteKind::Relay);
    }
    routes
}

async fn invalidate_pending_link_trust(
    machine: &mut Machine,
    root: &std::path::Path,
    trust_writes: &Arc<channels::TrustWrites>,
) -> Result<(), &'static str> {
    machine.invalidate_link_pairing();
    let (removed, receipt) = trust_writes
        .invalidate_pending(
            machine,
            machine.trust.clone(),
            root.to_path_buf(),
            channels::PendingScope::Link,
        )
        .await?;
    trust_writes.reconcile_receipt(&receipt, machine);
    machine
        .trust
        .devices
        .retain(|device| !removed.contains(&device.public_key));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn shutdown_direct_routes_for_config_change(
    direct_config: &direct_config::DirectConfig,
    next_config: &direct_config::DirectConfig,
    machine: &mut Machine,
    pairing_window: &pairing_window::PairingWindow,
    linger: &crate::companion::LingerStore,
    direct_channels: &mut Option<channels::Channels>,
    root: &std::path::Path,
    clock: &Clock,
    events: &crate::events::EventChannel,
    trust_writes: &Arc<channels::TrustWrites>,
    cancel: &CancellationToken,
) -> Result<(), &'static str> {
    let lan_turning_off = !next_config.lan_enabled && direct_config.lan_enabled;
    let ts_turning_off = !next_config.tailscale_enabled && direct_config.tailscale_enabled;
    let port_changed = next_config.direct_port != direct_config.direct_port;
    let mut routes_to_close = Vec::new();
    if lan_turning_off || (port_changed && direct_config.lan_enabled) {
        routes_to_close.push(remote::RouteKind::Lan);
    }
    if ts_turning_off || (port_changed && direct_config.tailscale_enabled) {
        routes_to_close.push(remote::RouteKind::Tailscale);
    }
    let lan_surviving_ready = next_config.lan_enabled
        && matches!(
            machine.status.lan,
            remote::LanListenerStatus::Listening { .. }
        );
    let tailscale_surviving_ready = next_config.tailscale_enabled
        && matches!(
            machine.status.tailscale,
            remote::TailscaleListenerStatus::Listening { .. }
        );
    let relay_ready = matches!(machine.status.state, remote::RemoteState::Connected { .. });
    let losing_last_active_route = (lan_turning_off || ts_turning_off)
        && !lan_surviving_ready
        && !tailscale_surviving_ready
        && !relay_ready;
    if losing_last_active_route {
        pairing_window.close();
        linger.drop_all();
        if let Some(core) = direct_channels.as_ref().and_then(|c| c.companion_core()) {
            core.cancel_all_uploads();
        }
    }
    if !routes_to_close.is_empty()
        && direct_channels
            .as_ref()
            .is_some_and(|c| c.has_any_route(&routes_to_close))
    {
        let reason = if losing_last_active_route {
            runner_core::companion::ClosingReason::Paused
        } else {
            runner_core::companion::ClosingReason::RouteDisabled
        };
        if let Some(routes) = direct_channels {
            drain_direct_closing_notices(
                routes,
                &routes_to_close,
                reason,
                machine,
                pairing_window,
                root,
                clock,
                events,
                cancel,
            )
            .await;
            routes.clear_routes(&routes_to_close);
        }
    }
    if losing_last_active_route {
        invalidate_pending_link_trust(machine, root, trust_writes).await?;
    }
    Ok(())
}

async fn reconcile_pairing_window(
    machine: &mut Machine,
    direct_config: &direct_config::DirectConfig,
    pairing_window: &pairing_window::PairingWindow,
    root: &std::path::Path,
    trust_writes: &Arc<channels::TrustWrites>,
) -> Result<(), &'static str> {
    let routes = active_pairing_routes(machine, direct_config);
    let closed = pairing_window.sync_routes(routes);
    if closed {
        invalidate_pending_link_trust(machine, root, trust_writes).await?;
    }
    machine.status.pairing_window = pairing_window.status();
    Ok(())
}

enum PerformOutcome {
    Done(RemoteLogout),
    PowerChanged,
}

#[derive(Clone, Debug)]
enum IdentityState {
    Ready,
    EligibleForFirstUse,
    Recovery(String),
    ResetCleanupPending(String),
}

impl IdentityState {
    fn unavailable_error(&self) -> Option<&str> {
        match self {
            Self::Ready | Self::EligibleForFirstUse => None,
            Self::Recovery(err) | Self::ResetCleanupPending(err) => Some(err.as_str()),
        }
    }

    fn is_reset_pending(&self) -> bool {
        matches!(self, Self::ResetCleanupPending(_))
    }

    fn is_recovery(&self) -> bool {
        matches!(self, Self::Recovery(_))
    }
}

enum Prepared {
    Ready {
        saved: Option<Saved>,
        direct_config: direct_config::DirectConfig,
        identity: Identity,
        secrets: Option<store::Secrets>,
        trust: trust::Trust,
    },
    EligibleForFirstUse {
        direct_config: direct_config::DirectConfig,
        trust: trust::Trust,
    },
    Recovery {
        saved: Option<Saved>,
        direct_config: direct_config::DirectConfig,
        readable_secrets: Option<store::Secrets>,
        trust: trust::Trust,
        error: String,
    },
    PendingReset {
        identity: Option<Identity>,
        direct_config: direct_config::DirectConfig,
        error: Option<String>,
    },
}

struct ActorReadyGuard {
    flag: Arc<std::sync::atomic::AtomicBool>,
    tx: watch::Sender<bool>,
}
impl Drop for ActorReadyGuard {
    fn drop(&mut self) {
        self.flag.store(false, std::sync::atomic::Ordering::Release);
        self.tx.send_replace(false);
    }
}

async fn ensure_host_identity(
    machine: &mut Machine,
    identity_state: &mut IdentityState,
    store: &Arc<dyn SecretStore>,
    trust_writes: &Arc<channels::TrustWrites>,
    #[cfg(test)] hooks: &TestHooks,
) -> Result<remote::HostKey, String> {
    if let Some(error) = identity_state.unavailable_error() {
        return Err(error.to_owned());
    }
    if let Some(identity) = &machine.identity {
        return identity.host_key().map_err(String::from);
    }
    #[cfg(test)]
    if let Some(gate) = TestHooks::take(&hooks.identity_save_gate) {
        gate.wait().await;
    }
    let id_store = store.clone();
    let identity = tokio::task::spawn_blocking(move || Identity::load_or_create(id_store.as_ref()))
        .await
        .map_err(|_| "Host identity worker failed".to_owned())?
        .map_err(String::from)?;
    let host_key = identity.host_key().map_err(String::from)?;
    machine.set_identity(Some(identity));
    trust_writes.set_host_identity(
        machine.identity_generation,
        &remote::encode_key(&host_key.public),
    );
    *identity_state = IdentityState::Ready;
    Ok(host_key)
}

#[allow(clippy::too_many_arguments)]
async fn finish_reset_cleanup(
    replacement: Identity,
    machine: &mut Machine,
    identity_state: &mut IdentityState,
    direct_config: &mut direct_config::DirectConfig,
    inbox: &Inbox,
    store: &Arc<dyn SecretStore>,
    root: &std::path::Path,
    events: &crate::events::EventChannel,
    status_tx: &Snapshots,
    direct_status_rx: &mut watch::Receiver<direct_listener::DirectListenerStatus>,
    trust_writes: &Arc<channels::TrustWrites>,
    reset_guard: client::ResetAttemptGuard,
    signout_warning: Option<String>,
) -> Result<RemoteTrust, String> {
    let replacement_host_pub = replacement
        .host_key()
        .ok()
        .map(|key| remote::encode_key(&key.public));
    if let Some(ref host_pub) = replacement_host_pub {
        trust_writes.begin_reset(machine.identity_generation, host_pub);
    }
    emit_device_matches_changed(events, &inbox.match_revision);
    // 1. Delete any leftover Relay enrollment state (idempotent across restart).
    let cleanup_root = root.to_path_buf();
    let cleanup_store = store.clone();
    let enrollment_cleanup = tokio::task::spawn_blocking(move || -> Result<(), &'static str> {
        if let Some(saved) = Saved::peek(&cleanup_root) {
            cleanup_store.delete(&saved.origin)?;
        }
        Saved::delete(&cleanup_root)?;
        Ok(())
    })
    .await
    .map_err(|_| "Remote cleanup worker failed".to_owned())
    .and_then(|res| res.map_err(String::from));

    let failure = match enrollment_cleanup {
        Err(err) => Some(err),
        Ok(()) => {
            // 2. Durably clear old incoming trust before running client cleanup.
            let trust_res: Result<(), String> = async {
                #[cfg(test)]
                if inbox
                    .hooks
                    .fail_reset_trust_save
                    .load(std::sync::atomic::Ordering::Acquire)
                {
                    return Err("Simulated trust save failure during reset".into());
                }
                trust_writes
                    .save_reset(
                        machine.identity_generation,
                        replacement_host_pub.clone(),
                        trust::Trust::default(),
                        root.to_path_buf(),
                    )
                    .await
                    .map(|_| ())
                    .map_err(String::from)
            }
            .await;
            match trust_res {
                Err(err) => Some(err),
                Ok(()) => {
                    #[cfg(test)]
                    if let Some(gate) = TestHooks::take(&inbox.hooks.reset_after_trust_save_gate) {
                        gate.wait().await;
                    }
                    // 3. Clear client keys, directory, cached routes and attachments, verifying
                    //    directory persistence before clearing the pending flag.
                    let client_res = match inbox.client.get() {
                        Some(remote_client) => {
                            remote_client.finish_reset_storage(&reset_guard).await
                        }
                        None => Ok(()),
                    };
                    match client_res {
                        Err(err) => Some(err),
                        Ok(()) => {
                            // 3b. Persist removal of the one-time first-use suggestion marker
                            //     BEFORE clearing `reset_cleanup_pending` so a crash or resumed
                            //     reset never leaves preselection enabled on disk.
                            let cfg_res: Result<(), String> = async {
                                #[cfg(test)]
                                if inbox
                                    .hooks
                                    .fail_reset_direct_config_save
                                    .load(std::sync::atomic::Ordering::Acquire)
                                {
                                    return Err(
                                        "Simulated direct config save failure during reset".into(),
                                    );
                                }
                                let cfg_root = root.to_path_buf();
                                let mut next_cfg = direct_config.clone();
                                tokio::task::spawn_blocking(move || -> Result<(), &'static str> {
                                    let (disk_cfg, _) =
                                        direct_config::DirectConfig::load_checked(&cfg_root)?;
                                    if disk_cfg.tailscale_first_use_suggestion
                                        || next_cfg.tailscale_first_use_suggestion
                                    {
                                        next_cfg.tailscale_first_use_suggestion = false;
                                        next_cfg.save(&cfg_root)?;
                                    }
                                    Ok(())
                                })
                                .await
                                .map_err(|_| "Direct config worker failed".to_owned())?
                                .map_err(String::from)
                            }
                            .await;
                            match cfg_res {
                                Err(err) => Some(err),
                                Ok(()) => {
                                    direct_config.tailscale_first_use_suggestion = false;
                                    // 4. Clear `reset_cleanup_pending` and remove the local marker last.
                                    let mut final_identity = replacement.clone();
                                    final_identity.reset_cleanup_pending = false;
                                    let id_store = store.clone();
                                    let marker_root = root.to_path_buf();
                                    let flag_res: Result<(), String> = async {
                                        #[cfg(test)]
                                        if inbox
                                            .hooks
                                            .fail_reset_flag_clear
                                            .load(std::sync::atomic::Ordering::Acquire)
                                        {
                                            return Err(
                                                "Simulated identity flag clear failure during reset"
                                                    .into(),
                                            );
                                        }
                                        let to_save = final_identity.clone();
                                        tokio::task::spawn_blocking(
                                            move || -> Result<(), &'static str> {
                                                to_save.save(id_store.as_ref())?;
                                                store::ResetPendingFile::delete(&marker_root)
                                            },
                                        )
                                        .await
                                        .map_err(|_| "Host identity worker failed".to_owned())?
                                        .map_err(String::from)
                                    }
                                    .await;
                                    match flag_res {
                                        Err(err) => Some(err),
                                        Ok(()) => {
                                            machine.clear_for_reset();
                                            machine.set_identity(Some(final_identity));
                                            trust_writes.sync_tailscale_policy_generation(
                                                machine.tailscale_policy_generation,
                                            );
                                            machine.status.last_error = signout_warning;
                                            *identity_state = IdentityState::Ready;
                                            reset_guard.commit();
                                            let _ = inbox
                                                .direct_listener
                                                .configure(direct_listener::ListenerTarget {
                                                    lan_enabled: direct_config.lan_enabled,
                                                    tailscale_enabled: direct_config
                                                        .tailscale_enabled,
                                                    port: direct_config.direct_port,
                                                })
                                                .await;
                                            let latest_direct =
                                                direct_status_rx.borrow_and_update().clone();
                                            machine.status.lan = latest_direct.lan;
                                            machine.status.tailscale = latest_direct.tailscale;
                                            machine.status.tailscale_admission =
                                                compute_tailscale_admission_status(
                                                    machine,
                                                    direct_config,
                                                    identity_state,
                                                    trust_writes,
                                                    inbox
                                                        .direct_listener
                                                        .tailscale_tunnel_verified(),
                                                    &HostTailscaleOwnerState::Pending,
                                                );
                                            machine.status.fingerprint = if direct_config
                                                .lan_enabled
                                                || direct_config.tailscale_enabled
                                            {
                                                machine.trust().fingerprint
                                            } else {
                                                None
                                            };
                                            publish(machine, events, status_tx);
                                            emit_device_matches_changed(
                                                events,
                                                &inbox.match_revision,
                                            );
                                            let trust = machine.trust();
                                            events
                                                .emit(remote::REMOTE_IDENTITY_RESET_EVENT, &trust);
                                            return Ok(trust);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    };

    let err = failure.expect("cleanup failure reason");
    let retryable = format!(
        "Remote access reset did not finish ({err}). Retry reset to finish clearing old credentials."
    );
    machine.clear_for_reset();
    machine.set_identity(Some(replacement));
    machine.status.last_error = Some(retryable.clone());
    *identity_state = IdentityState::ResetCleanupPending(retryable.clone());
    reset_guard.leave_pending();
    let _ = inbox
        .direct_listener
        .configure(direct_listener::ListenerTarget {
            lan_enabled: false,
            tailscale_enabled: false,
            port: direct_config.direct_port,
        })
        .await;
    let latest_direct = direct_status_rx.borrow_and_update().clone();
    machine.status.lan = latest_direct.lan;
    machine.status.tailscale = latest_direct.tailscale;
    publish(machine, events, status_tx);
    Err(retryable)
}

#[allow(clippy::too_many_arguments)]
async fn run(
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    events: crate::events::EventChannel,
    status_tx: Snapshots,
    inbox: Arc<Inbox>,
    cancel: CancellationToken,
    clock: Clock,
    client: transport::HttpClient,
) -> Result<(), String> {
    let _ready_guard = ActorReadyGuard {
        flag: inbox.actor_ready.clone(),
        tx: inbox.actor_ready_tx.clone(),
    };
    inbox
        .actor_ready
        .store(false, std::sync::atomic::Ordering::Release);
    inbox.actor_ready_tx.send_replace(false);
    let startup_error = status_tx.status.borrow().last_error.clone();
    let mut rx = inbox.commands.lock().await;
    let mut identity_requests = inbox.identity_requests.lock().await;
    let mut watcher = inbox.watcher.lock().await;
    let mut direct_accepted = inbox.direct_accepted.lock().await;
    let mut direct_status_rx = inbox.direct_listener.subscribe_status();
    let mut power_rx = inbox.signal.subscribe_power();
    let mut wake_released_rx = inbox.wake_released_rx.clone();
    let host_gate = inbox.host_gate.clone();
    #[cfg(test)]
    if let Some(gate) = TestHooks::take(&inbox.hooks.preparation_gate) {
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            _ = gate.wait() => {}
        }
    }
    let prepare_root = root.clone();
    let prepare_store = store.clone();
    let fresh_before_db = inbox
        .fresh_profile_before_db
        .swap(false, std::sync::atomic::Ordering::AcqRel);
    let mut preparation = tokio::task::spawn_blocking(move || -> Result<Prepared, &'static str> {
        // Check secret-only history BEFORE restoring or generating any keys.
        let secrets_empty_for_first_use = if fresh_before_db {
            matches!(prepare_store.get(store::IDENTITY_NAME), Ok(None))
                && matches!(prepare_store.get(store::CLIENT_KEYS_NAME), Ok(None))
        } else {
            false
        };
        let (saved, saved_bad) = Saved::load_checked(&prepare_root)?;
        let (mut direct_config, direct_bad) =
            direct_config::DirectConfig::load_checked(&prepare_root)?;
        let (trust, trust_bad) = trust::Trust::load_checked(&prepare_root)?;
        let pending_file_res = store::ResetPendingFile::load_checked(&prepare_root);
        let reset_marker = store::Identity::check_reset_cleanup_marker(prepare_store.as_ref());
        let restored = store::restore(
            prepare_store.as_ref(),
            saved.as_ref().map(|s| s.origin.as_str()),
            saved.as_ref().map(|s| s.fingerprint.as_str()),
        );
        match restored {
            Ok((Some(identity), _)) if identity.reset_cleanup_pending => {
                // Confirmed pending replacement drives idempotent cleanup even if the local
                // `remote-reset-pending.json` marker was damaged or absent; preserve the on-disk
                // `direct_config.tailscale_first_use_suggestion` value so step 3b persists its
                // removal before clearing `reset_cleanup_pending` (status already hides it).
                Ok(Prepared::PendingReset {
                    identity: Some(identity),
                    direct_config,
                    error: None,
                })
            }
            Err(store::RestoreError::Store(err)) => Err(err),
            Err(store::RestoreError::Recovery(err))
                if pending_file_res.as_ref().is_ok_and(|f| f.is_some())
                    || pending_file_res.is_err()
                    || reset_marker == store::ResetCleanupMarker::Pending =>
            {
                let detail = match pending_file_res {
                    Err(marker_err) if reset_marker != store::ResetCleanupMarker::Pending => {
                        format!(
                            "Could not verify whether a remote access reset is pending ({marker_err}). Retry reset to finish clearing old credentials."
                        )
                    }
                    _ => format!(
                        "Remote access reset did not finish ({err}). Retry reset to finish clearing old credentials."
                    ),
                };
                Ok(Prepared::PendingReset {
                    identity: None,
                    direct_config,
                    error: Some(detail),
                })
            }
            _ if pending_file_res.is_err() => {
                let marker_err = pending_file_res.unwrap_err();
                Ok(Prepared::PendingReset {
                    identity: None,
                    direct_config,
                    error: Some(format!(
                        "Could not verify whether a remote access reset is pending ({marker_err}). Retry reset to finish clearing old credentials."
                    )),
                })
            }
            Ok((None, _)) if pending_file_res.as_ref().is_ok_and(|f| f.is_some()) => {
                // Present reset marker with missing `host-identity` must stay blocked in retryable
                // PendingReset so pre-reset credentials cannot reopen if the replacement vanished.
                Ok(Prepared::PendingReset {
                    identity: None,
                    direct_config,
                    error: Some(
                        "Remote access reset did not finish (host identity is missing). Retry reset to finish clearing old credentials."
                            .into(),
                    ),
                })
            }
            Err(store::RestoreError::Recovery(err)) => {
                let readable_secrets = saved.as_ref().and_then(|s| {
                    store::load_enrollment_secret_readonly(prepare_store.as_ref(), &s.origin)
                });
                direct_config.tailscale_first_use_suggestion = false;
                Ok(Prepared::Recovery {
                    saved,
                    direct_config,
                    readable_secrets,
                    trust,
                    error: err.into(),
                })
            }
            Ok((Some(identity), secrets)) => {
                if let Ok(Some(pending_file)) = pending_file_res {
                    let current_fp = identity
                        .host_key()
                        .map(|key| remote::fingerprint(&key.public))
                        .map_err(|_| "Invalid host identity")?;
                    if current_fp == pending_file.replacement_fingerprint {
                        // Step 3 already cleared trust, client keys, and `reset_cleanup_pending`
                        // before crashing prior to unlinking `remote-reset-pending.json`.
                        log::info!(
                            "remote: removing leftover reset marker after completed cleanup"
                        );
                    } else {
                        // Step 2 crashed after writing `remote-reset-pending.json` and before
                        // replacing `host-identity`; original key and credentials remain intact.
                        log::info!(
                            "remote: removing stale reset marker from aborted pre-replacement reset"
                        );
                    }
                    store::ResetPendingFile::delete(&prepare_root)?;
                }
                Ok(Prepared::Ready {
                    saved,
                    direct_config,
                    identity,
                    secrets,
                    trust,
                })
            }
            Ok((None, None)) => {
                let prior_history_error = if saved.is_some() {
                    Some("Host identity is missing for saved remote enrollment.")
                } else if direct_config.lan_enabled || direct_config.tailscale_enabled {
                    Some("Host identity is missing while a direct listener is enabled.")
                } else if trust.has_host_history() {
                    Some("Host identity is missing while incoming remote trust state exists.")
                } else if saved_bad || direct_bad || trust_bad {
                    Some("Host identity is missing alongside preserved corrupt remote state.")
                } else {
                    None
                };
                if let Some(error) = prior_history_error {
                    let readable_secrets = saved.as_ref().and_then(|s| {
                        store::load_enrollment_secret_readonly(prepare_store.as_ref(), &s.origin)
                    });
                    direct_config.tailscale_first_use_suggestion = false;
                    Ok(Prepared::Recovery {
                        saved,
                        direct_config,
                        readable_secrets,
                        trust,
                        error: error.into(),
                    })
                } else {
                    if secrets_empty_for_first_use && !direct_config.tailscale_first_use_suggestion
                    {
                        direct_config.tailscale_first_use_suggestion = true;
                        if direct_config.save(&prepare_root).is_err() {
                            // Errors default the one-time suggestion to false.
                            direct_config.tailscale_first_use_suggestion = false;
                        }
                    }
                    Ok(Prepared::EligibleForFirstUse {
                        direct_config,
                        trust,
                    })
                }
            }
            Ok((None, Some(secrets))) => {
                direct_config.tailscale_first_use_suggestion = false;
                Ok(Prepared::Recovery {
                    saved,
                    direct_config,
                    readable_secrets: Some(secrets),
                    trust,
                    error: "Host identity is missing for existing enrollment".into(),
                })
            }
        }
    });
    let prepared = loop {
        tokio::select! {
            prepared = &mut preparation => break prepared.map_err(|error| format!("Remote startup worker failed: {error}"))??,
            _ = cancel.cancelled() => return Ok(()),
            envelope = rx.recv(), if startup_error.is_some() => {
                let Some(envelope) = envelope else { return Ok(()); };
                let _ = envelope.reply.send(Err(startup_error.clone().unwrap()));
            }
            req = identity_requests.recv() => {
                if let Some(req) = req {
                    let _ = req.reply.send(None);
                }
            }
        }
    };
    let mut initial_snap = *power_rx.borrow_and_update();
    while !initial_snap.sleeping && *wake_released_rx.borrow_and_update() < initial_snap.generation
    {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            changed = power_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                initial_snap = *power_rx.borrow_and_update();
            }
            changed = wake_released_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                initial_snap = *power_rx.borrow_and_update();
            }
            req = identity_requests.recv() => {
                if let Some(req) = req {
                    let _ = req.reply.send(None);
                }
            }
        }
    }
    let mut applied_gen = initial_snap.generation;
    let mut applied_sleep_gen = initial_snap.last_sleep_gen;
    if initial_snap.sleeping {
        host_gate.mark_parked(initial_snap.generation);
    }
    let trust_writes = &inbox.trust_writes;
    let (mut machine, mut direct_config, initial, mut identity_state, pending_reset_identity) =
        match prepared {
            Prepared::Ready {
                saved,
                direct_config,
                identity,
                secrets,
                trust,
            } => {
                inbox.reset_gate.mark_startup_verified();
                let (mut machine, initial) =
                    Machine::restore_with_sleep(saved, secrets, clock.now(), initial_snap.sleeping);
                machine.set_identity(Some(identity));
                machine.trust = trust;
                if let Some(host_pub) = machine.host_public_key() {
                    let writes = trust_writes.clone();
                    let host_gen = machine.identity_generation;
                    let reconcile_root = root.clone();
                    let mut current_trust = machine.trust.clone();
                    let host_pub_reconcile = host_pub.clone();
                    let reconciled = tokio::task::spawn_blocking(move || {
                        writes.reconcile_on_startup_from_disk(
                            host_gen,
                            &host_pub_reconcile,
                            &reconcile_root,
                            &mut current_trust,
                        );
                        current_trust
                    })
                    .await
                    .map_err(|error| format!("Remote trust reconciliation failed: {error}"))?;
                    machine.trust = reconciled;
                    // #1867 -> #1924 -> #1867 rollback reconciliation: persist any newly derived
                    // Tailscale node blocks before marking the host ready for name pairing.
                    if trust_writes.tailscale_reconciliation_pending() {
                        match trust_writes
                            .reconcile_tailscale_rollback(
                                machine.identity_generation,
                                host_pub.clone(),
                                machine.trust.clone(),
                                root.clone(),
                            )
                            .await
                        {
                            Ok(Some(receipt)) => {
                                trust_writes.reconcile_receipt(&receipt, &mut machine);
                            }
                            Ok(None) => {}
                            Err(err) => {
                                log::warn!(
                                    "remote: Tailscale rollback reconciliation pending ({err}); keeping name pairing unavailable"
                                );
                            }
                        }
                    }
                    // Retry any unsaved Tailscale grant clear across actor restarts so a failed
                    // clear stays restricted, visible, and retryable until it reaches disk.
                    if trust_writes.has_pending_grant_clear() {
                        let policy_gen = machine.tailscale_policy_generation;
                        match trust_writes
                            .persist_tailscale_grant_clear(
                                machine.identity_generation,
                                host_pub,
                                policy_gen,
                                machine.trust.clone(),
                                root.clone(),
                            )
                            .await
                        {
                            Ok(receipt) => {
                                trust_writes.reconcile_receipt(&receipt, &mut machine);
                            }
                            Err(err) => {
                                log::warn!(
                                    "remote: retry of pending Tailscale grant clear failed on startup ({err}); keeping name pairing stopped until cleared"
                                );
                                trust_writes.mark_grant_clear_failed(machine.identity_generation);
                            }
                        }
                    }
                }
                (machine, direct_config, initial, IdentityState::Ready, None)
            }
            Prepared::EligibleForFirstUse {
                direct_config,
                trust,
            } => {
                inbox.reset_gate.mark_startup_verified();
                let (mut machine, initial) =
                    Machine::restore_with_sleep(None, None, clock.now(), initial_snap.sleeping);
                machine.trust = trust;
                (
                    machine,
                    direct_config,
                    initial,
                    IdentityState::EligibleForFirstUse,
                    None,
                )
            }
            Prepared::Recovery {
                saved,
                direct_config,
                readable_secrets,
                trust,
                error,
            } => {
                trust_writes.clear_durable_host_bindings();
                // `remote-reset-pending.json` was verified absent and `host-identity` did not
                // report a pending reset, so working outbound credentials stay usable while
                // incoming access and optional identity learning stay in recovery.
                inbox.reset_gate.mark_startup_verified();
                let mut machine = Machine::restore_recovery(
                    saved,
                    readable_secrets,
                    error.clone(),
                    initial_snap.sleeping,
                );
                machine.trust = trust;
                (
                    machine,
                    direct_config,
                    Vec::new(),
                    IdentityState::Recovery(error),
                    None,
                )
            }
            Prepared::PendingReset {
                identity,
                direct_config,
                error,
            } => {
                inbox.reset_gate.set_blocked(true);
                let (mut machine, _) =
                    Machine::restore_with_sleep(None, None, clock.now(), initial_snap.sleeping);
                let message =
                    error.unwrap_or_else(|| "Remote access reset is still completing.".into());
                machine.set_identity(identity.clone());
                machine.trust = trust::Trust::default();
                machine.status.last_error = Some(message.clone());
                (
                    machine,
                    direct_config,
                    Vec::new(),
                    IdentityState::ResetCleanupPending(message),
                    identity,
                )
            }
        };
    machine.host = remote::HostInfo::current();
    if let Some(name) = &inbox.test_host_name {
        machine.host.hostname = name.clone();
        if machine.status.host_name.is_none() {
            machine.status.host_name = Some(name.clone());
        }
    }
    machine.status.direct_port = direct_config.direct_port;
    machine.status.route_priority = direct_config.route_priority.clone();
    inbox
        .priority_tx
        .send_replace(direct_config.route_priority.clone());
    if matches!(identity_state, IdentityState::Ready)
        && (direct_config.lan_enabled || direct_config.tailscale_enabled)
    {
        machine.status.fingerprint = machine.trust().fingerprint;
    }
    let mut socket = None;
    if let Some(replacement) = pending_reset_identity {
        #[cfg(test)]
        if let Some(gate) = TestHooks::take(&inbox.hooks.reset_cleanup_gate) {
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = gate.wait() => {}
            }
        }
        if let Some(remote_client) = inbox.client.get() {
            let reset_guard = remote_client.begin_reset_attempt().await;
            let _ = finish_reset_cleanup(
                replacement,
                &mut machine,
                &mut identity_state,
                &mut direct_config,
                &inbox,
                &store,
                &root,
                &events,
                &status_tx,
                &mut direct_status_rx,
                trust_writes,
                reset_guard,
                None,
            )
            .await;
        }
    } else {
        let initialized = {
            let initialization = perform(
                &mut machine,
                initial,
                &mut socket,
                &client,
                &store,
                &root,
                &events,
                &status_tx,
                &clock,
                trust_writes,
                &host_gate,
                &mut power_rx,
                &wake_released_rx,
                applied_sleep_gen,
                None,
                #[cfg(test)]
                &inbox.hooks,
            );
            tokio::pin!(initialization);
            loop {
                tokio::select! {
                    result = &mut initialization => break Some(result),
                    _ = cancel.cancelled() => break None,
                    envelope = rx.recv(), if startup_error.is_some() => {
                        let Some(envelope) = envelope else { return Ok(()); };
                        let _ = envelope.reply.send(Err(startup_error.clone().unwrap()));
                    }
                    req = identity_requests.recv() => {
                        if let Some(req) = req {
                            let _ = req.reply.send(None);
                        }
                    }
                }
            }
        };
        match initialized {
            Some(result) => {
                let _ = result?;
            }
            None => {
                close_relay(
                    &mut socket,
                    &host_gate,
                    None,
                    tokio::time::Instant::now() + Duration::from_secs(1),
                )
                .await;
                return Ok(());
            }
        }
    }
    if let Some(error) = startup_error {
        while let Ok(envelope) = rx.try_recv() {
            let _ = envelope.reply.send(Err(error.clone()));
        }
    }
    struct LingerGuard(Arc<crate::companion::LingerStore>);
    impl Drop for LingerGuard {
        fn drop(&mut self) {
            self.0.drop_all();
        }
    }
    struct PairingWindowGuard(pairing_window::PairingWindow);
    impl Drop for PairingWindowGuard {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    let linger = LingerGuard(crate::companion::LingerStore::new());
    let _pairing_window_guard = PairingWindowGuard(inbox.pairing_window.clone());
    let mut pairing_changed = inbox.pairing_window.subscribe();
    let mut pending_start: Option<oneshot::Sender<Result<Reply, String>>> = None;
    let mut channels: Option<channels::Channels> = None;
    let route_usage_cb = {
        let recorder = inbox.route_usage_recorder.clone();
        Arc::new(move |route: remote::RouteKind| {
            if let Some(cb) = recorder.get() {
                (cb)(route);
            }
        }) as channels::RouteUsageRecorder
    };
    let endpoint_provider = inbox.direct_listener.endpoint_provider();
    let mut direct_channels: Option<channels::Channels> = None;
    let allow_direct_listeners = matches!(identity_state, IdentityState::Ready);
    let _ = inbox
        .direct_listener
        .configure(direct_listener::ListenerTarget {
            lan_enabled: allow_direct_listeners && direct_config.lan_enabled,
            tailscale_enabled: allow_direct_listeners && direct_config.tailscale_enabled,
            port: direct_config.direct_port,
        })
        .await;
    let initial_direct_status = direct_status_rx.borrow_and_update().clone();
    machine.status.lan = initial_direct_status.lan;
    let mut last_raw_direct_tailscale = initial_direct_status.tailscale;
    machine.status.tailscale = last_raw_direct_tailscale.clone();
    trust_writes.sync_tailscale_policy_generation(machine.tailscale_policy_generation);
    let mut probe_cache: std::collections::HashMap<String, CachedHostProbe> =
        std::collections::HashMap::new();
    let mut last_ts_binding_gen = initial_direct_status
        .tailscale_binding_generation
        .max(trust_writes.current_tailscale_binding_generation());
    let mut last_ts_probe_gen = initial_direct_status.tailscale_probe_generation;
    let mut last_ts_tunnel_verified = initial_direct_status.tailscale_tunnel_verified;
    let mut host_owner_state = HostTailscaleOwnerState::Pending;
    let mut ts_owner_probe_epoch: u64 = 1;
    let mut next_ts_probe_seq: u64 = 0;
    let mut latest_ts_state_seq: u64 = 0;
    let (ts_probe_tx, mut ts_probe_rx) = mpsc::unbounded_channel::<HostTailscaleProbeDone>();
    // Startup owner verification: a saved grant stays Suspended until an off-actor LocalAPI
    // owner check succeeds (including catching 403 / profile switches at unchanged IP).
    if matches!(identity_state, IdentityState::Ready)
        && (direct_config.tailscale_enabled || trust_writes.tailscale_grant().is_some())
    {
        let epoch = ts_owner_probe_epoch;
        next_ts_probe_seq = next_ts_probe_seq.saturating_add(1);
        let seq = next_ts_probe_seq;
        let policy_gen = machine.tailscale_policy_generation;
        spawn_host_tailscale_probe(
            inbox.tailscale_provider.clone(),
            cancel.clone(),
            ts_probe_tx.clone(),
            move |result| HostTailscaleProbeDone::Background {
                probe_epoch: epoch,
                probe_seq: seq,
                expected_policy_gen: policy_gen,
                result,
            },
        );
    }
    machine.status.tailscale_admission = compute_tailscale_admission_status(
        &machine,
        &direct_config,
        &identity_state,
        trust_writes,
        inbox.direct_listener.tailscale_tunnel_verified(),
        &host_owner_state,
    );
    let mut last_clock: Option<(chrono::DateTime<Utc>, tokio::time::Instant)> = None;
    inbox.identity_generation.store(
        machine.identity_generation,
        std::sync::atomic::Ordering::Release,
    );
    machine.status.pairing_window = inbox.pairing_window.status();
    publish(&machine, &events, &status_tx);
    emit_device_matches_changed(&events, &inbox.match_revision);
    while let Ok(req) = identity_requests.try_recv() {
        let _ = req.reply.send(None);
    }
    inbox
        .actor_ready
        .store(true, std::sync::atomic::Ordering::Release);
    inbox.actor_ready_tx.send_replace(true);
    loop {
        if !reconcile_power(
            &mut machine,
            &mut socket,
            &mut channels,
            &mut direct_channels,
            &linger.0,
            &mut applied_gen,
            &mut applied_sleep_gen,
            &mut last_clock,
            &mut power_rx,
            &mut wake_released_rx,
            &host_gate,
            &client,
            &store,
            &root,
            &events,
            &status_tx,
            &clock,
            trust_writes,
            &cancel,
            #[cfg(test)]
            &inbox.hooks,
        )
        .await?
        {
            return Ok(());
        }
        inbox.pairing_window.recheck_expiry();
        let current_window = inbox.pairing_window.status();
        if machine.status.pairing_window != current_window {
            machine.status.pairing_window = current_window;
            publish(&machine, &events, &status_tx);
        }
        resolve_pending_start(&machine, &mut pending_start);
        let watch_clock = !machine.sleeping
            && !power_rx.borrow().sleeping
            && matches!(
                machine.status.state,
                remote::RemoteState::Connected { .. } | remote::RemoteState::Reconnecting { .. }
            );
        let wait_wall = clock.now();
        let wait_mono = clock.monotonic();
        if watch_clock {
            if let Some((prev_wall, prev_mono)) = last_clock {
                if liveness::wall_gap_jumped(prev_wall, wait_wall, prev_mono, wait_mono, true) {
                    inbox.pairing_window.recheck_expiry();
                    watcher.fire();
                }
            }
        } else {
            last_clock = None;
        }
        let clock_tick = async {
            if watch_clock {
                tokio::time::sleep(liveness::CLOCK_CHECK_INTERVAL).await;
            } else {
                std::future::pending().await
            }
        };
        let deadline = machine.deadline.map(|at| {
            at.signed_duration_since(wait_wall)
                .to_std()
                .unwrap_or_default()
        });
        let delay = async {
            match deadline {
                Some(d) => tokio::time::sleep(d).await,
                None => std::future::pending().await,
            }
        };
        let writer = socket.as_ref().map(|s: &Relay| s.tx.clone());
        let writer_ready = writer
            .as_ref()
            .is_some_and(|tx| tx.capacity() > CONTROL_HEADROOM);
        let socket_close_handle = socket.as_ref().map(|s| s.close_handle.clone());
        let (stream, task) = match socket.as_mut() {
            Some(s) => (Some(&mut s.stream), Some(&mut s.task)),
            None => (None, None),
        };
        let read = async {
            match stream {
                Some(s) => s.next().await,
                None => std::future::pending().await,
            }
        };
        enum Wake {
            Step(Input, Option<oneshot::Sender<Result<Reply, String>>>),
            IdentityRequest(ClientIdentityRequest),
            SocketLost(transport::Failure),
            PowerChanged,
            PairingWindowChanged,
            DirectStatusChanged,
            DirectAccepted(Box<direct_listener::AcceptedDirect>),
            DirectChannel(channels::Event),
            HostTailscaleProbe(Box<HostTailscaleProbeDone>),
            Probe,
            Trust(Box<channels::Completion>),
            TrustReceipt(Box<channels::SaveReceipt>),
            Channel(channels::Event),
            Continue,
            Closed,
        }
        let wake = tokio::select! {
            _ = cancel.cancelled() => Wake::Step(Input::Command(Command::Shutdown), None),
            changed = power_rx.changed() => {
                if changed.is_err() {
                    Wake::Closed
                } else {
                    Wake::PowerChanged
                }
            }
            _ = async {
                if pairing_changed.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            } => {
                let _ = *pairing_changed.borrow_and_update();
                Wake::PairingWindowChanged
            }
            _ = async {
                if direct_status_rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            } => {
                let _ = direct_status_rx.borrow_and_update();
                Wake::DirectStatusChanged
            }
            conn = async {
                match direct_accepted.recv().await {
                    Some(conn) => conn,
                    None => std::future::pending().await,
                }
            } => Wake::DirectAccepted(Box::new(conn)),
            event = async {
                match &mut direct_channels {
                    Some(routes) => routes.next().await,
                    None => std::future::pending().await,
                }
            } => Wake::DirectChannel(event),
            done = async {
                match ts_probe_rx.recv().await {
                    Some(done) => done,
                    None => std::future::pending().await,
                }
            } => Wake::HostTailscaleProbe(Box::new(done)),
            envelope = rx.recv() => match envelope {
                Some(e) => Wake::Step(Input::Command(e.command), Some(e.reply)),
                None => Wake::Closed,
            },
            req = async {
                match identity_requests.recv().await {
                    Some(req) => req,
                    None => std::future::pending().await,
                }
            } => Wake::IdentityRequest(req),
            _ = delay => Wake::Step(Input::Deadline, None),
            _ = watcher.next() => Wake::Probe,
            _ = clock_tick => Wake::Continue,
            _ = async { match task { Some(task) => { let _ = task.await; }, None => std::future::pending().await } } => {
                let snap = *power_rx.borrow();
                if socket_close_handle.as_ref().is_some_and(|h| h.sleep_gen() > applied_sleep_gen)
                    || snap.sleeping
                    || snap.last_sleep_gen > applied_sleep_gen
                {
                    Wake::PowerChanged
                } else {
                    Wake::SocketLost(transport::Failure::network())
                }
            },
            _ = async { match &writer { Some(tx) => { let _ = tx.reserve_many(CONTROL_HEADROOM + 1).await; }, None => std::future::pending().await } }, if !writer_ready => Wake::Continue,
            completion = trust_writes.next() => Wake::Trust(Box::new(completion)),
            receipt = trust_writes.next_receipt() => Wake::TrustReceipt(Box::new(receipt)),
            event = async {
                match &mut channels { Some(routes) => routes.next().await, None => std::future::pending().await }
            }, if writer_ready => Wake::Channel(event),
            frame = read => {
                let power_interrupted = || {
                    let snap = *power_rx.borrow();
                    socket_close_handle.as_ref().is_some_and(|h| h.sleep_gen() > applied_sleep_gen)
                        || snap.sleeping
                        || snap.last_sleep_gen > applied_sleep_gen
                };
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        let mut failure = None;
                        if text.len() <= remote::MAX_CONTROL_SIZE && matches!(machine.status.state, remote::RemoteState::Connected { .. }) {
                            match serde_json::from_str::<remote::Control>(&text) {
                                Ok(remote::Control::ChannelOpen { channel }) => {
                                    if !matches!(identity_state, IdentityState::Ready) {
                                        let frames = [
                                            Message::Binary(
                                                runner_core::companion::channel::wrap(
                                                    channel,
                                                    &runner_core::companion::channel::Reject::NoPin
                                                        .frame(),
                                                )
                                                .into(),
                                            ),
                                            channels::close_message(channel),
                                        ];
                                        failure = send_frames(&socket, frames).err();
                                    } else {
                                        let writes = trust_writes.clone();
                                        let routes = channels.get_or_insert_with(|| {
                                            let mut pool = channels::Channels::new(
                                                writes,
                                                inbox.companion.clone(),
                                                linger.0.clone(),
                                            );
                                            #[cfg(any(test, feature = "test-support"))]
                                            if let Some(features) = &inbox.test_features {
                                                pool.features = features.clone();
                                            }
                                            pool.set_endpoint_provider(endpoint_provider.clone());
                                            pool.set_route_usage_recorder(Some(
                                                route_usage_cb.clone(),
                                            ));
                                            pool
                                        });
                                        if let Err(reason) = routes.open(channel, &machine) {
                                            let frames = [
                                                Message::Binary(
                                                    runner_core::companion::channel::wrap(
                                                        channel,
                                                        &reason.frame(),
                                                    )
                                                    .into(),
                                                ),
                                                channels::close_message(channel),
                                            ];
                                            failure = send_frames(&socket, frames).err();
                                        }
                                    }
                                }
                                Ok(remote::Control::ChannelClosed { channel }) => {
                                    if let Some(routes) = &mut channels { routes.closed(channel); }
                                }
                                _ => {}
                            }
                        }
                        match failure {
                            Some(_) if power_interrupted() => Wake::PowerChanged,
                            Some(failure) => Wake::SocketLost(failure),
                            None => Wake::Step(Input::Text(text.to_string()), None),
                        }
                    },
                    Some(Ok(Message::Close(frame))) => {
                        let code = frame.map(|f| u16::from(f.code)).unwrap_or(1006);
                        let retry = remote::close_action(code);
                        let authoritative_stop = matches!(retry, remote::Retry::Stop(_));
                        if !authoritative_stop && power_interrupted() {
                            Wake::PowerChanged
                        } else {
                            log::info!("remote close: {code}");
                            let failure = transport::Failure {
                                retry,
                                message: format!("Remote connection closed ({code})."),
                                code: "unknown".into(),
                            };
                            if code == 1006 {
                                Wake::SocketLost(failure)
                            } else {
                                Wake::Step(Input::Failure(failure), None)
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_))) => {
                        if let Some(writer) = &writer { let _ = writer.try_send(Write::Flush); }
                        Wake::Step(Input::Frame, None)
                    },
                    Some(Ok(Message::Pong(_))) => Wake::Step(Input::Frame, None),
                    Some(Ok(Message::Binary(bytes))) => {
                        let mut lost = None;
                        if let (Some(routes), Some((id, frame))) = (&mut channels, runner_core::companion::channel::unwrap(&bytes)) {
                            if !routes.feed(id, frame) {
                                channels::sync_devices(
                                    &mut machine,
                                    Some(routes),
                                    direct_channels.as_ref(),
                                );
                                publish(&machine, &events, &status_tx);
                                if let Err(failure) = send_frames(&socket, [channels::close_message(id)]) { lost = Some(failure); }
                            }
                        }
                        match lost {
                            Some(_) if power_interrupted() => Wake::PowerChanged,
                            Some(failure) => Wake::SocketLost(failure),
                            None => Wake::Step(Input::Frame, None),
                        }
                    }
                    Some(Ok(_)) => Wake::Step(Input::Frame, None),
                    _ => {
                        if power_interrupted() {
                            Wake::PowerChanged
                        } else {
                            Wake::SocketLost(transport::Failure::network())
                        }
                    }
                }
            }
        };
        let after_wall = clock.now();
        let after_mono = clock.monotonic();
        if watch_clock && !machine.sleeping && !power_rx.borrow().sleeping {
            if liveness::clock_jumped(wait_wall, after_wall, wait_mono, after_mono, true) {
                watcher.fire();
            }
            last_clock = Some((after_wall, after_mono));
        }
        let (input, reply) = match wake {
            Wake::Closed => {
                if let Some(routes) = &mut direct_channels {
                    routes.clear();
                }
                close_relay(
                    &mut socket,
                    &host_gate,
                    None,
                    tokio::time::Instant::now() + Duration::from_secs(1),
                )
                .await;
                return Ok(());
            }
            Wake::Continue | Wake::PowerChanged => {
                if power_rx.borrow().sleeping {
                    ts_owner_probe_epoch = ts_owner_probe_epoch.saturating_add(1);
                    probe_cache.clear();
                    host_owner_state = HostTailscaleOwnerState::Pending;
                }
                inbox.pairing_window.recheck_expiry();
                continue;
            }
            Wake::PairingWindowChanged => {
                machine.status.pairing_window = inbox.pairing_window.status();
                publish(&machine, &events, &status_tx);
                continue;
            }
            Wake::DirectStatusChanged => {
                let next_direct = direct_status_rx.borrow().clone();
                let prev_window = machine.status.pairing_window.clone();
                let prev_admission = machine.status.tailscale_admission.clone();
                let prev_ts_displayed = machine.status.tailscale.clone();
                let ts_changed = last_raw_direct_tailscale != next_direct.tailscale;
                let direct_changed = machine.status.lan != next_direct.lan || ts_changed;
                let current_ts_gen = next_direct
                    .tailscale_binding_generation
                    .max(trust_writes.current_tailscale_binding_generation());
                let probe_gen_changed = next_direct.tailscale_probe_generation != last_ts_probe_gen;
                let tunnel_verified_changed =
                    next_direct.tailscale_tunnel_verified != last_ts_tunnel_verified;
                if direct_changed {
                    machine.status.lan = next_direct.lan;
                    last_raw_direct_tailscale = next_direct.tailscale;
                }
                let mut should_reprobe = false;
                if ts_changed || current_ts_gen != last_ts_binding_gen || tunnel_verified_changed {
                    last_ts_binding_gen = current_ts_gen;
                    last_ts_tunnel_verified = next_direct.tailscale_tunnel_verified;
                    ts_owner_probe_epoch = ts_owner_probe_epoch.saturating_add(1);
                    probe_cache.clear();
                    let next_policy = machine.advance_tailscale_policy_generation();
                    trust_writes.sync_tailscale_policy_generation(next_policy);
                    if let Some(routes) = &mut direct_channels {
                        routes.cancel_pending_tailscale();
                    }
                    // Never activate a saved grant across a Tailscale listener transition or
                    // rebind until a fresh live owner probe succeeds.
                    host_owner_state = HostTailscaleOwnerState::Pending;
                    should_reprobe = matches!(identity_state, IdentityState::Ready)
                        && (matches!(
                            last_raw_direct_tailscale,
                            remote::TailscaleListenerStatus::Listening { .. }
                        ) || trust_writes.tailscale_grant().is_some());
                } else if probe_gen_changed {
                    // Refresh at unchanged IP (rebind/check-again/wake): re-verify owner off-actor
                    // so same-IP profile switches and 403 denials are caught promptly.
                    should_reprobe = matches!(identity_state, IdentityState::Ready)
                        && (direct_config.tailscale_enabled
                            || trust_writes.tailscale_grant().is_some());
                }
                last_ts_probe_gen = next_direct.tailscale_probe_generation;
                if should_reprobe {
                    let epoch = ts_owner_probe_epoch;
                    next_ts_probe_seq = next_ts_probe_seq.saturating_add(1);
                    let seq = next_ts_probe_seq;
                    let policy_gen = machine.tailscale_policy_generation;
                    spawn_host_tailscale_probe(
                        inbox.tailscale_provider.clone(),
                        cancel.clone(),
                        ts_probe_tx.clone(),
                        move |result| HostTailscaleProbeDone::Background {
                            probe_epoch: epoch,
                            probe_seq: seq,
                            expected_policy_gen: policy_gen,
                            result,
                        },
                    );
                }
                apply_verified_tailscale_dns(
                    &mut machine,
                    &last_raw_direct_tailscale,
                    &host_owner_state,
                );
                machine.status.tailscale_admission = compute_tailscale_admission_status(
                    &machine,
                    &direct_config,
                    &identity_state,
                    trust_writes,
                    inbox.direct_listener.tailscale_tunnel_verified(),
                    &host_owner_state,
                );
                reconcile_pairing_window(
                    &mut machine,
                    &direct_config,
                    &inbox.pairing_window,
                    &root,
                    trust_writes,
                )
                .await
                .map_err(String::from)?;
                if direct_changed
                    || machine.status.tailscale != prev_ts_displayed
                    || machine.status.pairing_window != prev_window
                    || machine.status.tailscale_admission != prev_admission
                {
                    publish(&machine, &events, &status_tx);
                }
                continue;
            }
            Wake::HostTailscaleProbe(done) => {
                let done = *done;
                let prev_ts_displayed = machine.status.tailscale.clone();
                let prev_admission = machine.status.tailscale_admission.clone();
                match done {
                    HostTailscaleProbeDone::Background {
                        probe_epoch,
                        probe_seq,
                        expected_policy_gen,
                        result,
                    } => {
                        if probe_epoch != ts_owner_probe_epoch
                            || expected_policy_gen != machine.tailscale_policy_generation
                            || is_out_of_order_stale_probe(
                                probe_seq,
                                latest_ts_state_seq,
                                &host_owner_state,
                                &result,
                            )
                            || !matches!(identity_state, IdentityState::Ready)
                        {
                            continue;
                        }
                        latest_ts_state_seq = latest_ts_state_seq.max(probe_seq);
                        match result {
                            Ok((verified, tunnel_check)) => {
                                let grant_changed =
                                    trust_writes.tailscale_grant().is_some_and(|grant| {
                                        verified.scope.compare_to_grant(&grant.scope())
                                            == tailscale::ScopeComparison::ConfirmedChange
                                    });
                                if grant_changed {
                                    spawn_async_tailscale_grant_clear(
                                        &mut machine,
                                        trust_writes,
                                        &mut direct_channels,
                                        &mut ts_owner_probe_epoch,
                                        &mut probe_cache,
                                        &root,
                                    );
                                } else if host_owner_scope_changed(
                                    &host_owner_state,
                                    &verified.scope,
                                ) {
                                    invalidate_tailscale_probe_and_policy(
                                        &mut machine,
                                        trust_writes,
                                        &mut direct_channels,
                                        &mut ts_owner_probe_epoch,
                                        &mut probe_cache,
                                    );
                                }
                                if let Err(tunnel_err) = tunnel_check {
                                    invalidate_tailscale_probe_and_policy(
                                        &mut machine,
                                        trust_writes,
                                        &mut direct_channels,
                                        &mut ts_owner_probe_epoch,
                                        &mut probe_cache,
                                    );
                                    let (reason, message) = map_tailscale_unavailable(tunnel_err);
                                    host_owner_state =
                                        HostTailscaleOwnerState::Unavailable { reason, message };
                                } else {
                                    host_owner_state = HostTailscaleOwnerState::Verified {
                                        scope: verified.scope,
                                        magic_dns_name: (!verified.magic_dns_name.is_empty())
                                            .then_some(verified.magic_dns_name),
                                    };
                                }
                            }
                            Err(err) => {
                                // Invalidate old probe tokens, pending probes/reviews, and policy
                                // revisions on owner-check loss so stale successes cannot
                                // reactivate status, issue a probe_ref, or save permission.
                                invalidate_tailscale_probe_and_policy(
                                    &mut machine,
                                    trust_writes,
                                    &mut direct_channels,
                                    &mut ts_owner_probe_epoch,
                                    &mut probe_cache,
                                );
                                let (reason, message) = map_tailscale_unavailable(err);
                                host_owner_state =
                                    HostTailscaleOwnerState::Unavailable { reason, message };
                            }
                        }
                        apply_verified_tailscale_dns(
                            &mut machine,
                            &last_raw_direct_tailscale,
                            &host_owner_state,
                        );
                        machine.status.tailscale_admission = compute_tailscale_admission_status(
                            &machine,
                            &direct_config,
                            &identity_state,
                            trust_writes,
                            inbox.direct_listener.tailscale_tunnel_verified(),
                            &host_owner_state,
                        );
                        if machine.status.tailscale != prev_ts_displayed
                            || machine.status.tailscale_admission != prev_admission
                        {
                            publish(&machine, &events, &status_tx);
                        }
                    }
                    HostTailscaleProbeDone::ProbeCommand {
                        probe_epoch,
                        probe_seq,
                        expected_policy_gen,
                        result,
                        reply,
                    } => {
                        let now_inst = tokio::time::Instant::now();
                        probe_cache.retain(|_, entry| entry.expires_at > now_inst);
                        if let Some(err) = identity_state.unavailable_error() {
                            let reason = if identity_state.is_reset_pending() {
                                remote::TailscaleOwnerUnavailableReason::ResetPending
                            } else {
                                remote::TailscaleOwnerUnavailableReason::Unavailable
                            };
                            machine.status.tailscale_admission = compute_tailscale_admission_status(
                                &machine,
                                &direct_config,
                                &identity_state,
                                trust_writes,
                                inbox.direct_listener.tailscale_tunnel_verified(),
                                &host_owner_state,
                            );
                            let probe = remote::TailscaleAdmissionProbe {
                                listener_enabled: direct_config.tailscale_enabled,
                                direct_port: direct_config.direct_port,
                                first_use_suggestion: machine
                                    .status
                                    .tailscale_admission
                                    .first_use_suggestion,
                                saved_allowed: machine.status.tailscale_admission.saved_allowed,
                                effective: machine.status.tailscale_admission.clone(),
                                verified_owner: None,
                                unavailable_reason: Some(reason),
                                unavailable_message: Some(err.to_owned()),
                            };
                            if let Some(reply) = reply {
                                let _ = reply.send(Ok(Reply::TailscaleProbe(Box::new(probe))));
                            }
                            continue;
                        }
                        if trust_writes.tailscale_history_unreadable()
                            || trust_writes.tailscale_reconciliation_pending()
                        {
                            machine.status.tailscale_admission = compute_tailscale_admission_status(
                                &machine,
                                &direct_config,
                                &identity_state,
                                trust_writes,
                                inbox.direct_listener.tailscale_tunnel_verified(),
                                &host_owner_state,
                            );
                            let probe = remote::TailscaleAdmissionProbe {
                                listener_enabled: direct_config.tailscale_enabled,
                                direct_port: direct_config.direct_port,
                                first_use_suggestion: machine
                                    .status
                                    .tailscale_admission
                                    .first_use_suggestion,
                                saved_allowed: false,
                                effective: machine.status.tailscale_admission.clone(),
                                verified_owner: None,
                                unavailable_reason: Some(
                                    remote::TailscaleOwnerUnavailableReason::TrustHistoryUnavailable,
                                ),
                                unavailable_message: Some(
                                    "Tailscale name-pairing history could not be verified. Use a pairing link or reset remote identity to recover."
                                        .into(),
                                ),
                            };
                            if let Some(reply) = reply {
                                let _ = reply.send(Ok(Reply::TailscaleProbe(Box::new(probe))));
                            }
                            continue;
                        }
                        let stale_epoch = probe_epoch != ts_owner_probe_epoch
                            || expected_policy_gen != machine.tailscale_policy_generation
                            || is_out_of_order_stale_probe(
                                probe_seq,
                                latest_ts_state_seq,
                                &host_owner_state,
                                &result,
                            );
                        let (verified_owner, unavailable_reason, unavailable_message) =
                            if stale_epoch {
                                (
                                    None,
                                    Some(remote::TailscaleOwnerUnavailableReason::Unavailable),
                                    Some(
                                        "Tailscale state changed while verifying. Check again."
                                            .into(),
                                    ),
                                )
                            } else {
                                latest_ts_state_seq = latest_ts_state_seq.max(probe_seq);
                                match result {
                                    Ok((verified, tunnel_check)) => {
                                        let grant_changed =
                                            trust_writes.tailscale_grant().is_some_and(|grant| {
                                                verified.scope.compare_to_grant(&grant.scope())
                                                    == tailscale::ScopeComparison::ConfirmedChange
                                            });
                                        if grant_changed {
                                            spawn_async_tailscale_grant_clear(
                                                &mut machine,
                                                trust_writes,
                                                &mut direct_channels,
                                                &mut ts_owner_probe_epoch,
                                                &mut probe_cache,
                                                &root,
                                            );
                                        } else if host_owner_scope_changed(
                                            &host_owner_state,
                                            &verified.scope,
                                        ) {
                                            invalidate_tailscale_probe_and_policy(
                                                &mut machine,
                                                trust_writes,
                                                &mut direct_channels,
                                                &mut ts_owner_probe_epoch,
                                                &mut probe_cache,
                                            );
                                        }
                                        if let Err(tunnel_err) = tunnel_check {
                                            invalidate_tailscale_probe_and_policy(
                                                &mut machine,
                                                trust_writes,
                                                &mut direct_channels,
                                                &mut ts_owner_probe_epoch,
                                                &mut probe_cache,
                                            );
                                            let (reason, msg) =
                                                map_tailscale_unavailable(tunnel_err);
                                            host_owner_state =
                                                HostTailscaleOwnerState::Unavailable {
                                                    reason,
                                                    message: msg.clone(),
                                                };
                                            (None, Some(reason), Some(msg))
                                        } else {
                                            host_owner_state = HostTailscaleOwnerState::Verified {
                                                scope: verified.scope.clone(),
                                                magic_dns_name: (!verified
                                                    .magic_dns_name
                                                    .is_empty())
                                                .then(|| verified.magic_dns_name.clone()),
                                            };
                                            if probe_cache.len() >= HOST_PROBE_CACHE_MAX {
                                                if let Some(oldest_key) = probe_cache
                                                    .iter()
                                                    .min_by_key(|(_, entry)| entry.expires_at)
                                                    .map(|(key, _)| key.clone())
                                                {
                                                    probe_cache.remove(&oldest_key);
                                                }
                                            }
                                            let token = random_opaque_token();
                                            let display_name =
                                                if !verified.owner_display_name.is_empty() {
                                                    verified.owner_display_name.clone()
                                                } else {
                                                    verified.display_owner()
                                                };
                                            let login_name = (!verified.owner_login.is_empty())
                                                .then(|| verified.owner_login.clone());
                                            let magic_dns_name =
                                                (!verified.magic_dns_name.is_empty())
                                                    .then(|| verified.magic_dns_name.clone());
                                            probe_cache.insert(
                                                token.clone(),
                                                CachedHostProbe {
                                                    verified,
                                                    expires_at: tokio::time::Instant::now()
                                                        + HOST_PROBE_TTL,
                                                },
                                            );
                                            (
                                                Some(remote::TailscaleVerifiedOwnerInfo {
                                                    display_name,
                                                    login_name,
                                                    magic_dns_name,
                                                    probe_ref: remote::Secret(token),
                                                }),
                                                None,
                                                None,
                                            )
                                        }
                                    }
                                    Err(err) => {
                                        invalidate_tailscale_probe_and_policy(
                                            &mut machine,
                                            trust_writes,
                                            &mut direct_channels,
                                            &mut ts_owner_probe_epoch,
                                            &mut probe_cache,
                                        );
                                        let (reason, msg) = map_tailscale_unavailable(err);
                                        host_owner_state = HostTailscaleOwnerState::Unavailable {
                                            reason,
                                            message: msg.clone(),
                                        };
                                        (None, Some(reason), Some(msg))
                                    }
                                }
                            };
                        apply_verified_tailscale_dns(
                            &mut machine,
                            &last_raw_direct_tailscale,
                            &host_owner_state,
                        );
                        machine.status.tailscale_admission = compute_tailscale_admission_status(
                            &machine,
                            &direct_config,
                            &identity_state,
                            trust_writes,
                            inbox.direct_listener.tailscale_tunnel_verified(),
                            &host_owner_state,
                        );
                        publish(&machine, &events, &status_tx);
                        let probe = remote::TailscaleAdmissionProbe {
                            listener_enabled: direct_config.tailscale_enabled,
                            direct_port: direct_config.direct_port,
                            first_use_suggestion: machine
                                .status
                                .tailscale_admission
                                .first_use_suggestion,
                            saved_allowed: machine.status.tailscale_admission.saved_allowed,
                            effective: machine.status.tailscale_admission.clone(),
                            verified_owner,
                            unavailable_reason,
                            unavailable_message,
                        };
                        if let Some(reply) = reply {
                            let _ = reply.send(Ok(Reply::TailscaleProbe(Box::new(probe))));
                        }
                    }
                    HostTailscaleProbeDone::SetAdmissionVerify {
                        probe_epoch,
                        probe_seq,
                        expected_policy_gen,
                        enable_listener,
                        port,
                        expected_scope,
                        result,
                        reply,
                    } => {
                        if let Some(err) = identity_state.unavailable_error() {
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(err.to_owned()));
                            }
                            continue;
                        }
                        if trust_writes.tailscale_history_unreadable()
                            || trust_writes.tailscale_reconciliation_pending()
                        {
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(
                                    "Tailscale name-pairing history could not be verified. Use a pairing link or reset remote identity to recover."
                                        .into(),
                                ));
                            }
                            continue;
                        }
                        if trust_writes.has_failed_grant_clear() {
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(
                                    "An earlier Tailscale disable has not been saved yet. Retry turning off pairing by name first."
                                        .into(),
                                ));
                            }
                            continue;
                        }
                        if probe_epoch != ts_owner_probe_epoch
                            || expected_policy_gen != machine.tailscale_policy_generation
                            || is_out_of_order_stale_probe(
                                probe_seq,
                                latest_ts_state_seq,
                                &host_owner_state,
                                &result,
                            )
                        {
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(
                                    "Tailscale settings changed while verifying. Review the verified owner and try again."
                                        .into(),
                                ));
                            }
                            continue;
                        }
                        latest_ts_state_seq = latest_ts_state_seq.max(probe_seq);
                        let (live, tunnel_check) = match result {
                            Ok(pair) => pair,
                            Err(err) => {
                                invalidate_tailscale_probe_and_policy(
                                    &mut machine,
                                    trust_writes,
                                    &mut direct_channels,
                                    &mut ts_owner_probe_epoch,
                                    &mut probe_cache,
                                );
                                let (reason, msg) = map_tailscale_unavailable(err);
                                host_owner_state = HostTailscaleOwnerState::Unavailable {
                                    reason,
                                    message: msg.clone(),
                                };
                                apply_verified_tailscale_dns(
                                    &mut machine,
                                    &last_raw_direct_tailscale,
                                    &host_owner_state,
                                );
                                machine.status.tailscale_admission =
                                    compute_tailscale_admission_status(
                                        &machine,
                                        &direct_config,
                                        &identity_state,
                                        trust_writes,
                                        inbox.direct_listener.tailscale_tunnel_verified(),
                                        &host_owner_state,
                                    );
                                publish(&machine, &events, &status_tx);
                                if let Some(reply) = reply {
                                    let _ = reply.send(Err(msg));
                                }
                                continue;
                            }
                        };
                        let grant_changed = trust_writes.tailscale_grant().is_some_and(|grant| {
                            live.scope.compare_to_grant(&grant.scope())
                                == tailscale::ScopeComparison::ConfirmedChange
                        });
                        if grant_changed {
                            spawn_async_tailscale_grant_clear(
                                &mut machine,
                                trust_writes,
                                &mut direct_channels,
                                &mut ts_owner_probe_epoch,
                                &mut probe_cache,
                                &root,
                            );
                        } else if host_owner_scope_changed(&host_owner_state, &live.scope) {
                            invalidate_tailscale_probe_and_policy(
                                &mut machine,
                                trust_writes,
                                &mut direct_channels,
                                &mut ts_owner_probe_epoch,
                                &mut probe_cache,
                            );
                        }
                        if live.scope.compare_to_grant(&expected_scope)
                            != tailscale::ScopeComparison::Matches
                        {
                            invalidate_tailscale_probe_and_policy(
                                &mut machine,
                                trust_writes,
                                &mut direct_channels,
                                &mut ts_owner_probe_epoch,
                                &mut probe_cache,
                            );
                            host_owner_state = match tunnel_check {
                                Ok(()) => HostTailscaleOwnerState::Verified {
                                    scope: live.scope,
                                    magic_dns_name: (!live.magic_dns_name.is_empty())
                                        .then_some(live.magic_dns_name),
                                },
                                Err(tunnel_err) => {
                                    let (reason, message) = map_tailscale_unavailable(tunnel_err);
                                    HostTailscaleOwnerState::Unavailable { reason, message }
                                }
                            };
                            apply_verified_tailscale_dns(
                                &mut machine,
                                &last_raw_direct_tailscale,
                                &host_owner_state,
                            );
                            machine.status.tailscale_admission = compute_tailscale_admission_status(
                                &machine,
                                &direct_config,
                                &identity_state,
                                trust_writes,
                                inbox.direct_listener.tailscale_tunnel_verified(),
                                &host_owner_state,
                            );
                            publish(&machine, &events, &status_tx);
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(
                                    "The active Tailscale owner changed before confirmation. Review the current owner and try again."
                                        .into(),
                                ));
                            }
                            continue;
                        }
                        if let Err(tunnel_err) = tunnel_check {
                            invalidate_tailscale_probe_and_policy(
                                &mut machine,
                                trust_writes,
                                &mut direct_channels,
                                &mut ts_owner_probe_epoch,
                                &mut probe_cache,
                            );
                            let (reason, msg) = map_tailscale_unavailable(tunnel_err);
                            host_owner_state = HostTailscaleOwnerState::Unavailable {
                                reason,
                                message: msg.clone(),
                            };
                            apply_verified_tailscale_dns(
                                &mut machine,
                                &last_raw_direct_tailscale,
                                &host_owner_state,
                            );
                            machine.status.tailscale_admission = compute_tailscale_admission_status(
                                &machine,
                                &direct_config,
                                &identity_state,
                                trust_writes,
                                inbox.direct_listener.tailscale_tunnel_verified(),
                                &host_owner_state,
                            );
                            publish(&machine, &events, &status_tx);
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(msg));
                            }
                            continue;
                        }
                        match apply_tailscale_admission_commit(
                            enable_listener,
                            port,
                            Some(live),
                            &mut machine,
                            &mut identity_state,
                            &mut direct_config,
                            &mut last_raw_direct_tailscale,
                            &mut last_ts_binding_gen,
                            &mut last_ts_probe_gen,
                            &mut last_ts_tunnel_verified,
                            &mut host_owner_state,
                            &mut ts_owner_probe_epoch,
                            &mut probe_cache,
                            &inbox,
                            &store,
                            &root,
                            &events,
                            &status_tx,
                            &mut direct_status_rx,
                            trust_writes,
                            &linger.0,
                            &mut channels,
                            &mut direct_channels,
                            &clock,
                            &cancel,
                        )
                        .await
                        {
                            Ok(Ok(set_res)) => {
                                if let Some(reply) = reply {
                                    let _ = reply
                                        .send(Ok(Reply::TailscaleAdmissionSet(Box::new(set_res))));
                                }
                            }
                            Ok(Err(err)) => {
                                if let Some(reply) = reply {
                                    let _ = reply.send(Err(err));
                                }
                            }
                            Err(fatal) => return Err(fatal),
                        }
                    }
                }
                continue;
            }
            Wake::IdentityRequest(req) => {
                if req.reply.is_closed()
                    || tokio::time::Instant::now() >= req.deadline
                    || machine.sleeping
                    || power_rx.borrow().sleeping
                {
                    continue;
                }
                let result = if let Some(identity) = &machine.identity {
                    if identity_state.unavailable_error().is_some() {
                        None
                    } else {
                        identity
                            .host_key()
                            .ok()
                            .map(|key| (key, machine.identity_generation))
                    }
                } else {
                    let ensure = ensure_host_identity(
                        &mut machine,
                        &mut identity_state,
                        &store,
                        trust_writes,
                        #[cfg(test)]
                        &inbox.hooks,
                    );
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            if let Some(routes) = &mut direct_channels {
                                routes.clear();
                            }
                            close_relay(
                                &mut socket,
                                &host_gate,
                                None,
                                tokio::time::Instant::now() + Duration::from_secs(1),
                            )
                            .await;
                            return Ok(());
                        }
                        res = ensure => res.ok().map(|key| (key, machine.identity_generation)),
                    }
                };
                let _ = req.reply.send(result);
                continue;
            }
            Wake::DirectAccepted(conn) => {
                let conn = *conn;
                let route_enabled = matches!(identity_state, IdentityState::Ready)
                    && match conn.route {
                        remote::RouteKind::Lan => direct_config.lan_enabled,
                        remote::RouteKind::Tailscale => direct_config.tailscale_enabled,
                        remote::RouteKind::Relay => false,
                    };
                if route_enabled
                    && !machine.sleeping
                    && !power_rx.borrow().sleeping
                    && !conn.binding_cancel.is_cancelled()
                    && tokio::time::Instant::now() < conn.deadline
                {
                    let writes = trust_writes.clone();
                    let routes = direct_channels.get_or_insert_with(|| {
                        let mut pool = channels::Channels::new(
                            writes,
                            inbox.companion.clone(),
                            linger.0.clone(),
                        );
                        #[cfg(any(test, feature = "test-support"))]
                        if let Some(features) = &inbox.test_features {
                            pool.features = features.clone();
                        }
                        pool.set_endpoint_provider(endpoint_provider.clone());
                        pool.set_route_usage_recorder(Some(route_usage_cb.clone()));
                        pool.set_tailscale_provider(inbox.tailscale_provider.clone());
                        pool
                    });
                    routes.open_direct(conn, &machine);
                }
                continue;
            }
            Wake::DirectChannel(event) => {
                let changed = !matches!(
                    event,
                    channels::Event::Send { .. } | channels::Event::InstallationProof { .. }
                );
                let mut feedback = Vec::new();
                if let Some(routes) = &mut direct_channels {
                    let _ = routes.handle(
                        event,
                        &mut machine,
                        &inbox.pairing_window,
                        &root,
                        &clock,
                        &events,
                    );
                    feedback = routes.take_tailscale_feedback();
                }
                let mut feedback_changed = false;
                for fb in feedback {
                    if fb.confirmed_owner_change {
                        ts_owner_probe_epoch = ts_owner_probe_epoch.saturating_add(1);
                        probe_cache.clear();
                        host_owner_state = match fb.observed_local {
                            Some(local) => HostTailscaleOwnerState::Verified {
                                scope: local.scope,
                                magic_dns_name: (!local.magic_dns_name.is_empty())
                                    .then_some(local.magic_dns_name),
                            },
                            None => HostTailscaleOwnerState::Pending,
                        };
                        feedback_changed = true;
                    } else if let Some(err) = fb.probe_failed {
                        ts_owner_probe_epoch = ts_owner_probe_epoch.saturating_add(1);
                        probe_cache.clear();
                        let (reason, message) = map_tailscale_unavailable(err);
                        host_owner_state = HostTailscaleOwnerState::Unavailable { reason, message };
                        feedback_changed = true;
                    } else if let Some(local) = fb.observed_local {
                        if host_owner_scope_changed(&host_owner_state, &local.scope) {
                            invalidate_tailscale_probe_and_policy(
                                &mut machine,
                                trust_writes,
                                &mut direct_channels,
                                &mut ts_owner_probe_epoch,
                                &mut probe_cache,
                            );
                        }
                        if inbox.direct_listener.tailscale_tunnel_verified()
                            && !matches!(
                                host_owner_state,
                                HostTailscaleOwnerState::Unavailable {
                                    reason: remote::TailscaleOwnerUnavailableReason::IpForwardingEnabled
                                        | remote::TailscaleOwnerUnavailableReason::TunnelVerificationUnavailable,
                                    ..
                                }
                            )
                        {
                            host_owner_state = HostTailscaleOwnerState::Verified {
                                scope: local.scope,
                                magic_dns_name: (!local.magic_dns_name.is_empty())
                                    .then_some(local.magic_dns_name),
                            };
                            feedback_changed = true;
                        }
                    }
                }
                if feedback_changed {
                    apply_verified_tailscale_dns(
                        &mut machine,
                        &last_raw_direct_tailscale,
                        &host_owner_state,
                    );
                    machine.status.tailscale_admission = compute_tailscale_admission_status(
                        &machine,
                        &direct_config,
                        &identity_state,
                        trust_writes,
                        inbox.direct_listener.tailscale_tunnel_verified(),
                        &host_owner_state,
                    );
                }
                if changed || feedback_changed {
                    channels::sync_devices(
                        &mut machine,
                        channels.as_ref(),
                        direct_channels.as_ref(),
                    );
                    machine.status.pairing_window = inbox.pairing_window.status();
                    publish(&machine, &events, &status_tx);
                }
                continue;
            }
            Wake::SocketLost(failure) => {
                invalidate_socket(&client, &socket);
                (Input::Failure(failure), None)
            }
            Wake::Probe => {
                if machine.sleeping || power_rx.borrow().sleeping {
                    continue;
                }
                log::info!("remote: network or proxy change detected; refreshing HTTP clients");
                client.refresh();
                if matches!(identity_state, IdentityState::Ready)
                    && (direct_config.tailscale_enabled || trust_writes.tailscale_grant().is_some())
                {
                    let epoch = ts_owner_probe_epoch;
                    next_ts_probe_seq = next_ts_probe_seq.saturating_add(1);
                    let seq = next_ts_probe_seq;
                    let policy_gen = machine.tailscale_policy_generation;
                    spawn_host_tailscale_probe(
                        inbox.tailscale_provider.clone(),
                        cancel.clone(),
                        ts_probe_tx.clone(),
                        move |result| HostTailscaleProbeDone::Background {
                            probe_epoch: epoch,
                            probe_seq: seq,
                            expected_policy_gen: policy_gen,
                            result,
                        },
                    );
                }
                (Input::Probe, None)
            }
            Wake::Trust(completion) => {
                let completion = *completion;
                let outcome = trust_writes.complete_in_pools(
                    completion,
                    channels.as_mut(),
                    direct_channels.as_mut(),
                    &mut machine,
                    &inbox.pairing_window,
                    &root,
                    &events,
                );
                channels::sync_devices(&mut machine, channels.as_ref(), direct_channels.as_ref());
                machine.status.pairing_window = inbox.pairing_window.status();
                publish(&machine, &events, &status_tx);
                if outcome.private_match_changed {
                    emit_device_matches_changed(&events, &inbox.match_revision);
                }
                continue;
            }
            Wake::TrustReceipt(receipt) => {
                let receipt = *receipt;
                let outcome = trust_writes.reconcile_receipt(&receipt, &mut machine);
                let prev_admission = machine.status.tailscale_admission.clone();
                machine.status.tailscale_admission = compute_tailscale_admission_status(
                    &machine,
                    &direct_config,
                    &identity_state,
                    trust_writes,
                    inbox.direct_listener.tailscale_tunnel_verified(),
                    &host_owner_state,
                );
                if outcome.changed
                    || outcome.tailscale_admission_changed
                    || receipt.tailscale_admission_changed
                    || machine.status.tailscale_admission != prev_admission
                {
                    channels::sync_devices(
                        &mut machine,
                        channels.as_ref(),
                        direct_channels.as_ref(),
                    );
                    publish(&machine, &events, &status_tx);
                }
                if outcome.private_match_changed {
                    emit_device_matches_changed(&events, &inbox.match_revision);
                }
                continue;
            }
            Wake::Channel(event) => {
                let changed = !matches!(
                    event,
                    channels::Event::Send { .. } | channels::Event::InstallationProof { .. }
                );
                let output = channels.as_mut().unwrap().handle(
                    event,
                    &mut machine,
                    &inbox.pairing_window,
                    &root,
                    &clock,
                    &events,
                );
                if changed {
                    channels::sync_devices(
                        &mut machine,
                        channels.as_ref(),
                        direct_channels.as_ref(),
                    );
                    machine.status.pairing_window = inbox.pairing_window.status();
                    publish(&machine, &events, &status_tx);
                }
                match output.map(|frame| send_frames(&socket, [frame])) {
                    Some(Err(f)) => {
                        let snap = *power_rx.borrow();
                        if socket
                            .as_ref()
                            .is_some_and(|s| s.close_handle.sleep_gen() > applied_sleep_gen)
                            || snap.sleeping
                            || snap.last_sleep_gen > applied_sleep_gen
                        {
                            continue;
                        }
                        invalidate_socket(&client, &socket);
                        (Input::Failure(f), None)
                    }
                    _ => continue,
                }
            }
            Wake::Step(input, reply) => (input, reply),
        };
        let quiet_frame = matches!(&input, Input::Frame);
        #[cfg(test)]
        if let Input::Command(Command::TestSocket(test)) = input {
            close_relay(
                &mut socket,
                &host_gate,
                None,
                tokio::time::Instant::now() + Duration::from_secs(1),
            )
            .await;
            let relay = Relay::new(*test.0, None);
            host_gate.install_active_for_test(relay.close_handle());
            socket = Some(relay);
            machine.mark_connected_for_test(clock.now());
            last_clock = None;
            if let Some(reply) = reply {
                let _ = reply.send(Ok(Reply::Status(Box::new(machine.status.clone()))));
            }
            publish(&machine, &events, &status_tx);
            continue;
        }
        #[cfg(test)]
        if matches!(&input, Input::Text(_) | Input::Failure(_)) {
            if let Some(gate) = TestHooks::take(&inbox.hooks.pre_step_reconcile_gate) {
                gate.wait().await;
            }
        }
        if matches!(
            &input,
            Input::Command(Command::Retry | Command::Start { .. } | Command::Pause(false))
        ) {
            inbox.signal.recheck_startup_dark_wake();
        }
        let is_command = matches!(&input, Input::Command(_));
        let is_authoritative_stop = matches!(
            &input,
            Input::Failure(f) if matches!(f.retry, remote::Retry::Stop(_))
        );
        let is_transport_input =
            !is_command && !is_authoritative_stop && !matches!(&input, Input::Deadline);
        if !matches!(&input, Input::Command(Command::Shutdown)) && !is_authoritative_stop {
            let sleep_gen_before = applied_sleep_gen;
            let initial_snap = *power_rx.borrow();
            let retry_fast_path = matches!(&input, Input::Command(Command::Retry))
                && machine.can_retry()
                && !initial_snap.sleeping
                && initial_snap.generation != applied_gen;
            if retry_fast_path {
                #[cfg(test)]
                if let Some(gate) = TestHooks::take(&inbox.hooks.retry_before_release_wait_gate) {
                    gate.wait().await;
                }
                let mut ready = *wake_released_rx.borrow_and_update() >= initial_snap.generation;
                loop {
                    let cur = *power_rx.borrow_and_update();
                    if cur.sleeping || cur.generation != initial_snap.generation || ready {
                        break;
                    }
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            close_relay(
                                &mut socket,
                                &host_gate,
                                None,
                                tokio::time::Instant::now() + Duration::from_secs(1),
                            )
                            .await;
                            return Ok(());
                        }
                        changed = power_rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                        changed = wake_released_rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            ready = *wake_released_rx.borrow_and_update() >= initial_snap.generation;
                        }
                    }
                }
                let cur = *power_rx.borrow_and_update();
                if !cur.sleeping && cur.generation == initial_snap.generation && ready {
                    if cur.last_sleep_gen > applied_sleep_gen {
                        if !step_power_input(
                            Input::Sleep,
                            Some((cur.last_sleep_gen, cur.close_deadline())),
                            applied_sleep_gen,
                            &mut machine,
                            &mut socket,
                            &mut channels,
                            &mut direct_channels,
                            &linger.0,
                            &mut power_rx,
                            &wake_released_rx,
                            &host_gate,
                            &client,
                            &store,
                            &root,
                            &events,
                            &status_tx,
                            &clock,
                            trust_writes,
                            &cancel,
                            #[cfg(test)]
                            &inbox.hooks,
                        )
                        .await?
                        {
                            return Ok(());
                        }
                        if socket.is_some() {
                            close_relay(
                                &mut socket,
                                &host_gate,
                                Some(cur.last_sleep_gen),
                                cur.close_deadline(),
                            )
                            .await;
                        } else {
                            host_gate.clear_active(Some(cur.last_sleep_gen), None);
                        }
                        applied_sleep_gen = cur.last_sleep_gen;
                        resolve_pending_start(&machine, &mut pending_start);
                    }
                    if machine.can_retry() {
                        applied_gen = cur.generation;
                        applied_sleep_gen = cur.last_sleep_gen;
                        last_clock = None;
                        machine.wake_for_manual_command();
                    } else if !reconcile_power(
                        &mut machine,
                        &mut socket,
                        &mut channels,
                        &mut direct_channels,
                        &linger.0,
                        &mut applied_gen,
                        &mut applied_sleep_gen,
                        &mut last_clock,
                        &mut power_rx,
                        &mut wake_released_rx,
                        &host_gate,
                        &client,
                        &store,
                        &root,
                        &events,
                        &status_tx,
                        &clock,
                        trust_writes,
                        &cancel,
                        #[cfg(test)]
                        &inbox.hooks,
                    )
                    .await?
                    {
                        return Ok(());
                    } else {
                        resolve_pending_start(&machine, &mut pending_start);
                    }
                } else if !reconcile_power(
                    &mut machine,
                    &mut socket,
                    &mut channels,
                    &mut direct_channels,
                    &linger.0,
                    &mut applied_gen,
                    &mut applied_sleep_gen,
                    &mut last_clock,
                    &mut power_rx,
                    &mut wake_released_rx,
                    &host_gate,
                    &client,
                    &store,
                    &root,
                    &events,
                    &status_tx,
                    &clock,
                    trust_writes,
                    &cancel,
                    #[cfg(test)]
                    &inbox.hooks,
                )
                .await?
                {
                    return Ok(());
                } else {
                    resolve_pending_start(&machine, &mut pending_start);
                }
            } else if power_rx.borrow().generation != applied_gen
                || power_rx.borrow().last_sleep_gen > applied_sleep_gen
                || power_rx.borrow().sleeping != machine.sleeping
            {
                if !reconcile_power(
                    &mut machine,
                    &mut socket,
                    &mut channels,
                    &mut direct_channels,
                    &linger.0,
                    &mut applied_gen,
                    &mut applied_sleep_gen,
                    &mut last_clock,
                    &mut power_rx,
                    &mut wake_released_rx,
                    &host_gate,
                    &client,
                    &store,
                    &root,
                    &events,
                    &status_tx,
                    &clock,
                    trust_writes,
                    &cancel,
                    #[cfg(test)]
                    &inbox.hooks,
                )
                .await?
                {
                    return Ok(());
                }
                resolve_pending_start(&machine, &mut pending_start);
            }
            let retired_transport = applied_sleep_gen > sleep_gen_before;
            if (is_transport_input
                && (retired_transport || machine.sleeping || power_rx.borrow().sleeping))
                || (matches!(&input, Input::Deadline) && retired_transport)
            {
                continue;
            }
        }
        if let Input::Command(Command::ResetIdentity(proposed)) = input {
            ts_owner_probe_epoch = ts_owner_probe_epoch.saturating_add(1);
            probe_cache.clear();
            host_owner_state = HostTailscaleOwnerState::Pending;
            // Serialize with any in-flight client pairing/routes without deleting stored
            // client credentials yet.
            let reset_guard = match inbox.client.get() {
                Some(remote_client) => Some(remote_client.begin_reset_attempt().await),
                None => None,
            };
            while let Ok(req) = identity_requests.try_recv() {
                let _ = req.reply.send(None);
            }
            inbox.pairing_window.close();
            if let Some(routes) = &mut direct_channels {
                routes.clear();
            }
            linger.0.drop_all();
            if let Some(core) = inbox.companion.get() {
                core.cancel_all_uploads();
            }
            let (replacement, signout_warning) = if identity_state.is_reset_pending() {
                if let Some(existing) = machine.identity.clone() {
                    (existing, None)
                } else {
                    // Pending reset had an unreadable/invalid replacement key; persist a valid
                    // replacement with `reset_cleanup_pending: true` so cleanup can finish cleanly.
                    let mut replacement = proposed;
                    replacement.pin = None;
                    replacement.reset_cleanup_pending = true;
                    let save_store = store.clone();
                    let save_root = root.clone();
                    let to_save = replacement.clone();
                    let save_res =
                        tokio::task::spawn_blocking(move || -> Result<(), &'static str> {
                            let key = to_save.host_key()?;
                            let marker = store::ResetPendingFile {
                                v: 1,
                                replacement_fingerprint: remote::fingerprint(&key.public),
                            };
                            marker.save(&save_root)?;
                            to_save.save(save_store.as_ref())
                        })
                        .await
                        .map_err(|_| "Host identity worker failed")
                        .and_then(|res| res);
                    match save_res {
                        Ok(()) => (replacement, None),
                        Err(err) => {
                            if let Some(guard) = reset_guard {
                                guard.leave_pending();
                            }
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(err.into()));
                            }
                            continue;
                        }
                    }
                }
            } else {
                // Step 1: advance generation, close channels, invalidate pending trust writes,
                // and perform existing Relay sign-out while keeping stored identity/trust/client intact.
                machine.advance_identity_generation();
                inbox.identity_generation.store(
                    machine.identity_generation,
                    std::sync::atomic::Ordering::Release,
                );
                match trust_writes
                    .invalidate_pending(
                        &machine,
                        machine.trust.clone(),
                        root.to_path_buf(),
                        channels::PendingScope::All,
                    )
                    .await
                {
                    Ok((removed, receipt)) => {
                        trust_writes.reconcile_receipt(&receipt, &mut machine);
                        machine
                            .trust
                            .devices
                            .retain(|device| !removed.contains(&device.public_key));
                    }
                    Err(err) => {
                        if let Some(guard) = reset_guard {
                            guard.rollback();
                        }
                        if let Some(reply) = reply {
                            let _ = reply.send(Err(err.into()));
                        }
                        continue;
                    }
                }
                let mut signout_warning = None;
                if machine.secrets.is_some()
                    || machine.saved.is_some()
                    || machine.has_pending_enrollment()
                {
                    let logout_effects = match apply_input(
                        &mut machine,
                        Input::Command(Command::Logout),
                        &clock,
                        &root,
                        trust_writes,
                    )
                    .await
                    {
                        Ok(effects) => effects,
                        Err(ApplyError::Command(err)) => {
                            if let Some(guard) = reset_guard {
                                guard.rollback();
                            }
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(err));
                            }
                            continue;
                        }
                        Err(ApplyError::Persistence(err)) => {
                            if let Some(guard) = reset_guard {
                                guard.rollback();
                            }
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(err.into()));
                            }
                            return Err(err.into());
                        }
                    };
                    resolve_pending_start(&machine, &mut pending_start);
                    let _ = channels::transition(
                        &mut channels,
                        &linger.0,
                        &mut machine,
                        &logout_effects,
                        None,
                    );
                    let completed = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => None,
                        res = perform(
                            &mut machine,
                            logout_effects,
                            &mut socket,
                            &client,
                            &store,
                            &root,
                            &events,
                            &status_tx,
                            &clock,
                            trust_writes,
                            &host_gate,
                            &mut power_rx,
                            &wake_released_rx,
                            applied_sleep_gen,
                            None,
                            #[cfg(test)]
                            &inbox.hooks,
                        ) => Some(res),
                    };
                    match completed {
                        Some(Ok(PerformOutcome::Done(RemoteLogout::StillListed { error }))) => {
                            signout_warning = Some(error);
                        }
                        Some(Ok(_)) => {
                            if let Some(err) = machine.status.last_error.clone() {
                                signout_warning = Some(err);
                            }
                        }
                        Some(Err(err)) => {
                            if let Some(guard) = reset_guard {
                                guard.rollback();
                            }
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(err.into()));
                            }
                            continue;
                        }
                        None => {
                            if let Some(guard) = reset_guard {
                                guard.rollback();
                            }
                            close_relay(
                                &mut socket,
                                &host_gate,
                                None,
                                tokio::time::Instant::now() + Duration::from_secs(1),
                            )
                            .await;
                            return Ok(());
                        }
                    }
                    if socket.is_none() {
                        channels = None;
                    }
                } else {
                    channels = None;
                }
                // Step 2: Persist local `remote-reset-pending.json` first, then save replacement
                // identity with `reset_cleanup_pending: true`.
                let mut replacement = proposed;
                replacement.pin = None;
                replacement.reset_cleanup_pending = true;
                let save_store = store.clone();
                let save_root = root.clone();
                let to_save = replacement.clone();
                let save_res = tokio::task::spawn_blocking(move || -> Result<(), &'static str> {
                    let key = to_save.host_key()?;
                    let marker = store::ResetPendingFile {
                        v: 1,
                        replacement_fingerprint: remote::fingerprint(&key.public),
                    };
                    if let Err(err) = marker.save(&save_root) {
                        let _ = store::ResetPendingFile::delete(&save_root);
                        return Err(err);
                    }
                    if let Err(err) = to_save.save(save_store.as_ref()) {
                        let _ = store::ResetPendingFile::delete(&save_root);
                        return Err(err);
                    }
                    Ok(())
                })
                .await
                .map_err(|_| "Host identity worker failed")
                .and_then(|res| res);
                if let Err(err) = save_res {
                    // Preserve original identity, trust, PIN, client keys and directory.
                    // Reload prior state from disk/store; any completed Relay sign-out stays in effect.
                    let reload_store = store.clone();
                    let reload_root = root.clone();
                    let reload_writes = trust_writes.clone();
                    let reload_gen = machine.identity_generation;
                    if let Ok((reloaded_id, reloaded_trust)) =
                        tokio::task::spawn_blocking(move || {
                            let reloaded_id = Identity::load(reload_store.as_ref()).ok().flatten();
                            let mut reloaded_trust = trust::Trust::load(&reload_root).ok();
                            if let (Some(id), Some(trust)) = (&reloaded_id, &mut reloaded_trust) {
                                if let Ok(key) = id.host_key() {
                                    reload_writes.reconcile_on_startup_from_disk(
                                        reload_gen,
                                        &remote::encode_key(&key.public),
                                        &reload_root,
                                        trust,
                                    );
                                }
                            }
                            (reloaded_id, reloaded_trust)
                        })
                        .await
                    {
                        if reloaded_id.is_some() {
                            machine.set_identity(reloaded_id);
                        }
                        if let Some(reloaded_trust) = reloaded_trust {
                            machine.trust = reloaded_trust;
                        }
                    }
                    if let Some(guard) = reset_guard {
                        guard.rollback();
                    }
                    inbox.identity_generation.store(
                        machine.identity_generation,
                        std::sync::atomic::Ordering::Release,
                    );
                    machine.status.last_error = Some(err.into());
                    publish(&machine, &events, &status_tx);
                    emit_device_matches_changed(&events, &inbox.match_revision);
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(err.into()));
                    }
                    continue;
                }
                #[cfg(test)]
                if let Some(gate) = TestHooks::take(&inbox.hooks.reset_after_identity_save_gate) {
                    gate.wait().await;
                }
                (replacement, signout_warning)
            };
            // Step 3: durable trust clear, client cleanup, then clear pending flag last.
            let res = if let Some(guard) = reset_guard {
                let out = finish_reset_cleanup(
                    replacement,
                    &mut machine,
                    &mut identity_state,
                    &mut direct_config,
                    &inbox,
                    &store,
                    &root,
                    &events,
                    &status_tx,
                    &mut direct_status_rx,
                    trust_writes,
                    guard,
                    signout_warning,
                )
                .await;
                let latest_direct = direct_status_rx.borrow().clone();
                last_raw_direct_tailscale = latest_direct.tailscale;
                last_ts_binding_gen = latest_direct
                    .tailscale_binding_generation
                    .max(trust_writes.current_tailscale_binding_generation());
                last_ts_probe_gen = latest_direct.tailscale_probe_generation;
                out
            } else {
                // Fallback only if inbox.client was never set (impossible in normal spawn).
                let mut final_identity = replacement;
                final_identity.reset_cleanup_pending = false;
                let save_store = store.clone();
                let marker_root = root.clone();
                let to_save = final_identity.clone();
                let mut next_cfg = direct_config.clone();
                tokio::task::spawn_blocking(move || -> Result<(), &'static str> {
                    let (disk_cfg, _) = direct_config::DirectConfig::load_checked(&marker_root)?;
                    if disk_cfg.tailscale_first_use_suggestion
                        || next_cfg.tailscale_first_use_suggestion
                    {
                        next_cfg.tailscale_first_use_suggestion = false;
                        next_cfg.save(&marker_root)?;
                    }
                    to_save.save(save_store.as_ref())?;
                    store::ResetPendingFile::delete(&marker_root)
                })
                .await
                .map_err(|_| "Host identity worker failed".to_owned())
                .and_then(|r| r.map_err(String::from))
                .map(|()| {
                    direct_config.tailscale_first_use_suggestion = false;
                    machine.clear_for_reset();
                    machine.set_identity(Some(final_identity));
                    identity_state = IdentityState::Ready;
                    publish(&machine, &events, &status_tx);
                    let trust = machine.trust();
                    events.emit(remote::REMOTE_IDENTITY_RESET_EVENT, &trust);
                    trust
                })
            };
            resolve_pending_start(&machine, &mut pending_start);
            if let Some(reply) = reply {
                let _ = reply.send(res.map(Reply::Trust));
            }
            continue;
        }
        if let Input::Command(Command::TailscaleProbe) = input {
            let now_inst = tokio::time::Instant::now();
            probe_cache.retain(|_, entry| entry.expires_at > now_inst);
            if let Some(err) = identity_state.unavailable_error() {
                let reason = if identity_state.is_reset_pending() {
                    remote::TailscaleOwnerUnavailableReason::ResetPending
                } else {
                    remote::TailscaleOwnerUnavailableReason::Unavailable
                };
                machine.status.tailscale_admission = compute_tailscale_admission_status(
                    &machine,
                    &direct_config,
                    &identity_state,
                    trust_writes,
                    inbox.direct_listener.tailscale_tunnel_verified(),
                    &host_owner_state,
                );
                let probe = remote::TailscaleAdmissionProbe {
                    listener_enabled: direct_config.tailscale_enabled,
                    direct_port: direct_config.direct_port,
                    first_use_suggestion: machine.status.tailscale_admission.first_use_suggestion,
                    saved_allowed: machine.status.tailscale_admission.saved_allowed,
                    effective: machine.status.tailscale_admission.clone(),
                    verified_owner: None,
                    unavailable_reason: Some(reason),
                    unavailable_message: Some(err.to_owned()),
                };
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(Reply::TailscaleProbe(Box::new(probe))));
                }
                continue;
            }
            if trust_writes.tailscale_history_unreadable()
                || trust_writes.tailscale_reconciliation_pending()
            {
                machine.status.tailscale_admission = compute_tailscale_admission_status(
                    &machine,
                    &direct_config,
                    &identity_state,
                    trust_writes,
                    inbox.direct_listener.tailscale_tunnel_verified(),
                    &host_owner_state,
                );
                let probe = remote::TailscaleAdmissionProbe {
                    listener_enabled: direct_config.tailscale_enabled,
                    direct_port: direct_config.direct_port,
                    first_use_suggestion: machine.status.tailscale_admission.first_use_suggestion,
                    saved_allowed: false,
                    effective: machine.status.tailscale_admission.clone(),
                    verified_owner: None,
                    unavailable_reason: Some(
                        remote::TailscaleOwnerUnavailableReason::TrustHistoryUnavailable,
                    ),
                    unavailable_message: Some(
                        "Tailscale name-pairing history could not be verified. Use a pairing link or reset remote identity to recover."
                            .into(),
                    ),
                };
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(Reply::TailscaleProbe(Box::new(probe))));
                }
                continue;
            }
            // Run LocalAPI owner verification off the actor so ordinary handshakes and revocation
            // never stall behind a slow Tailscale probe.
            let epoch = ts_owner_probe_epoch;
            next_ts_probe_seq = next_ts_probe_seq.saturating_add(1);
            let seq = next_ts_probe_seq;
            let policy_gen = machine.tailscale_policy_generation;
            spawn_host_tailscale_probe(
                inbox.tailscale_provider.clone(),
                cancel.clone(),
                ts_probe_tx.clone(),
                move |result| HostTailscaleProbeDone::ProbeCommand {
                    probe_epoch: epoch,
                    probe_seq: seq,
                    expected_policy_gen: policy_gen,
                    result,
                    reply,
                },
            );
            continue;
        }
        if let Input::Command(Command::DisableTailscaleAdmission) = input {
            if let Some(err) = identity_state
                .is_reset_pending()
                .then(|| identity_state.unavailable_error())
                .flatten()
            {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(err.to_owned()));
                }
                continue;
            }
            let next_gen = invalidate_tailscale_probe_and_policy(
                &mut machine,
                trust_writes,
                &mut direct_channels,
                &mut ts_owner_probe_epoch,
                &mut probe_cache,
            );
            let _ = trust_writes
                .invalidate_pending(
                    &machine,
                    machine.trust.clone(),
                    root.clone(),
                    channels::PendingScope::Tailscale,
                )
                .await;
            let mut save_err: Option<String> = None;
            if let Some(host_pub) = machine.host_public_key() {
                let extra_has_grant_or_unreadable =
                    match machine.trust.parse_tailscale_admission(&host_pub) {
                        trust::FieldState::Valid(ts) => ts.owner_grant.is_some(),
                        trust::FieldState::Unreadable(_) => true,
                        trust::FieldState::Absent => false,
                    };
                let needs_persist_clear = trust_writes.tailscale_grant().is_some()
                    || trust_writes.has_pending_grant_clear()
                    || trust_writes.tailscale_history_unreadable()
                    || extra_has_grant_or_unreadable;
                if needs_persist_clear {
                    let clear_res = if trust_writes.has_pending_grant_clear() {
                        trust_writes
                            .persist_tailscale_grant_clear(
                                machine.identity_generation,
                                host_pub,
                                next_gen,
                                machine.trust.clone(),
                                root.clone(),
                            )
                            .await
                    } else {
                        trust_writes
                            .set_tailscale_owner_grant(
                                machine.identity_generation,
                                host_pub,
                                None,
                                next_gen,
                                machine.trust.clone(),
                                root.clone(),
                            )
                            .await
                    };
                    match clear_res {
                        Ok(receipt) => {
                            trust_writes.reconcile_receipt(&receipt, &mut machine);
                        }
                        Err(err) => {
                            trust_writes.mark_grant_clear_failed(machine.identity_generation);
                            save_err = Some(format!(
                                "Could not save Tailscale pairing change ({err}). Pairing by name is stopped while Runner stays running, but a full daemon restart can lose this unsaved change. Retry turning it off."
                            ));
                        }
                    }
                }
            } else {
                // Without a host key (e.g. Recovery mode), never report success while a saved
                // Tailscale grant or unreadable trust history still exists on disk.
                let has_in_memory = machine
                    .trust
                    .extra
                    .contains_key(trust::TAILSCALE_ADMISSION_FIELD);
                let disk_has_admission_or_unreadable = if has_in_memory {
                    true
                } else if identity_state.is_recovery() {
                    let check_root = root.clone();
                    tokio::task::spawn_blocking(move || {
                        match trust::Trust::load_strict_existing(&check_root) {
                            Ok(disk) => disk.extra.contains_key(trust::TAILSCALE_ADMISSION_FIELD),
                            Err(_) => true,
                        }
                    })
                    .await
                    .unwrap_or(true)
                } else {
                    false
                };
                if disk_has_admission_or_unreadable {
                    save_err = Some(
                        "Host identity is unavailable in recovery mode; could not save Tailscale pairing change. Repair or reset remote access to clear saved Tailscale settings."
                            .into(),
                    );
                }
            }
            machine.status.tailscale_admission = compute_tailscale_admission_status(
                &machine,
                &direct_config,
                &identity_state,
                trust_writes,
                inbox.direct_listener.tailscale_tunnel_verified(),
                &host_owner_state,
            );
            publish(&machine, &events, &status_tx);
            if let Some(reply) = reply {
                match save_err {
                    Some(err) => {
                        let _ = reply.send(Err(err));
                    }
                    None => {
                        let _ = reply.send(Ok(Reply::Status(Box::new(machine.status.clone()))));
                    }
                }
            }
            continue;
        }
        if let Input::Command(Command::SetTailscaleAdmission {
            enable_listener,
            allow_my_devices,
            port,
            probe_ref,
        }) = input
        {
            if let Some(err) = identity_state.unavailable_error() {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(err.to_owned()));
                }
                continue;
            }
            if port == Some(0) {
                if let Some(reply) = reply {
                    let _ = reply.send(Err("Port must be between 1 and 65535.".into()));
                }
                continue;
            }
            let now_inst = tokio::time::Instant::now();
            probe_cache.retain(|_, entry| entry.expires_at > now_inst);

            if allow_my_devices {
                if trust_writes.tailscale_history_unreadable()
                    || trust_writes.tailscale_reconciliation_pending()
                {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(
                            "Tailscale name-pairing history could not be verified. Use a pairing link or reset remote identity to recover."
                                .into(),
                        ));
                    }
                    continue;
                }
                if trust_writes.has_failed_grant_clear() {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(
                            "An earlier Tailscale disable has not been saved yet. Retry turning off pairing by name first."
                                .into(),
                        ));
                    }
                    continue;
                }
                let Some(token) = probe_ref.as_ref().map(|s| s.0.as_str()) else {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(
                            "Verify the active Tailscale owner before allowing pairing by name."
                                .into(),
                        ));
                    }
                    continue;
                };
                let Some(cached) = probe_cache.remove(token) else {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(
                            "The Tailscale owner check expired. Review the verified owner and try again."
                                .into(),
                        ));
                    }
                    continue;
                };
                // Re-verify the live Tailscale owner scope off the actor before saving anything.
                let epoch = ts_owner_probe_epoch;
                next_ts_probe_seq = next_ts_probe_seq.saturating_add(1);
                let seq = next_ts_probe_seq;
                let policy_gen = machine.tailscale_policy_generation;
                let expected_scope = cached.verified.scope;
                spawn_host_tailscale_probe(
                    inbox.tailscale_provider.clone(),
                    cancel.clone(),
                    ts_probe_tx.clone(),
                    move |result| HostTailscaleProbeDone::SetAdmissionVerify {
                        probe_epoch: epoch,
                        probe_seq: seq,
                        expected_policy_gen: policy_gen,
                        enable_listener,
                        port,
                        expected_scope,
                        result,
                        reply,
                    },
                );
                continue;
            }

            match apply_tailscale_admission_commit(
                enable_listener,
                port,
                None,
                &mut machine,
                &mut identity_state,
                &mut direct_config,
                &mut last_raw_direct_tailscale,
                &mut last_ts_binding_gen,
                &mut last_ts_probe_gen,
                &mut last_ts_tunnel_verified,
                &mut host_owner_state,
                &mut ts_owner_probe_epoch,
                &mut probe_cache,
                &inbox,
                &store,
                &root,
                &events,
                &status_tx,
                &mut direct_status_rx,
                trust_writes,
                &linger.0,
                &mut channels,
                &mut direct_channels,
                &clock,
                &cancel,
            )
            .await
            {
                Ok(Ok(set_res)) => {
                    if let Some(reply) = reply {
                        let _ = reply.send(Ok(Reply::TailscaleAdmissionSet(Box::new(set_res))));
                    }
                }
                Ok(Err(err)) => {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(err));
                    }
                }
                Err(fatal) => return Err(fatal),
            }
            continue;
        }
        if let Some((scope, enabled, port)) = match &input {
            Input::Command(Command::SetLan { enabled, port }) => {
                Some((direct_listener::ReconcileScope::Lan, *enabled, *port))
            }
            Input::Command(Command::SetTailscale { enabled, port }) => {
                Some((direct_listener::ReconcileScope::Tailscale, *enabled, *port))
            }
            _ => None,
        } {
            if identity_state.is_reset_pending() {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(identity_state
                        .unavailable_error()
                        .unwrap_or("Remote access reset is pending.")
                        .to_owned()));
                }
                continue;
            }
            let mut next_config = direct_config.clone();
            let update_res = match scope {
                direct_listener::ReconcileScope::Lan => next_config.set_lan(enabled, port),
                direct_listener::ReconcileScope::Tailscale => {
                    next_config.set_tailscale(enabled, port)
                }
                direct_listener::ReconcileScope::All => unreachable!(),
            };
            if let Err(error) = update_res {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error.into()));
                }
                continue;
            }
            if enabled {
                if let Err(error) = ensure_host_identity(
                    &mut machine,
                    &mut identity_state,
                    &store,
                    trust_writes,
                    #[cfg(test)]
                    &inbox.hooks,
                )
                .await
                {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(error));
                    }
                    continue;
                }
            }
            let save_cfg = next_config.clone();
            let save_root = root.clone();
            let saved = tokio::task::spawn_blocking(move || save_cfg.save(&save_root))
                .await
                .map_err(|_| "Direct config worker failed")?;
            if let Err(error) = saved {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error.into()));
                }
                continue;
            }
            if let Err(error) = shutdown_direct_routes_for_config_change(
                &direct_config,
                &next_config,
                &mut machine,
                &inbox.pairing_window,
                &linger.0,
                &mut direct_channels,
                &root,
                &clock,
                &events,
                trust_writes,
                &cancel,
            )
            .await
            {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error.into()));
                }
                return Err(error.into());
            }
            direct_config = next_config;
            let allow_listeners = matches!(identity_state, IdentityState::Ready);
            let _ = inbox
                .direct_listener
                .configure_scoped(
                    direct_listener::ListenerTarget {
                        lan_enabled: allow_listeners && direct_config.lan_enabled,
                        tailscale_enabled: allow_listeners && direct_config.tailscale_enabled,
                        port: direct_config.direct_port,
                    },
                    scope,
                )
                .await;
            let latest_direct = direct_status_rx.borrow_and_update().clone();
            machine.status.direct_port = direct_config.direct_port;
            machine.status.lan = latest_direct.lan;
            last_raw_direct_tailscale = latest_direct.tailscale;
            let tailscale_or_port_changed =
                matches!(scope, direct_listener::ReconcileScope::Tailscale) || port.is_some();
            if tailscale_or_port_changed {
                last_ts_binding_gen = latest_direct
                    .tailscale_binding_generation
                    .max(trust_writes.current_tailscale_binding_generation());
                last_ts_probe_gen = latest_direct.tailscale_probe_generation;
                invalidate_tailscale_probe_and_policy(
                    &mut machine,
                    trust_writes,
                    &mut direct_channels,
                    &mut ts_owner_probe_epoch,
                    &mut probe_cache,
                );
                // Never activate a saved grant on legacy `SetTailscale` without a live owner check.
                host_owner_state = HostTailscaleOwnerState::Pending;
            }
            apply_verified_tailscale_dns(
                &mut machine,
                &last_raw_direct_tailscale,
                &host_owner_state,
            );
            if let Err(error) = reconcile_pairing_window(
                &mut machine,
                &direct_config,
                &inbox.pairing_window,
                &root,
                trust_writes,
            )
            .await
            {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error.into()));
                }
                return Err(error.into());
            }
            if allow_listeners && (direct_config.lan_enabled || direct_config.tailscale_enabled) {
                machine.status.fingerprint = machine.trust().fingerprint;
            } else if machine.saved.is_none() {
                machine.status.fingerprint = None;
            }
            if tailscale_or_port_changed
                && matches!(identity_state, IdentityState::Ready)
                && (direct_config.tailscale_enabled || trust_writes.tailscale_grant().is_some())
            {
                let epoch = ts_owner_probe_epoch;
                next_ts_probe_seq = next_ts_probe_seq.saturating_add(1);
                let seq = next_ts_probe_seq;
                let policy_gen = machine.tailscale_policy_generation;
                spawn_host_tailscale_probe(
                    inbox.tailscale_provider.clone(),
                    cancel.clone(),
                    ts_probe_tx.clone(),
                    move |result| HostTailscaleProbeDone::Background {
                        probe_epoch: epoch,
                        probe_seq: seq,
                        expected_policy_gen: policy_gen,
                        result,
                    },
                );
            }
            machine.status.tailscale_admission = compute_tailscale_admission_status(
                &machine,
                &direct_config,
                &identity_state,
                trust_writes,
                inbox.direct_listener.tailscale_tunnel_verified(),
                &host_owner_state,
            );
            channels::sync_devices(&mut machine, channels.as_ref(), direct_channels.as_ref());
            publish(&machine, &events, &status_tx);
            if let Some(reply) = reply {
                let _ = reply.send(Ok(Reply::Status(Box::new(machine.status.clone()))));
            }
            continue;
        }
        if let Input::Command(Command::SetRoutePriority(order)) = input {
            let mut next_config = direct_config.clone();
            if let Err(error) = next_config.set_route_priority(order) {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error.into()));
                }
                continue;
            }
            let save_cfg = next_config.clone();
            let save_root = root.clone();
            let saved = tokio::task::spawn_blocking(move || save_cfg.save(&save_root))
                .await
                .map_err(|_| "Direct config worker failed")?;
            if let Err(error) = saved {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error.into()));
                }
                continue;
            }
            direct_config = next_config;
            machine.status.route_priority = direct_config.route_priority.clone();
            inbox
                .priority_tx
                .send_replace(direct_config.route_priority.clone());
            publish(&machine, &events, &status_tx);
            if let Some(reply) = reply {
                let _ = reply.send(Ok(Reply::Status(Box::new(machine.status.clone()))));
            }
            continue;
        }
        if let Input::Command(Command::RevokeDevice(fingerprint)) = input {
            if let Some(err) = identity_state
                .is_reset_pending()
                .then(|| identity_state.unavailable_error())
                .flatten()
            {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(err.to_owned()));
                }
                continue;
            }
            let pairing_key = match machine.trust.resolve_unique_device_key(&fingerprint) {
                Ok(key) => key,
                Err(err) => {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(err));
                    }
                    continue;
                }
            };
            let Some(host_pub) = machine.host_public_key() else {
                if let Some(reply) = reply {
                    let _ = reply.send(Err("Host identity is unavailable".into()));
                }
                continue;
            };
            let known_inst = match machine.trust.binding_for_key(&host_pub, &pairing_key) {
                trust::InstallationBindingLookup::Known(inst) => Some(inst),
                _ => trust_writes.known_binding(&host_pub, &pairing_key),
            };
            let mut known_nodes = trust_writes.known_nodes(&host_pub, &pairing_key);
            if let trust::FieldState::Valid(disk_nodes) = machine
                .trust
                .tailscale_nodes_for_key(&host_pub, &pairing_key)
            {
                for node in disk_nodes {
                    if !known_nodes.contains(&node) {
                        known_nodes.push(node);
                    }
                }
            }
            // 1. Restrict immediately across all routes before writing to disk.
            trust_writes.register_pending_revoke_with_nodes(
                machine.identity_generation,
                host_pub.clone(),
                pairing_key.clone(),
                fingerprint.clone(),
                known_inst,
                &known_nodes,
            );
            emit_device_matches_changed(&events, &inbox.match_revision);
            if let Some(routes) = &mut direct_channels {
                let _ = routes.revoke_key(&pairing_key);
            }
            let frames = channels::transition_with_key(
                &mut channels,
                &linger.0,
                &mut machine,
                &[],
                Some((&fingerprint, Some(&pairing_key))),
            );
            channels::sync_devices(&mut machine, channels.as_ref(), direct_channels.as_ref());
            if !frames.is_empty() {
                if let Err(failure) = send_frames(&socket, frames) {
                    let snap = *power_rx.borrow();
                    let power_closed = socket
                        .as_ref()
                        .is_some_and(|s| s.close_handle.sleep_gen() > applied_sleep_gen)
                        || snap.sleeping
                        || snap.last_sleep_gen > applied_sleep_gen;
                    if !power_closed {
                        invalidate_socket(&client, &socket);
                        let fail_effects = apply_input(
                            &mut machine,
                            Input::Failure(failure),
                            &clock,
                            &root,
                            trust_writes,
                        )
                        .await
                        .map_err(|_| "Invalid remote transition")?;
                        let _ = channels::transition(
                            &mut channels,
                            &linger.0,
                            &mut machine,
                            &fail_effects,
                            None,
                        );
                    }
                }
            }
            // 2. Commit atomic removal + exact key + verified installation block to disk.
            #[cfg(test)]
            if let Some(gate) = TestHooks::take(&inbox.hooks.save_trust_gate) {
                gate.wait().await;
            }
            match trust_writes
                .commit_pending_revoke(
                    machine.identity_generation,
                    host_pub,
                    pairing_key,
                    machine.trust.clone(),
                    root.clone(),
                )
                .await
            {
                Ok((receipt, coverage)) => {
                    trust_writes.reconcile_receipt(&receipt, &mut machine);
                    channels::sync_devices(
                        &mut machine,
                        channels.as_ref(),
                        direct_channels.as_ref(),
                    );
                    publish(&machine, &events, &status_tx);
                    emit_device_matches_changed(&events, &inbox.match_revision);
                    if let Some(reply) = reply {
                        let _ = reply.send(Ok(Reply::Revoke(remote::RemoteRevokeResult {
                            trust: machine.trust(),
                            installation_blocked: coverage.installation_blocked,
                            tailscale_node_blocked: coverage.tailscale_node_blocked,
                        })));
                    }
                }
                Err(err) => {
                    // Fail visibly without crashing `remote::run`; keep row visible for retry while
                    // pending restriction remains active in `TrustWrites`.
                    publish(&machine, &events, &status_tx);
                    let message = format!(
                        "Could not save revocation ({err}). Access is restricted while Runner stays running, but a full daemon restart can lose this unsaved restriction. Retry revoking this device."
                    );
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(message));
                    }
                }
            }
            continue;
        }
        if let Some(unavailable_err) = identity_state.unavailable_error() {
            let blocked_command = matches!(
                &input,
                Input::Command(
                    Command::Start { .. }
                        | Command::Confirm(_)
                        | Command::Pause(_)
                        | Command::Retry
                        | Command::SetPin(_)
                        | Command::UnlockPin
                        | Command::OpenPairingWindow
                        | Command::RecordPaired { .. }
                )
            ) || (identity_state.is_reset_pending()
                && matches!(&input, Input::Command(Command::RevokeDevice(_))));
            if blocked_command {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(unavailable_err.to_owned()));
                }
                continue;
            }
        }
        let logout = matches!(&input, Input::Command(Command::Logout));
        let had_secrets_before = machine.secrets.is_some();
        let starting = matches!(&input, Input::Command(Command::Start { .. }));
        let retrying = matches!(&input, Input::Command(Command::Retry));
        let resetting_identity = matches!(&input, Input::Command(Command::ResetIdentity(_)));
        #[cfg(test)]
        let socket_timeout_input = matches!(
            &input,
            Input::Deadline | Input::Probe | Input::Command(Command::TestDeadline)
        );
        #[cfg(not(test))]
        let socket_timeout_input = matches!(&input, Input::Deadline | Input::Probe);
        let trust_command = matches!(
            &input,
            Input::Command(
                Command::SetPin(_)
                    | Command::UnlockPin
                    | Command::RevokeDevice(_)
                    | Command::ResetIdentity(_)
                    | Command::RecordPaired { .. }
            )
        );
        let opening_pairing = matches!(&input, Input::Command(Command::OpenPairingWindow));
        let any_direct_ready = (direct_config.lan_enabled
            && matches!(
                machine.status.lan,
                remote::LanListenerStatus::Listening { .. }
            ))
            || (direct_config.tailscale_enabled
                && matches!(
                    machine.status.tailscale,
                    remote::TailscaleListenerStatus::Listening { .. }
                ));
        let closing_pairing = matches!(
            &input,
            Input::Command(
                Command::ClosePairingWindow | Command::ResetIdentity(_) | Command::Shutdown
            )
        ) || (!any_direct_ready
            && matches!(
                &input,
                Input::Command(Command::Logout | Command::Pause(true))
            ));
        let pair_route_ready = matches!(
            machine.status.lan,
            remote::LanListenerStatus::Listening { .. }
        ) || matches!(
            machine.status.tailscale,
            remote::TailscaleListenerStatus::Listening { .. }
        ) || (matches!(
            machine.status.state,
            remote::RemoteState::Connected { .. }
                | remote::RemoteState::Connecting { .. }
                | remote::RemoteState::Reconnecting { .. }
        ) && machine.status.host_id.is_some());
        let needs_identity = ((starting || (opening_pairing && pair_route_ready))
            && !machine.sleeping)
            || matches!(&input, Input::Command(Command::SetPin(_)));
        if needs_identity && machine.identity.is_none() {
            if let Err(error) = ensure_host_identity(
                &mut machine,
                &mut identity_state,
                &store,
                trust_writes,
                #[cfg(test)]
                &inbox.hooks,
            )
            .await
            {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error));
                }
                continue;
            }
            if starting
                && (power_rx.borrow().generation != applied_gen
                    || power_rx.borrow().last_sleep_gen > applied_sleep_gen
                    || power_rx.borrow().sleeping != machine.sleeping)
            {
                if !reconcile_power(
                    &mut machine,
                    &mut socket,
                    &mut channels,
                    &mut direct_channels,
                    &linger.0,
                    &mut applied_gen,
                    &mut applied_sleep_gen,
                    &mut last_clock,
                    &mut power_rx,
                    &mut wake_released_rx,
                    &host_gate,
                    &client,
                    &store,
                    &root,
                    &events,
                    &status_tx,
                    &clock,
                    trust_writes,
                    &cancel,
                    #[cfg(test)]
                    &inbox.hooks,
                )
                .await?
                {
                    return Ok(());
                }
                resolve_pending_start(&machine, &mut pending_start);
            }
        }
        let is_pause = matches!(&input, Input::Command(Command::Pause(true)));
        if retrying
            && matches!(identity_state, IdentityState::Ready)
            && (direct_config.tailscale_enabled || trust_writes.tailscale_grant().is_some())
        {
            let epoch = ts_owner_probe_epoch;
            next_ts_probe_seq = next_ts_probe_seq.saturating_add(1);
            let seq = next_ts_probe_seq;
            let policy_gen = machine.tailscale_policy_generation;
            spawn_host_tailscale_probe(
                inbox.tailscale_provider.clone(),
                cancel.clone(),
                ts_probe_tx.clone(),
                move |result| HostTailscaleProbeDone::Background {
                    probe_epoch: epoch,
                    probe_seq: seq,
                    expected_policy_gen: policy_gen,
                    result,
                },
            );
        }
        let revoke = match &input {
            Input::Command(Command::RevokeDevice(fingerprint)) => Some(fingerprint.clone()),
            _ => None,
        };
        let mut effects = match apply_input(&mut machine, input, &clock, &root, trust_writes).await
        {
            Ok(effects) => effects,
            Err(ApplyError::Command(error)) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error));
                }
                continue;
            }
            Err(ApplyError::Persistence(error)) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error.into()));
                }
                return Err(error.into());
            }
        };
        if closing_pairing {
            inbox.pairing_window.close();
        }
        if resetting_identity {
            if let Some(routes) = &mut direct_channels {
                routes.clear();
            }
            linger.0.drop_all();
        }
        let mut opened_pairing: Option<remote::PairingWindowOpen> = None;
        if opening_pairing {
            let fingerprint = match machine.trust().fingerprint {
                Some(fingerprint) => fingerprint,
                None => {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err("Host identity is unavailable".into()));
                    }
                    continue;
                }
            };
            let mut routes = Vec::new();
            let mut lan = None;
            let mut tailscale = None;
            let mut link_port = direct_config.direct_port;
            if let remote::LanListenerStatus::Listening { ipv4, port, .. } = &machine.status.lan {
                lan = Some(ipv4.clone());
                link_port = *port;
                routes.push(remote::RouteKind::Lan);
            }
            if let remote::TailscaleListenerStatus::Listening {
                magic_dns,
                ipv4,
                port,
                ..
            } = &machine.status.tailscale
            {
                tailscale = Some(magic_dns.clone().unwrap_or_else(|| ipv4.clone()));
                link_port = *port;
                routes.push(remote::RouteKind::Tailscale);
            }
            let relay_ready = matches!(
                machine.status.state,
                remote::RemoteState::Connected { .. }
                    | remote::RemoteState::Connecting { .. }
                    | remote::RemoteState::Reconnecting { .. }
            );
            let relay_host_id = if relay_ready {
                machine.status.host_id.clone()
            } else {
                None
            };
            if relay_host_id.is_some() {
                routes.push(remote::RouteKind::Relay);
            }
            if routes.is_empty() {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(
                        "Turn on Local network, Tailscale, or Runner relay before pairing a device."
                            .into(),
                    ));
                }
                continue;
            }
            let name = machine
                .status
                .host_name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .or_else(|| {
                    (!machine.host.hostname.trim().is_empty())
                        .then(|| machine.host.hostname.clone())
                });
            let origin = if machine.status.origin.is_empty() {
                remote::DEFAULT_ORIGIN.to_owned()
            } else {
                machine.status.origin.clone()
            };
            let opened = inbox.pairing_window.open(clock.now(), routes);
            let pairing_link = remote::PairingLink {
                fingerprint: fingerprint.clone(),
                secret: opened.secret,
                name,
                lan,
                tailscale,
                port: link_port,
                relay_host_id,
                origin,
            };
            match pairing_link.encode() {
                Ok(link) => {
                    opened_pairing = Some(remote::PairingWindowOpen {
                        link,
                        fingerprint,
                        expires_at: opened.expires_at,
                        routes: opened.routes,
                    });
                }
                Err(error) => {
                    inbox.pairing_window.close();
                    machine.status.pairing_window = inbox.pairing_window.status();
                    publish(&machine, &events, &status_tx);
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(error.to_string()));
                    }
                    continue;
                }
            }
        }
        let has_signout_effect = effects.iter().any(|e| matches!(e, Effect::SignOut { .. }));
        if retrying {
            client.refresh();
        }
        if socket_timeout_input
            && matches!(
                machine.status.state,
                remote::RemoteState::Reconnecting { .. }
            )
        {
            invalidate_socket(&client, &socket);
        }
        let only_ping = matches!(effects.as_slice(), [Effect::Ping]);
        let changed = (!quiet_frame && !only_ping) || (!effects.is_empty() && !only_ping);
        if is_pause && matches!(machine.status.state, remote::RemoteState::Paused) {
            let reason = if any_direct_ready {
                runner_core::companion::ClosingReason::RouteDisabled
            } else {
                linger.0.drop_all();
                if let Some(core) = inbox.companion.get() {
                    core.cancel_all_uploads();
                }
                runner_core::companion::ClosingReason::Paused
            };
            if let (Some(routes), Some(relay)) = (channels.as_mut(), socket.as_mut()) {
                drain_pause_notices(
                    routes,
                    relay,
                    reason,
                    &mut machine,
                    &inbox.pairing_window,
                    &root,
                    &clock,
                    &events,
                    &cancel,
                    &mut power_rx,
                    applied_sleep_gen,
                )
                .await;
            }
        }
        if let Some(fingerprint) = revoke.as_deref() {
            if let Some(routes) = &mut direct_channels {
                let _ = routes.revoke(fingerprint);
            }
        }
        let frames = channels::transition(
            &mut channels,
            &linger.0,
            &mut machine,
            &effects,
            revoke.as_deref(),
        );
        channels::sync_devices(&mut machine, channels.as_ref(), direct_channels.as_ref());
        if !frames.is_empty() {
            if let Err(failure) = send_frames(&socket, frames) {
                let snap = *power_rx.borrow();
                let power_closed = socket
                    .as_ref()
                    .is_some_and(|s| s.close_handle.sleep_gen() > applied_sleep_gen)
                    || snap.sleeping
                    || snap.last_sleep_gen > applied_sleep_gen;
                if !power_closed {
                    invalidate_socket(&client, &socket);
                    effects.extend(
                        apply_input(
                            &mut machine,
                            Input::Failure(failure),
                            &clock,
                            &root,
                            trust_writes,
                        )
                        .await
                        .map_err(|_| "Invalid remote transition")?,
                    );
                    channels::transition(&mut channels, &linger.0, &mut machine, &effects, None);
                }
            }
        }
        if starting {
            if let Some(previous) = pending_start.take() {
                let _ = previous.send(Err("Enrollment replaced.".into()));
            }
        }
        let stop_sleep_close = if is_authoritative_stop {
            let snap = *power_rx.borrow();
            (snap.sleeping || snap.last_sleep_gen > applied_sleep_gen)
                .then(|| (snap.last_sleep_gen, snap.close_deadline()))
        } else {
            None
        };
        let completed = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            result = perform(
                &mut machine,
                effects,
                &mut socket,
                &client,
                &store,
                &root,
                &events,
                &status_tx,
                &clock,
                trust_writes,
                &host_gate,
                &mut power_rx,
                &wake_released_rx,
                applied_sleep_gen,
                stop_sleep_close,
                #[cfg(test)]
                &inbox.hooks,
            ) => Some(result),
        };
        let outcome = match completed {
            Some(Ok(PerformOutcome::Done(outcome))) => outcome,
            Some(Ok(PerformOutcome::PowerChanged)) => {
                if !reconcile_power(
                    &mut machine,
                    &mut socket,
                    &mut channels,
                    &mut direct_channels,
                    &linger.0,
                    &mut applied_gen,
                    &mut applied_sleep_gen,
                    &mut last_clock,
                    &mut power_rx,
                    &mut wake_released_rx,
                    &host_gate,
                    &client,
                    &store,
                    &root,
                    &events,
                    &status_tx,
                    &clock,
                    trust_writes,
                    &cancel,
                    #[cfg(test)]
                    &inbox.hooks,
                )
                .await?
                {
                    return Ok(());
                }
                resolve_pending_start(&machine, &mut pending_start);
                RemoteLogout::Removed
            }
            Some(Err(err)) => return Err(err.into()),
            None => {
                if let Some(routes) = &mut direct_channels {
                    routes.clear();
                }
                close_relay(
                    &mut socket,
                    &host_gate,
                    None,
                    tokio::time::Instant::now() + Duration::from_secs(1),
                )
                .await;
                return Ok(());
            }
        };
        let outcome = if logout && had_secrets_before && !has_signout_effect {
            RemoteLogout::StillListed {
                error: machine.status.last_error.clone().unwrap_or_default(),
            }
        } else {
            outcome
        };
        if logout && identity_state.is_recovery() && machine.status.last_error.is_none() {
            machine.status.last_error = identity_state.unavailable_error().map(str::to_owned);
        }
        if socket.is_none() {
            channels = None;
        }
        channels::sync_devices(&mut machine, channels.as_ref(), direct_channels.as_ref());
        let prev_window = machine.status.pairing_window.clone();
        reconcile_pairing_window(
            &mut machine,
            &direct_config,
            &inbox.pairing_window,
            &root,
            trust_writes,
        )
        .await
        .map_err(String::from)?;
        let changed = changed
            || machine.status.pairing_window != prev_window
            || (only_ping
                && !matches!(machine.status.state, remote::RemoteState::Connected { .. }));
        if changed {
            publish(&machine, &events, &status_tx);
        }
        if is_authoritative_stop
            && (power_rx.borrow().generation != applied_gen
                || power_rx.borrow().last_sleep_gen > applied_sleep_gen
                || power_rx.borrow().sleeping != machine.sleeping)
        {
            if !reconcile_power(
                &mut machine,
                &mut socket,
                &mut channels,
                &mut direct_channels,
                &linger.0,
                &mut applied_gen,
                &mut applied_sleep_gen,
                &mut last_clock,
                &mut power_rx,
                &mut wake_released_rx,
                &host_gate,
                &client,
                &store,
                &root,
                &events,
                &status_tx,
                &clock,
                trust_writes,
                &cancel,
                #[cfg(test)]
                &inbox.hooks,
            )
            .await?
            {
                return Ok(());
            }
            resolve_pending_start(&machine, &mut pending_start);
        }
        let waiting_for_code =
            matches!(machine.status.state, remote::RemoteState::Off) && machine.deadline.is_some();
        if starting && waiting_for_code {
            if let Some(previous) = pending_start.take() {
                let _ = previous.send(Err("Enrollment replaced.".into()));
            }
            pending_start = reply;
        } else {
            resolve_pending_start(&machine, &mut pending_start);
            if let Some(reply) = reply {
                let _ = reply.send(Ok(if let Some(opened) = opened_pairing {
                    Reply::PairingWindowOpen(opened)
                } else if logout {
                    Reply::Logout(outcome)
                } else if trust_command {
                    Reply::Trust(machine.trust())
                } else {
                    Reply::Status(Box::new(machine.status.clone()))
                }));
            }
        }

        if machine.shutting_down {
            if let Some(routes) = &mut direct_channels {
                routes.clear();
            }
            return Ok(());
        }
    }
}

fn resolve_pending_start(
    machine: &Machine,
    pending_start: &mut Option<oneshot::Sender<Result<Reply, String>>>,
) {
    let waiting_for_code =
        matches!(machine.status.state, remote::RemoteState::Off) && machine.deadline.is_some();
    if !waiting_for_code {
        if let Some(pending) = pending_start.take() {
            let _ = pending.send(Ok(Reply::Status(Box::new(machine.status.clone()))));
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_power(
    machine: &mut Machine,
    socket: &mut Option<Relay>,
    channels: &mut Option<channels::Channels>,
    direct_channels: &mut Option<channels::Channels>,
    linger: &crate::companion::LingerStore,
    applied_gen: &mut u64,
    applied_sleep_gen: &mut u64,
    last_clock: &mut Option<(chrono::DateTime<Utc>, tokio::time::Instant)>,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &mut watch::Receiver<u64>,
    host_gate: &HostSleepGate,
    client: &transport::HttpClient,
    store: &Arc<dyn SecretStore>,
    root: &std::path::Path,
    events: &crate::events::EventChannel,
    status_tx: &Snapshots,
    clock: &Clock,
    trust_writes: &Arc<channels::TrustWrites>,
    cancel: &CancellationToken,
    #[cfg(test)] hooks: &TestHooks,
) -> Result<bool, String> {
    loop {
        let snap = *power_rx.borrow_and_update();
        if snap.sleeping {
            if *applied_gen != snap.generation
                || *applied_sleep_gen < snap.last_sleep_gen
                || !machine.sleeping
                || socket.is_some()
                || direct_channels.as_ref().is_some_and(|c| !c.is_empty())
            {
                if let Some(routes) = direct_channels.as_mut() {
                    routes.clear();
                }
                if !step_power_input(
                    Input::Sleep,
                    Some((snap.last_sleep_gen, snap.close_deadline())),
                    *applied_sleep_gen,
                    machine,
                    socket,
                    channels,
                    direct_channels,
                    linger,
                    power_rx,
                    wake_released_rx,
                    host_gate,
                    client,
                    store,
                    root,
                    events,
                    status_tx,
                    clock,
                    trust_writes,
                    cancel,
                    #[cfg(test)]
                    hooks,
                )
                .await?
                {
                    return Ok(false);
                }
                if socket.is_some() {
                    close_relay(
                        socket,
                        host_gate,
                        Some(snap.last_sleep_gen),
                        snap.close_deadline(),
                    )
                    .await;
                } else {
                    host_gate.clear_active(Some(snap.last_sleep_gen), None);
                }
                *applied_gen = snap.generation;
                *applied_sleep_gen = snap.last_sleep_gen;
                *last_clock = None;
                host_gate.mark_parked(snap.generation);
                continue;
            }
            host_gate.mark_parked(snap.generation);
            return Ok(true);
        } else if snap.generation != *applied_gen
            || snap.last_sleep_gen > *applied_sleep_gen
            || machine.sleeping
        {
            if *wake_released_rx.borrow_and_update() < snap.generation {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        if let Some(routes) = direct_channels.as_mut() {
                            routes.clear();
                        }
                        close_relay(
                            socket,
                            host_gate,
                            None,
                            tokio::time::Instant::now() + Duration::from_secs(1),
                        )
                        .await;
                        return Ok(false);
                    }
                    changed = power_rx.changed() => {
                        if changed.is_err() {
                            return Ok(true);
                        }
                        continue;
                    }
                    changed = wake_released_rx.changed() => {
                        if changed.is_err() {
                            return Ok(true);
                        }
                        continue;
                    }
                }
            }
            let current = *power_rx.borrow_and_update();
            if current.sleeping || current.generation != snap.generation {
                continue;
            }
            if snap.last_sleep_gen > *applied_sleep_gen {
                if let Some(routes) = direct_channels.as_mut() {
                    routes.clear();
                }
                if !step_power_input(
                    Input::Sleep,
                    Some((snap.last_sleep_gen, snap.close_deadline())),
                    *applied_sleep_gen,
                    machine,
                    socket,
                    channels,
                    direct_channels,
                    linger,
                    power_rx,
                    wake_released_rx,
                    host_gate,
                    client,
                    store,
                    root,
                    events,
                    status_tx,
                    clock,
                    trust_writes,
                    cancel,
                    #[cfg(test)]
                    hooks,
                )
                .await?
                {
                    return Ok(false);
                }
                if socket.is_some() {
                    close_relay(
                        socket,
                        host_gate,
                        Some(snap.last_sleep_gen),
                        snap.close_deadline(),
                    )
                    .await;
                } else {
                    host_gate.clear_active(Some(snap.last_sleep_gen), None);
                }
                *applied_sleep_gen = snap.last_sleep_gen;
            }
            if !step_power_input(
                Input::Wake,
                None,
                *applied_sleep_gen,
                machine,
                socket,
                channels,
                direct_channels,
                linger,
                power_rx,
                wake_released_rx,
                host_gate,
                client,
                store,
                root,
                events,
                status_tx,
                clock,
                trust_writes,
                cancel,
                #[cfg(test)]
                hooks,
            )
            .await?
            {
                return Ok(false);
            }
            *applied_gen = snap.generation;
            *applied_sleep_gen = snap.last_sleep_gen;
            *last_clock = None;
            continue;
        } else {
            return Ok(true);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn step_power_input(
    input: Input,
    sleep_close: Option<(u64, tokio::time::Instant)>,
    applied_sleep_gen: u64,
    machine: &mut Machine,
    socket: &mut Option<Relay>,
    channels: &mut Option<channels::Channels>,
    direct_channels: &mut Option<channels::Channels>,
    linger: &crate::companion::LingerStore,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
    host_gate: &HostSleepGate,
    client: &transport::HttpClient,
    store: &Arc<dyn SecretStore>,
    root: &std::path::Path,
    events: &crate::events::EventChannel,
    status_tx: &Snapshots,
    clock: &Clock,
    trust_writes: &Arc<channels::TrustWrites>,
    cancel: &CancellationToken,
    #[cfg(test)] hooks: &TestHooks,
) -> Result<bool, String> {
    let effects = apply_input(machine, input, clock, root, trust_writes)
        .await
        .map_err(|error| match error {
            ApplyError::Command(error) => error,
            ApplyError::Persistence(error) => error.into(),
        })?;
    let _ = channels::transition(channels, linger, machine, &effects, None);
    let completed = tokio::select! {
        result = perform(
            machine,
            effects,
            socket,
            client,
            store,
            root,
            events,
            status_tx,
            clock,
            trust_writes,
            host_gate,
            power_rx,
            wake_released_rx,
            applied_sleep_gen,
            sleep_close,
            #[cfg(test)]
            hooks,
        ) => Some(result),
        _ = cancel.cancelled() => None,
    };
    match completed {
        Some(Ok(_)) => {}
        Some(Err(err)) => return Err(err.into()),
        None => {
            if let Some(routes) = direct_channels.as_mut() {
                routes.clear();
            }
            close_relay(
                socket,
                host_gate,
                sleep_close.map(|(g, _)| g),
                sleep_close
                    .map(|(_, d)| d)
                    .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(1)),
            )
            .await;
            return Ok(false);
        }
    }
    if socket.is_none() {
        *channels = None;
    }
    channels::sync_devices(machine, channels.as_ref(), direct_channels.as_ref());
    publish(machine, events, status_tx);
    Ok(true)
}

fn publish(machine: &Machine, events: &crate::events::EventChannel, tx: &Snapshots) {
    let trust = machine.trust();
    if *tx.trust.borrow() != trust {
        tx.trust.send_replace(trust.clone());
        events.emit("remote/trust", &trust);
    }
    publish_status(machine, events, tx);
}
fn publish_status(machine: &Machine, events: &crate::events::EventChannel, tx: &Snapshots) {
    if *tx.status.borrow() != machine.status {
        let state = match machine.status.state {
            remote::RemoteState::Off => "off",
            remote::RemoteState::Enrolling { .. } => "enrolling",
            remote::RemoteState::Confirming { .. } => "confirming",
            remote::RemoteState::Connecting { .. } => "connecting",
            remote::RemoteState::Connected { .. } => "connected",
            remote::RemoteState::Reconnecting { .. } => "reconnecting",
            remote::RemoteState::Paused => "paused",
            remote::RemoteState::Stopped { .. } => "stopped",
        };
        log::info!(
            "remote: state {state}, origin {}",
            remote::redact(&machine.status.origin)
        );
        tx.status.send_replace(machine.status.clone());
        events.emit("remote/status", &machine.status);
    }
}
async fn wait_for_rpc_fence(
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
) -> Option<liveness::PowerSnapshot> {
    let mut released_rx = wake_released_rx.clone();
    loop {
        let snap = *power_rx.borrow_and_update();
        if snap.sleeping {
            return None;
        }
        if *released_rx.borrow_and_update() >= snap.generation {
            return Some(snap);
        }
        tokio::select! {
            biased;
            changed = power_rx.changed() => {
                if changed.is_err() {
                    return None;
                }
            }
            changed = released_rx.changed() => {
                if changed.is_err() {
                    return None;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn perform(
    machine: &mut Machine,
    effects: Vec<Effect>,
    socket: &mut Option<Relay>,
    client: &transport::HttpClient,
    store: &Arc<dyn SecretStore>,
    root: &std::path::Path,
    events: &crate::events::EventChannel,
    tx: &Snapshots,
    clock: &Clock,
    trust_writes: &Arc<channels::TrustWrites>,
    host_gate: &HostSleepGate,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
    applied_sleep_gen: u64,
    sleep_close: Option<(u64, tokio::time::Instant)>,
    #[cfg(test)] hooks: &TestHooks,
) -> Result<PerformOutcome, &'static str> {
    let mut queue: std::collections::VecDeque<_> = effects.into();
    let mut outcome = RemoteLogout::Removed;
    while let Some(effect) = queue.pop_front() {
        let input = match effect {
            Effect::Log(message) => {
                log::info!("{}", remote::redact(&message));
                None
            }
            Effect::Start(request) => {
                if power_rx.borrow().sleeping {
                    return Ok(PerformOutcome::PowerChanged);
                }
                let remaining = machine
                    .start_deadline()
                    .and_then(|at| at.signed_duration_since(clock.now()).to_std().ok())
                    .unwrap_or_default();
                match tokio::time::timeout(
                    remaining,
                    wait_for_rpc_fence(power_rx, wake_released_rx),
                )
                .await
                {
                    Ok(None) => return Ok(PerformOutcome::PowerChanged),
                    Err(_) => {
                        log::warn!("remote RPC StartEnrollment: transport failure (timeout)");
                        Some(Input::Started(Err(transport::Failure::network())))
                    }
                    Ok(Some(_admitted)) => {
                        let remaining = machine
                            .start_deadline()
                            .and_then(|at| at.signed_duration_since(clock.now()).to_std().ok())
                            .unwrap_or_default();
                        let generation = client.generation();
                        let res = tokio::time::timeout(
                            remaining,
                            transport::rpc(
                                client,
                                &machine.status.origin,
                                "StartEnrollment",
                                None,
                                &request,
                            ),
                        )
                        .await
                        .unwrap_or_else(|_| {
                            log::warn!("remote RPC StartEnrollment: transport failure (timeout)");
                            client.invalidate_generation(generation);
                            Err(transport::Failure::network())
                        });
                        if power_rx.borrow().sleeping {
                            machine.sleeping = true;
                        }
                        Some(Input::Started(res))
                    }
                }
            }
            Effect::Poll(request) => {
                #[cfg(test)]
                if let Some(gate) = TestHooks::take(&hooks.poll_gate) {
                    gate.wait().await;
                }
                if power_rx.borrow().sleeping {
                    return Ok(PerformOutcome::PowerChanged);
                }
                let fence = if let Some(deadline) = machine.poll_deadline() {
                    let remaining = deadline
                        .signed_duration_since(clock.now())
                        .to_std()
                        .unwrap_or_default();
                    tokio::time::timeout(remaining, wait_for_rpc_fence(power_rx, wake_released_rx))
                        .await
                } else {
                    Ok(wait_for_rpc_fence(power_rx, wake_released_rx).await)
                };
                match fence {
                    Ok(None) => return Ok(PerformOutcome::PowerChanged),
                    Err(_) => Some(Input::Deadline),
                    Ok(Some(_admitted)) => {
                        let res = transport::rpc(
                            client,
                            &machine.status.origin,
                            "PollEnrollment",
                            None,
                            &request,
                        )
                        .await;
                        if power_rx.borrow().sleeping {
                            machine.sleeping = true;
                        }
                        Some(Input::Polled(res))
                    }
                }
            }
            Effect::Connect => {
                publish_status(machine, events, tx);
                close_relay(
                    socket,
                    host_gate,
                    None,
                    tokio::time::Instant::now() + Duration::from_secs(1),
                )
                .await;
                let Some((dial_guard, dial_gen, admitted_sleep_gen)) =
                    host_gate.try_begin_dial(power_rx, wake_released_rx, applied_sleep_gen)
                else {
                    return Ok(PerformOutcome::PowerChanged);
                };
                if let (Some(s), Some(secrets)) = (&machine.saved, &machine.secrets) {
                    let relay_url = s.relay_url.clone();
                    let credential = secrets.credential.clone();
                    let activated = s.activated;
                    let claim_expires_at = s.claim_expires_at;
                    let host_info = remote::HostInfo::current();
                    let pre_http_gen = client.generation();
                    enum DialAbort {
                        Power(liveness::PowerSnapshot),
                        Failure(transport::Failure),
                    }
                    let upgrade_res = {
                        let upgrade = transport::connect_upgrade(client, &relay_url, &credential);
                        tokio::pin!(upgrade);
                        loop {
                            let snap = *power_rx.borrow_and_update();
                            if snap.sleeping
                                || snap.last_sleep_gen > admitted_sleep_gen
                                || snap.generation != dial_gen
                            {
                                break Err(DialAbort::Power(snap));
                            }
                            tokio::select! {
                                biased;
                                changed = power_rx.changed() => {
                                    if changed.is_err() {
                                        break Err(DialAbort::Failure(transport::Failure::network()));
                                    }
                                }
                                res = &mut upgrade => break match res {
                                    Ok(upgraded) => Ok(upgraded),
                                    Err(f) => Err(DialAbort::Failure(f)),
                                },
                            }
                        }
                    };
                    let (mut ws, generation) = match upgrade_res {
                        Ok(upgraded) => upgraded,
                        Err(DialAbort::Power(snap)) => {
                            client.invalidate_generation(pre_http_gen);
                            let park_gen = if snap.sleeping {
                                snap.generation
                            } else {
                                snap.last_sleep_gen
                            };
                            dial_guard.finish_park(None, park_gen, None, false);
                            return Ok(PerformOutcome::PowerChanged);
                        }
                        Err(DialAbort::Failure(f)) => {
                            drop(dial_guard);
                            queue.extend(
                                apply_input(machine, Input::Failure(f), clock, root, trust_writes)
                                    .await
                                    .map_err(|error| match error {
                                        ApplyError::Command(_) => "Invalid remote transition",
                                        ApplyError::Persistence(error) => error,
                                    })?,
                            );
                            continue;
                        }
                    };
                    let hello_res = {
                        #[cfg(test)]
                        let hello_gate = TestHooks::take(&hooks.hello_gate);
                        let hello = async {
                            #[cfg(test)]
                            if let Some(gate) = hello_gate {
                                gate.wait().await;
                            }
                            transport::send_hello(&mut ws, &host_info).await
                        };
                        tokio::pin!(hello);
                        loop {
                            let snap = *power_rx.borrow_and_update();
                            if snap.sleeping
                                || snap.last_sleep_gen > admitted_sleep_gen
                                || snap.generation != dial_gen
                            {
                                break Err(DialAbort::Power(snap));
                            }
                            tokio::select! {
                                biased;
                                changed = power_rx.changed() => {
                                    if changed.is_err() {
                                        break Err(DialAbort::Failure(transport::Failure::network()));
                                    }
                                }
                                res = &mut hello => break match res {
                                    Ok(()) => Ok(()),
                                    Err(f) => Err(DialAbort::Failure(f)),
                                },
                            }
                        }
                    };
                    match hello_res {
                        Ok(()) => {
                            #[cfg(test)]
                            if let Some(gate) =
                                TestHooks::take(&hooks.post_hello_before_install_gate)
                            {
                                gate.wait().await;
                            }
                            let relay = Relay::new(ws, Some(generation));
                            match dial_guard.finish_install(
                                admitted_sleep_gen,
                                relay.close_handle(),
                                power_rx,
                                wake_released_rx,
                            ) {
                                Ok(()) => {
                                    *socket = Some(relay);
                                    machine.deadline =
                                        Some((clock.now() + chrono::Duration::seconds(10)).min(
                                            if activated {
                                                chrono::DateTime::<Utc>::MAX_UTC
                                            } else {
                                                claim_expires_at
                                            },
                                        ));
                                    None
                                }
                                Err((dial_guard, sleep_gen, deadline)) => {
                                    relay.close_handle.trigger_close(
                                        Some(sleep_gen),
                                        CloseCode::Away,
                                        deadline,
                                        None,
                                    );
                                    let close_outcome =
                                        relay.close_handle.wait_done(deadline).await;
                                    drop(relay);
                                    client.invalidate_generation(generation);
                                    let snap = *power_rx.borrow();
                                    let park_gen = if snap.sleeping {
                                        snap.generation.max(sleep_gen)
                                    } else {
                                        sleep_gen
                                    };
                                    dial_guard.finish_park(
                                        Some(sleep_gen),
                                        park_gen,
                                        Some(close_outcome),
                                        true,
                                    );
                                    return Ok(PerformOutcome::PowerChanged);
                                }
                            }
                        }
                        Err(DialAbort::Power(snap)) => {
                            let close_outcome = transport::close_raw_socket(
                                ws,
                                CloseCode::Away,
                                snap.close_deadline(),
                            )
                            .await;
                            client.invalidate_generation(generation);
                            let park_gen = if snap.sleeping {
                                snap.generation
                            } else {
                                snap.last_sleep_gen
                            };
                            dial_guard.finish_park(None, park_gen, Some(close_outcome), false);
                            return Ok(PerformOutcome::PowerChanged);
                        }
                        Err(DialAbort::Failure(f)) => {
                            drop(ws);
                            client.invalidate_generation(generation);
                            drop(dial_guard);
                            Some(Input::Failure(f))
                        }
                    }
                } else {
                    drop(dial_guard);
                    Some(Input::Failure(transport::Failure::protocol()))
                }
            }
            Effect::Ping => match send_frames(socket, [Message::Ping(Vec::new().into())]) {
                Ok(()) => None,
                Err(failure) => {
                    invalidate_socket(client, socket);
                    Some(Input::Failure(failure))
                }
            },
            Effect::Close => {
                let (completed_sleep_gen, deadline) = match sleep_close {
                    Some((g, d)) => (Some(g), d),
                    None => (None, tokio::time::Instant::now() + Duration::from_secs(1)),
                };
                close_relay(socket, host_gate, completed_sleep_gen, deadline).await;
                None
            }
            Effect::Store => {
                #[cfg(test)]
                if let Some(gate) = TestHooks::take(&hooks.store_gate) {
                    gate.wait().await;
                }
                let store = store.clone();
                let origin = machine.status.origin.clone();
                let secrets = machine.secrets.clone();
                let saved = machine.saved.clone();
                let root = root.to_path_buf();
                tokio::task::spawn_blocking(move || -> Result<(), &'static str> {
                    if let Some(secrets) = secrets {
                        let bytes = serde_json::to_vec(&secrets)
                            .map_err(|_| "Could not encode remote secrets")?;
                        store.put(&origin, &bytes)?;
                    }
                    if let Some(saved) = saved {
                        saved.save(&root)?;
                    }
                    Ok(())
                })
                .await
                .map_err(|_| "Remote secret-store worker failed")??;
                None
            }
            Effect::SaveTrust => {
                #[cfg(test)]
                if let Some(gate) = TestHooks::take(&hooks.save_trust_gate) {
                    gate.wait().await;
                }
                let trust = machine.trust.clone();
                let root = root.to_path_buf();
                let receipt = trust_writes.save_for_machine(machine, trust, root).await?;
                let outcome = trust_writes.reconcile_receipt(&receipt, machine);
                if outcome.private_match_changed {
                    emit_device_matches_changed(events, &tx.match_revision);
                }
                None
            }
            Effect::SaveIdentity => {
                let store = store.clone();
                let identity = machine
                    .identity
                    .clone()
                    .ok_or("Host identity is unavailable")?;
                tokio::task::spawn_blocking(move || identity.save(store.as_ref()))
                    .await
                    .map_err(|_| "Host identity worker failed")??;
                None
            }
            Effect::Save => {
                if let Some(saved) = &machine.saved {
                    let saved = saved.clone();
                    let root = root.to_path_buf();
                    tokio::task::spawn_blocking(move || saved.save(&root))
                        .await
                        .map_err(|_| "Remote state worker failed")??;
                }
                None
            }
            Effect::Delete(origin) => {
                #[cfg(test)]
                if let Some(gate) = TestHooks::take(&hooks.delete_gate) {
                    gate.wait().await;
                }
                let store = store.clone();
                let root = root.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    store.delete(&origin)?;
                    Saved::delete(&root)
                })
                .await
                .map_err(|_| "Remote cleanup worker failed")??;
                None
            }
            Effect::SignOut {
                origin,
                credential,
                name,
                account,
            } => {
                publish_status(machine, events, tx);
                let can_send = wait_for_rpc_fence(power_rx, wake_released_rx)
                    .await
                    .is_some();
                if !can_send {
                    let error = format!("Couldn't reach the service, so \"{name}\" is still listed on @{account}'s account. Remove it in the web panel.");
                    machine.status.last_error = Some(error.clone());
                    outcome = RemoteLogout::StillListed { error };
                } else {
                    let result: Result<remote::Empty, _> = transport::rpc(
                        client,
                        &origin,
                        "SignOutHost",
                        Some(&credential),
                        &remote::Empty {},
                    )
                    .await;
                    if let Err(f) = result {
                        if f.code != "unauthenticated" {
                            let error = format!("Couldn't reach the service, so \"{name}\" is still listed on @{account}'s account. Remove it in the web panel.");
                            machine.status.last_error = Some(error.clone());
                            outcome = RemoteLogout::StillListed { error };
                        }
                    }
                }
                None
            }
        };
        if let Some(input) = input {
            let effects = apply_input(machine, input, clock, root, trust_writes)
                .await
                .map_err(|error| match error {
                    ApplyError::Command(_) => "Invalid remote transition",
                    ApplyError::Persistence(error) => error,
                })?;
            queue.extend(effects);
        }
    }
    Ok(PerformOutcome::Done(outcome))
}
const WRITER_CAPACITY: usize = 64;
const CONTROL_HEADROOM: usize = channels::MAX_CHANNELS + 4;

enum Write {
    Frame(Message),
    Flush,
    FlushAck(oneshot::Sender<()>),
}
struct Relay {
    stream: futures_util::stream::SplitStream<transport::Socket>,
    tx: mpsc::Sender<Write>,
    close_handle: WriterCloseHandle,
    task: tokio::task::JoinHandle<()>,
    generation: Option<u64>,
}
async fn finish_relay_close(
    req: CloseRequest,
    sink: &mut futures_util::stream::SplitSink<transport::Socket, Message>,
    done: &DoneGuard,
) {
    let outcome = if tokio::time::Instant::now() >= req.deadline {
        liveness::CloseOutcome::TimedOut
    } else {
        match tokio::time::timeout_at(req.deadline, async {
            sink.feed(Message::Close(Some(req.frame))).await?;
            sink.flush().await
        })
        .await
        {
            Ok(Ok(())) => liveness::CloseOutcome::Sent,
            Ok(Err(_)) => liveness::CloseOutcome::AlreadyClosed,
            Err(_) => liveness::CloseOutcome::TimedOut,
        }
    };
    done.finish(outcome);
    if let Some(on_done) = req.on_done {
        on_done(outcome);
    }
}

impl Relay {
    fn new(socket: transport::Socket, generation: Option<u64>) -> Self {
        let (mut sink, stream) = socket.split();
        let (tx, mut rx) = mpsc::channel::<Write>(WRITER_CAPACITY);
        let (close_tx, mut close_rx) = oneshot::channel::<CloseRequest>();
        let (done_tx, _) = watch::channel(None);
        let task_done = done_tx.clone();
        let task = tokio::spawn(async move {
            let done = DoneGuard::new(task_done);
            loop {
                let first = tokio::select! {
                    biased;
                    req = &mut close_rx => {
                        if let Ok(req) = req {
                            finish_relay_close(req, &mut sink, &done).await;
                        }
                        return;
                    }
                    item = rx.recv() => match item {
                        Some(item) => item,
                        None => return,
                    }
                };
                let mut next = Some(first);
                let mut closing = false;
                let mut flush_acks = Vec::new();
                for index in 0..WRITER_CAPACITY {
                    if let Ok(req) = close_rx.try_recv() {
                        finish_relay_close(req, &mut sink, &done).await;
                        return;
                    }
                    let Some(frame) = next.take() else {
                        break;
                    };
                    match frame {
                        Write::Frame(frame) => {
                            closing = matches!(frame, Message::Close(_));
                            let feed = sink.feed(frame);
                            tokio::pin!(feed);
                            let fed = tokio::select! {
                                biased;
                                req = &mut close_rx => {
                                    if let Ok(req) = req {
                                        finish_relay_close(req, &mut sink, &done).await;
                                    }
                                    return;
                                }
                                res = tokio::time::timeout(Duration::from_secs(10), &mut feed) => res,
                            };
                            if !matches!(fed, Ok(Ok(()))) {
                                return;
                            }
                        }
                        Write::Flush => {}
                        Write::FlushAck(ack) => flush_acks.push(ack),
                    }
                    if closing || index + 1 == WRITER_CAPACITY {
                        break;
                    }
                    next = rx.try_recv().ok();
                }
                if let Ok(req) = close_rx.try_recv() {
                    finish_relay_close(req, &mut sink, &done).await;
                    return;
                }
                let flush = sink.flush();
                tokio::pin!(flush);
                let flushed = tokio::select! {
                    biased;
                    req = &mut close_rx => {
                        if let Ok(req) = req {
                            finish_relay_close(req, &mut sink, &done).await;
                        }
                        return;
                    }
                    res = tokio::time::timeout(Duration::from_secs(10), &mut flush) => res,
                };
                if !matches!(flushed, Ok(Ok(()))) {
                    return;
                }
                for ack in flush_acks {
                    let _ = ack.send(());
                }
                if closing {
                    return;
                }
            }
        });
        let close_handle = WriterCloseHandle::new(close_tx, task.abort_handle(), done_tx);
        Self {
            stream,
            tx,
            close_handle,
            task,
            generation,
        }
    }

    fn close_handle(&self) -> WriterCloseHandle {
        self.close_handle.clone()
    }
}
fn invalidate_socket(client: &transport::HttpClient, socket: &Option<Relay>) {
    if let Some(generation) = socket.as_ref().and_then(|s| s.generation) {
        client.invalidate_generation(generation);
    }
}
impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn send_frames(
    socket: &Option<Relay>,
    frames: impl IntoIterator<Item = Message>,
) -> Result<(), transport::Failure> {
    let socket = socket.as_ref().ok_or_else(transport::Failure::network)?;
    for frame in frames {
        socket
            .tx
            .try_send(Write::Frame(frame))
            .map_err(|_| transport::Failure::network())?;
    }
    Ok(())
}

async fn send_pause_write(
    relay: &Relay,
    write: Write,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    applied_sleep_gen: u64,
) -> bool {
    let send = relay.tx.send(write);
    tokio::pin!(send);
    loop {
        let snap = *power_rx.borrow();
        if relay.close_handle.sleep_gen() > applied_sleep_gen
            || snap.sleeping
            || snap.last_sleep_gen > applied_sleep_gen
        {
            return false;
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return false,
            changed = power_rx.changed() => {
                if changed.is_err() {
                    return false;
                }
            }
            res = tokio::time::timeout_at(deadline, &mut send) => {
                return matches!(res, Ok(Ok(())));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn drain_direct_closing_notices(
    routes: &mut channels::Channels,
    routes_to_close: &[remote::RouteKind],
    reason: runner_core::companion::ClosingReason,
    machine: &mut Machine,
    pairing_window: &pairing_window::PairingWindow,
    root: &std::path::Path,
    clock: &Clock,
    events: &crate::events::EventChannel,
    cancel: &CancellationToken,
) {
    let mut pending = routes.begin_closing_routes(routes_to_close, reason);
    if pending.is_empty() {
        return;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !pending.is_empty() {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep_until(deadline) => break,
            event = routes.next() => {
                match event {
                    channels::Event::Handshake {
                        channel,
                        reply,
                        ..
                    } if routes
                        .route_of(channel)
                        .is_some_and(|r| routes_to_close.contains(&r)) =>
                    {
                        let _ = reply.send(channels::Decision::Reject(
                            runner_core::companion::channel::Reject::BadHandshake,
                        ));
                    }
                    channels::Event::InstallationProof { reply, .. } => {
                        drop(reply);
                    }
                    event => {
                        if let channels::Event::Finished { channel, .. } = &event {
                            pending.remove(channel);
                        }
                        let _ = routes.handle(event, machine, pairing_window, root, clock, events);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn drain_pause_notices(
    routes: &mut channels::Channels,
    relay: &mut Relay,
    reason: runner_core::companion::ClosingReason,
    machine: &mut Machine,
    pairing_window: &pairing_window::PairingWindow,
    root: &std::path::Path,
    clock: &Clock,
    events: &crate::events::EventChannel,
    cancel: &CancellationToken,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    applied_sleep_gen: u64,
) {
    let mut pending = routes.begin_closing(reason);
    if pending.is_empty() {
        return;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    let mut sent_any = false;
    let power_interrupted =
        |close_handle: &WriterCloseHandle, power_rx: &watch::Receiver<liveness::PowerSnapshot>| {
            let snap = *power_rx.borrow();
            close_handle.sleep_gen() > applied_sleep_gen
                || snap.sleeping
                || snap.last_sleep_gen > applied_sleep_gen
        };
    while !pending.is_empty() {
        if power_interrupted(&relay.close_handle, power_rx) {
            return;
        }
        enum PauseWake {
            Event(Box<channels::Event>),
            Frame(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
            Break,
            Return,
            Continue,
        }
        let wake = tokio::select! {
            biased;
            _ = cancel.cancelled() => PauseWake::Return,
            changed = power_rx.changed() => {
                if changed.is_err() || power_interrupted(&relay.close_handle, power_rx) {
                    PauseWake::Return
                } else {
                    PauseWake::Continue
                }
            }
            _ = tokio::time::sleep_until(deadline) => PauseWake::Break,
            event = routes.next() => PauseWake::Event(Box::new(event)),
            frame = relay.stream.next() => PauseWake::Frame(frame),
        };
        match wake {
            PauseWake::Return => return,
            PauseWake::Break => break,
            PauseWake::Continue => continue,
            PauseWake::Frame(frame) => match frame {
                Some(Ok(Message::Binary(bytes))) => {
                    if let Some((id, payload)) = runner_core::companion::channel::unwrap(&bytes) {
                        if !routes.feed(id, payload) {
                            pending.remove(&id);
                        }
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if text.len() <= remote::MAX_CONTROL_SIZE {
                        if let Ok(remote::Control::ChannelClosed { channel }) =
                            serde_json::from_str::<remote::Control>(&text)
                        {
                            routes.closed(channel);
                            pending.remove(&channel);
                        }
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => return,
            },
            PauseWake::Event(event) => match *event {
                channels::Event::Handshake { reply, .. } => {
                    let _ = reply.send(channels::Decision::Reject(
                        runner_core::companion::channel::Reject::BadHandshake,
                    ));
                }
                channels::Event::InstallationProof { reply, .. } => {
                    drop(reply);
                }
                event => {
                    if let channels::Event::Finished { channel, .. } = &event {
                        pending.remove(channel);
                    }
                    if let Some(frame) =
                        routes.handle(event, machine, pairing_window, root, clock, events)
                    {
                        if !send_pause_write(
                            relay,
                            Write::Frame(frame),
                            deadline,
                            cancel,
                            power_rx,
                            applied_sleep_gen,
                        )
                        .await
                        {
                            return;
                        }
                        sent_any = true;
                    }
                }
            },
        }
    }
    if !sent_any || power_interrupted(&relay.close_handle, power_rx) {
        return;
    }
    let (ack_tx, ack_rx) = oneshot::channel();
    if !send_pause_write(
        relay,
        Write::FlushAck(ack_tx),
        deadline,
        cancel,
        power_rx,
        applied_sleep_gen,
    )
    .await
    {
        return;
    }
    tokio::pin!(ack_rx);
    loop {
        if power_interrupted(&relay.close_handle, power_rx) {
            break;
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            changed = power_rx.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            _ = tokio::time::timeout_at(deadline, &mut ack_rx) => break,
        }
    }
}
async fn close_relay(
    socket: &mut Option<Relay>,
    host_gate: &HostSleepGate,
    completed_sleep_gen: Option<u64>,
    deadline: tokio::time::Instant,
) -> Option<liveness::CloseOutcome> {
    let outcome = if let Some(s) = socket.take() {
        s.close_handle
            .trigger_close(completed_sleep_gen, CloseCode::Away, deadline, None);
        let outcome = s.close_handle.wait_done(deadline).await;
        if outcome == liveness::CloseOutcome::TimedOut {
            log::warn!("remote: host relay close timed out; aborting writer");
        }
        drop(s);
        Some(outcome)
    } else {
        None
    };
    host_gate.clear_active(completed_sleep_gen, outcome);
    outcome
}

#[cfg(test)]
mod tests;

#[derive(Clone, Default)]
struct Clock {
    #[cfg(test)]
    wall: Option<Arc<std::sync::Mutex<chrono::DateTime<Utc>>>>,
    #[cfg(test)]
    disable_native_watch: bool,
}
impl Clock {
    fn now(&self) -> chrono::DateTime<Utc> {
        #[cfg(test)]
        if let Some(wall) = &self.wall {
            return *wall.lock().unwrap();
        }
        Utc::now()
    }
    fn monotonic(&self) -> tokio::time::Instant {
        tokio::time::Instant::now()
    }
    fn native_watch(&self) -> bool {
        #[cfg(test)]
        {
            !self.disable_native_watch
        }
        #[cfg(not(test))]
        {
            true
        }
    }
}
