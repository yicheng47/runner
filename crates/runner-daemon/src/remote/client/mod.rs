mod attachments;
mod directory;
mod route;
mod terminal;
mod upload;

#[cfg(test)]
use super::TestGate;
use super::{
    liveness,
    persistence::Saved,
    store::{ClientKey, ClientKeys, SecretStore, Secrets},
    transport, Clock, WriterCloseHandle, SLEEPING_ERROR,
};
use futures_util::future::BoxFuture;
use runner_core::{
    companion as c,
    protocol::terminal::TerminalAttachment,
    remote::{
        self, Computer, ComputerRoutePolicy, DirectEndpoint, DirectEndpointSaveResult,
        DirectEndpointTestResult, DirectProbeFailureKind, DirectRouteDiagnostic, RemoteState,
        RemoteStatus, RemoteTerminal, RemoteTrust, RouteKind, Secret,
    },
};
use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex as StdMutex,
    },
};
use tokio::{
    sync::{mpsc, oneshot, watch, Mutex},
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone)]
pub(super) struct Context {
    pub origin: String,
    pub host_id: String,
    pub name: String,
    pub credential: Secret,
}

#[derive(Clone)]
pub(super) enum DialTarget {
    Lan(DirectEndpoint),
    Tailscale(DirectEndpoint),
    Relay { context: Context, host_id: String },
}

impl DialTarget {
    pub(super) fn kind(&self) -> RouteKind {
        match self {
            Self::Lan(_) => RouteKind::Lan,
            Self::Tailscale(_) => RouteKind::Tailscale,
            Self::Relay { .. } => RouteKind::Relay,
        }
    }

    pub(super) fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Lan(a), Self::Lan(b)) => a == b,
            (Self::Tailscale(a), Self::Tailscale(b)) => a == b,
            (
                Self::Relay {
                    context: ca,
                    host_id: ha,
                },
                Self::Relay {
                    context: cb,
                    host_id: hb,
                },
            ) => ca.origin == cb.origin && ca.host_id == cb.host_id && ha == hb,
            _ => false,
        }
    }
}

struct PairRequest {
    fingerprint: String,
    secret: Secret,
    mode: runner_core::companion::channel::PairMode,
    targets: Vec<DialTarget>,
    context_opt: Option<Context>,
    expected_name: Option<String>,
    relay_host_id: Option<String>,
    relay_origin: String,
    fallback_lan: Option<DirectEndpoint>,
    fallback_tailscale: Option<DirectEndpoint>,
    fallback_info: Option<remote::HostInfo>,
}

pub(super) trait Service: Send + Sync {
    fn list<'a>(&'a self, context: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>>;
    fn open<'a>(
        &'a self,
        context: &'a Context,
        host_id: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>;
    fn open_direct<'a>(
        &'a self,
        endpoint: &'a DirectEndpoint,
        timeout: Duration,
    ) -> BoxFuture<'a, std::result::Result<transport::Socket, transport::Failure>> {
        Box::pin(async move {
            transport::connect_direct(&endpoint.address, endpoint.port, timeout).await
        })
    }
    fn open_direct_bound<'a>(
        &'a self,
        target: std::net::SocketAddr,
        tunnel_binding: &'a super::tailscale::TunnelBinding,
        host_header: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, std::result::Result<transport::BoundDirectConnection, transport::Failure>>
    {
        Box::pin(async move {
            transport::connect_direct_bound(target, tunnel_binding, host_header, timeout).await
        })
    }
}
struct HttpService(transport::HttpClient);
impl Service for HttpService {
    fn list<'a>(&'a self, context: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
        Box::pin(async move {
            let response: remote::Computers = transport::rpc_service(
                &self.0,
                &context.origin,
                "HostClientService",
                "ListAccountHosts",
                Some(&context.credential),
                &remote::Empty {},
            )
            .await
            .map_err(|f| format!("Could not list computers: {}.", f.code))?;
            Ok(response.hosts)
        })
    }
    fn open<'a>(
        &'a self,
        context: &'a Context,
        host_id: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
    {
        Box::pin(async move {
            let (socket, generation) =
                transport::connect_client(&self.0, &context.origin, host_id, &context.credential)
                    .await?;
            Ok((socket, Some(generation)))
        })
    }
}
struct Directory {
    origin: String,
    host: String,
    http_generation: u64,
    expires: Instant,
    computers: Result<Vec<Computer>>,
}
impl Directory {
    fn is_fresh(&self, context: &Context, http_generation: u64, now: Instant) -> bool {
        self.origin == context.origin
            && self.host == context.host_id
            && self.expires > now
            && (self.computers.is_ok()
                || is_rate_limited(&self.computers)
                || self.http_generation == http_generation)
    }
}
struct InFlightListRefresh {
    id: u64,
    origin: String,
    host_id: String,
    account_epoch: u64,
    done: watch::Receiver<bool>,
    unclaimed_tx: Option<watch::Sender<bool>>,
}
struct ListRefreshGuard {
    client: Client,
    id: u64,
    done_tx: watch::Sender<bool>,
}
impl Drop for ListRefreshGuard {
    fn drop(&mut self) {
        let mut slot = self
            .client
            .0
            .list_refresh
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|entry| entry.id == self.id) {
            *slot = None;
        }
        drop(slot);
        self.done_tx.send_replace(true);
    }
}
struct ListRefreshReservation {
    client: Client,
    id: u64,
}
impl Drop for ListRefreshReservation {
    fn drop(&mut self) {
        let unclaimed_tx = {
            let mut slot = self
                .client
                .0
                .list_refresh
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slot
                .as_ref()
                .is_some_and(|entry| entry.id == self.id && entry.unclaimed_tx.is_some())
            {
                slot.take().and_then(|entry| entry.unclaimed_tx)
            } else {
                None
            }
        };
        if let Some(done_tx) = unclaimed_tx {
            done_tx.send_replace(true);
        }
    }
}
enum ListRefreshClaim {
    Guard(ListRefreshGuard),
    None,
    AlreadyHandled,
}
enum BackgroundRefreshPlan {
    None,
    Existing(watch::Receiver<bool>),
    Spawn {
        reservation: ListRefreshReservation,
        done_rx: watch::Receiver<bool>,
    },
}
impl BackgroundRefreshPlan {
    fn receiver(&self) -> Option<watch::Receiver<bool>> {
        match self {
            Self::None => None,
            Self::Existing(rx) | Self::Spawn { done_rx: rx, .. } => Some(rx.clone()),
        }
    }
}
#[derive(Default)]
struct Cached {
    identity: (String, Option<String>, bool),
    context: Option<Context>,
    keys: Option<ClientKeys>,
    local: directory::LocalDirectory,
}
impl Cached {
    fn synchronize(&mut self, status: &RemoteStatus) -> bool {
        let identity = (
            status.origin.clone(),
            status.host_id.clone(),
            signed_in(status),
        );
        if self.identity == identity {
            return false;
        }
        self.identity = identity;
        self.context = None;
        self.keys = None;
        true
    }
}
struct PairState {
    close_handle: Option<WriterCloseHandle>,
    transport_closed: bool,
    sleep_requested: Option<(u64, tokio::time::Instant)>,
    close_outcome: Option<(u64, Option<liveness::CloseOutcome>)>,
    snapshotted_gen: Option<u64>,
}

struct PairEntry {
    state: StdMutex<PairState>,
    parked_tx: Arc<watch::Sender<u64>>,
    cancel: CancellationToken,
}

#[derive(Default)]
struct ActivePairs {
    entries: HashMap<u64, Arc<PairEntry>>,
    early_outcomes: Vec<(u64, liveness::CloseOutcome)>,
}

struct SnapshottedTarget {
    parked_rx: watch::Receiver<u64>,
    close_handle: Option<WriterCloseHandle>,
    route_handoff: Option<Arc<StdMutex<route::RouteHandoff>>>,
    pair_entry: Option<Arc<PairEntry>>,
}

pub(super) struct ClientSleepSnapshot {
    targets: Vec<SnapshottedTarget>,
    pre_recorded: Vec<liveness::CloseOutcome>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ClientSleepSummary {
    pub sent: usize,
    pub timed_out: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LoggedDirectFailure {
    endpoint: DirectEndpoint,
    kind: DirectProbeFailureKind,
}

#[derive(Default)]
struct DirectDiagnostics {
    active: HashMap<(String, RouteKind), DirectRouteDiagnostic>,
    last_logged_scheduled: HashMap<(String, RouteKind), LoggedDirectFailure>,
    last_logged_explicit: HashMap<(String, RouteKind), LoggedDirectFailure>,
}

struct ActiveEndpointTest {
    internal_id: u64,
    client_attempt_id: Option<u64>,
    cancel: CancellationToken,
}

#[derive(Default)]
struct EndpointTestRegistry {
    active: HashMap<(String, RouteKind), ActiveEndpointTest>,
    cancelled: std::collections::VecDeque<(String, RouteKind, u64)>,
}

impl EndpointTestRegistry {
    const MAX_CANCELLED_IDS: usize = 64;

    fn record_cancelled(&mut self, key: (String, RouteKind, u64)) {
        if self.cancelled.contains(&key) {
            return;
        }
        if self.cancelled.len() >= Self::MAX_CANCELLED_IDS {
            self.cancelled.pop_front();
        }
        self.cancelled.push_back(key);
    }

    fn take_cancelled(&mut self, fingerprint: &str, route: RouteKind, attempt_id: u64) -> bool {
        if let Some(pos) = self
            .cancelled
            .iter()
            .position(|(fp, r, id)| fp == fingerprint && *r == route && *id == attempt_id)
        {
            self.cancelled.remove(pos);
            true
        } else {
            false
        }
    }
}

const MAGICDNS_REVIEW_TTL: Duration = Duration::from_secs(300);
const MAGICDNS_MAX_HANDLES: usize = 16;
// Bounded strictly inside `runner_core::protocol::socket::REMOTE_REQUEST_TIMEOUT` (45 s) so
// callers never time out over IPC after proof transmission starts and always receive any
// `Interrupted { attempted_fingerprint }` response cleanly.
const MAGICDNS_PREVIEW_TOTAL_BUDGET: Duration = Duration::from_secs(35);
const MAGICDNS_CONFIRM_TOTAL_BUDGET: Duration = Duration::from_secs(38);
const MAGICDNS_CONFIRM_PRE_PROOF_BUDGET: Duration = Duration::from_secs(20);
const MAGICDNS_CONFIRM_PROOF_REPLY_MARGIN: Duration = Duration::from_secs(4);
const MAGICDNS_CONFIRM_WELCOME_MARGIN: Duration = Duration::from_secs(2);

fn canonical_ip(ip: std::net::IpAddr) -> std::net::IpAddr {
    match ip {
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => std::net::IpAddr::V4(v4),
            None => std::net::IpAddr::V6(v6),
        },
        std::net::IpAddr::V4(v4) => std::net::IpAddr::V4(v4),
    }
}

/// Runs `f` with a child cancellation token that cancels automatically if either `parent_cancel`
/// fires (`Err(true)`) or `deadline` elapses (`Err(false)`).
async fn run_bounded<T, F, Fut>(
    parent_cancel: &CancellationToken,
    deadline: Instant,
    f: F,
) -> std::result::Result<T, bool>
where
    F: FnOnce(CancellationToken) -> Fut,
    Fut: std::future::Future<Output = T>,
{
    if parent_cancel.is_cancelled() {
        return Err(true);
    }
    if Instant::now() >= deadline {
        return Err(false);
    }
    let step_cancel = parent_cancel.child_token();
    let fut = f(step_cancel.clone());
    tokio::select! {
        biased;
        _ = parent_cancel.cancelled() => {
            step_cancel.cancel();
            Err(true)
        }
        _ = tokio::time::sleep_until(deadline) => {
            step_cancel.cancel();
            Err(false)
        }
        res = fut => Ok(res),
    }
}

struct ActiveMagicDnsAttempt {
    attempt_id: u64,
    internal_id: u64,
    cancel: CancellationToken,
}

struct MagicDnsReviewEntry {
    caller_id: u64,
    attempt_id: u64,
    expires_at: Instant,
    canonical_fqdn: String,
    port: u16,
    host_name: String,
    host_platform: String,
    host_runner_version: String,
    host_public_key: [u8; 32],
    host_fingerprint: String,
    policy_revision: runner_core::companion::channel::TailscalePolicyRevision,
    local_scope: super::tailscale::TailscaleOwnerScope,
    peer_stable_node_id: String,
}

#[derive(Default)]
struct MagicDnsRegistry {
    active: HashMap<u64, ActiveMagicDnsAttempt>,
    cancelled: std::collections::VecDeque<(u64, u64)>,
    handles: HashMap<String, MagicDnsReviewEntry>,
}

impl MagicDnsRegistry {
    const MAX_CANCELLED_IDS: usize = 64;

    fn record_cancelled(&mut self, caller_id: u64, attempt_id: u64) {
        if attempt_id == 0 {
            return;
        }
        let key = (caller_id, attempt_id);
        if self.cancelled.contains(&key) {
            return;
        }
        if self.cancelled.len() >= Self::MAX_CANCELLED_IDS {
            self.cancelled.pop_front();
        }
        self.cancelled.push_back(key);
    }

    fn take_cancelled(&mut self, caller_id: u64, attempt_id: u64) -> bool {
        if attempt_id == 0 {
            return false;
        }
        if let Some(pos) = self
            .cancelled
            .iter()
            .position(|(c, a)| *c == caller_id && *a == attempt_id)
        {
            self.cancelled.remove(pos);
            true
        } else {
            false
        }
    }

    fn prune_expired(&mut self, now: Instant) {
        self.handles.retain(|_, entry| entry.expires_at > now);
    }

    fn cancel_caller(&mut self, caller_id: u64) -> Option<CancellationToken> {
        self.handles.retain(|_, entry| entry.caller_id != caller_id);
        self.cancelled.retain(|(c, _)| *c != caller_id);
        self.active.remove(&caller_id).map(|entry| entry.cancel)
    }

    fn cancel_all(&mut self) -> Vec<CancellationToken> {
        self.handles.clear();
        self.cancelled.clear();
        self.active.drain().map(|(_, entry)| entry.cancel).collect()
    }
}

#[cfg(test)]
pub(super) type DirectProbeLogObserver = Arc<dyn Fn(String) + Send + Sync>;

#[cfg(test)]
pub(super) type StreamPrioritySentTx = mpsc::UnboundedSender<(u64, Vec<String>, Vec<String>)>;

#[cfg(test)]
#[derive(Default)]
pub(super) struct ClientTestHooks {
    pub pair_before_install_gate: StdMutex<Option<Arc<TestGate>>>,
    pub update_key_gate: StdMutex<Option<Arc<TestGate>>>,
    pub defer_session_power_rx: std::sync::atomic::AtomicBool,
    pub route_before_power_gate: StdMutex<Option<Arc<TestGate>>>,
    pub before_list_gate: StdMutex<Option<Arc<TestGate>>>,
    pub before_pair_open_gate: StdMutex<Option<Arc<TestGate>>>,
    pub before_connect_open_gate: StdMutex<Option<Arc<TestGate>>>,
    pub wake_release_wait_entered: StdMutex<Option<Arc<tokio::sync::Notify>>>,
    pub after_route_spawn_gate: StdMutex<Option<Arc<TestGate>>>,
    pub before_route_run_gate: StdMutex<Option<Arc<TestGate>>>,
    pub pair_before_raw_close_gate: StdMutex<Option<Arc<TestGate>>>,
    pub wait_parked_after_wait_for_gate: StdMutex<Option<Arc<TestGate>>>,
    pub fail_directory_save: std::sync::atomic::AtomicBool,
    pub probe_recheck_gate: StdMutex<Option<Arc<TestGate>>>,
    pub probe_recheck_rejected: StdMutex<Option<Arc<tokio::sync::Notify>>>,
    pub probe_after_429_gate: StdMutex<Option<Arc<TestGate>>>,
    pub tailscale_connected_notify: StdMutex<Option<Arc<tokio::sync::Notify>>>,
    pub direct_probe_log_observer: StdMutex<Option<DirectProbeLogObserver>>,
    pub test_endpoint_before_open_gate: StdMutex<Option<Arc<TestGate>>>,
    pub test_endpoint_before_save_gate: StdMutex<Option<Arc<TestGate>>>,
    pub route_after_local_resolve_gate: StdMutex<Option<Arc<TestGate>>>,
    pub shared_overview_joined: StdMutex<Option<Arc<tokio::sync::Notify>>>,
    pub explicit_overview_sent: StdMutex<Option<Arc<tokio::sync::Notify>>>,
    pub request_sent: StdMutex<Option<Arc<tokio::sync::Notify>>>,
    pub upload_after_start_gate: StdMutex<Option<Arc<TestGate>>>,
    pub upload_between_chunks_gate: StdMutex<Option<Arc<TestGate>>>,
    pub upload_before_commit_gate: StdMutex<Option<Arc<TestGate>>>,
    pub save_before_commit_gate: StdMutex<Option<Arc<TestGate>>>,
    pub remote_input_gate: StdMutex<Option<Arc<TestGate>>>,
    pub route_before_commit_drain_gate: StdMutex<Option<Arc<TestGate>>>,
    pub upload_batch_timeout_override: StdMutex<Option<Duration>>,
    pub upload_request_timeout_override: StdMutex<Option<Duration>>,
    pub hold_commit_dispatch: Arc<AtomicBool>,
    pub stream_priority_sent: StdMutex<Option<StreamPrioritySentTx>>,
    pub installation_proof_sent: StdMutex<Option<mpsc::UnboundedSender<u64>>>,
    pub installation_proof_decision: StdMutex<Option<mpsc::UnboundedSender<bool>>>,
    pub installation_proof_finished:
        StdMutex<Option<mpsc::UnboundedSender<std::result::Result<(), String>>>>,
    pub installation_proof_identity_timeout_override: StdMutex<Option<Duration>>,
    pub magicdns_after_msg3_drop: AtomicBool,
    pub magicdns_before_proof_flush_gate: StdMutex<Option<Arc<TestGate>>>,
    pub magicdns_after_proof_sent_gate: StdMutex<Option<Arc<TestGate>>>,
    pub magicdns_before_welcome_gate: StdMutex<Option<Arc<TestGate>>>,
    pub magicdns_drop_after_proof_sent: AtomicBool,
    pub magicdns_expire_pre_proof_deadline: AtomicBool,
    pub magicdns_post_proof_deadline_notify: StdMutex<Option<Arc<tokio::sync::Notify>>>,
}

fn reconcile_routes_after_account_change(
    routes: &mut HashMap<String, route::Handle>,
    local: &directory::LocalDirectory,
) {
    let to_cancel: Vec<String> = routes
        .keys()
        .filter(|fp| {
            local
                .get(fp)
                .is_none_or(|l| l.lan.is_none() && l.tailscale.is_none())
        })
        .cloned()
        .collect();
    for fp in to_cancel {
        if let Some(route) = routes.remove(&fp) {
            route.cancel.cancel();
        }
    }
    for route in routes.values_mut() {
        route.relay_host_id = None;
        route.relay_host_aliases.clear();
        route.relay_origin = None;
        route.notify_policy_changed();
    }
}

pub(super) async fn wait_for_power_change(power_rx: &mut watch::Receiver<liveness::PowerSnapshot>) {
    if power_rx.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

pub(super) async fn wait_for_u64_change(rx: &mut watch::Receiver<u64>) {
    if rx.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

pub(super) fn advance_parked(tx: &watch::Sender<u64>, generation: u64) {
    tx.send_if_modified(|parked| {
        if generation > *parked {
            *parked = generation;
            true
        } else {
            false
        }
    });
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct MergedStreamPriority {
    pub focused: Vec<String>,
    pub visible: Vec<String>,
}

impl MergedStreamPriority {
    pub(super) fn is_empty(&self) -> bool {
        self.focused.is_empty() && self.visible.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WindowVisibilityEntry {
    computer: String,
    focused: Option<String>,
    visible: BTreeSet<String>,
}

#[derive(Default)]
struct WindowVisibilityState {
    by_window: HashMap<String, WindowVisibilityEntry>,
}

struct Inner {
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    reset_gate: Arc<super::ResetGate>,
    identity_requester: Option<super::ClientIdentityRequester>,
    match_revision: Arc<AtomicU64>,
    writes: Arc<std::sync::Mutex<()>>,
    status: watch::Receiver<RemoteStatus>,
    trust: watch::Receiver<RemoteTrust>,
    route_priority: watch::Receiver<Vec<RouteKind>>,
    network_signal: watch::Receiver<u64>,
    route_usage_recorder: Arc<std::sync::OnceLock<super::channels::RouteUsageRecorder>>,
    has_paired: AtomicBool,
    http: transport::HttpClient,
    power_rx: watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: watch::Receiver<u64>,
    clock: Clock,
    service: tokio::sync::OnceCell<Arc<dyn Service>>,
    directory: Mutex<Option<Directory>>,
    list_refresh: StdMutex<Option<InFlightListRefresh>>,
    next_list_refresh_id: AtomicU64,
    account_epoch: AtomicU64,
    cached: Mutex<Cached>,
    routes: StdMutex<HashMap<String, route::Handle>>,
    window_visibility: StdMutex<WindowVisibilityState>,
    diagnostics: StdMutex<DirectDiagnostics>,
    active_endpoint_tests: StdMutex<EndpointTestRegistry>,
    next_endpoint_test_id: AtomicU64,
    tailscale_provider: StdMutex<Arc<dyn super::tailscale::TailscaleProvider>>,
    magicdns: StdMutex<MagicDnsRegistry>,
    next_magicdns_internal_id: AtomicU64,
    active_pairs: StdMutex<ActivePairs>,
    next_pair_id: AtomicU64,
    pairing: Arc<Mutex<()>>,
    attachment_cache: Arc<attachments::AttachmentCache>,
    in_flight_attachments: Arc<attachments::InFlightRegistry>,
    active_mission_posts: StdMutex<HashMap<String, CancellationToken>>,
    active_attachment_ops: StdMutex<HashMap<String, Arc<attachments::AttachmentOp>>>,
    thumbnail_semaphores: StdMutex<HashMap<String, Arc<tokio::sync::Semaphore>>>,
    events: crate::events::EventChannel,
    cancel: CancellationToken,
    #[cfg(test)]
    hooks: ClientTestHooks,
}
pub(super) struct ResetAttemptGuard {
    reset_gate: Arc<super::ResetGate>,
    _pairing: tokio::sync::OwnedMutexGuard<()>,
    finished: bool,
}

impl ResetAttemptGuard {
    pub(super) fn rollback(mut self) {
        self.reset_gate.set_blocked(false);
        self.finished = true;
    }

    pub(super) fn commit(mut self) {
        self.reset_gate.set_blocked(false);
        self.reset_gate.mark_startup_verified();
        self.finished = true;
    }

    pub(super) fn leave_pending(mut self) {
        self.reset_gate.set_blocked(true);
        self.reset_gate.mark_startup_verified();
        self.finished = true;
    }
}

impl Drop for ResetAttemptGuard {
    fn drop(&mut self) {
        // Default safety on unexpected cancellation/drop while blocked: keep blocked
        // only if leave_pending was explicitly called or startup isn't clean; on panic/cancel
        // during an active reset attempt, leave blocked so startup/retry recovers safely.
        if !self.finished {
            self.reset_gate.set_blocked(true);
        }
    }
}

#[derive(Clone)]
pub(super) struct Client(Arc<Inner>);
impl Client {
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        root: PathBuf,
        store: Arc<dyn SecretStore>,
        status: watch::Receiver<RemoteStatus>,
        events: crate::events::EventChannel,
        cancel: CancellationToken,
        http: transport::HttpClient,
        power_rx: watch::Receiver<liveness::PowerSnapshot>,
        wake_released_rx: watch::Receiver<u64>,
        clock: Clock,
    ) -> Self {
        let (_, trust) = watch::channel(RemoteTrust::default());
        let (_, route_priority) = watch::channel(RouteKind::default_priority());
        let (_, network_signal) = watch::channel(0u64);
        Self::new_with_routes(
            root,
            store,
            status,
            trust,
            route_priority,
            network_signal,
            Arc::new(std::sync::OnceLock::new()),
            events,
            cancel,
            http,
            power_rx,
            wake_released_rx,
            clock,
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_routes(
        root: PathBuf,
        store: Arc<dyn SecretStore>,
        status: watch::Receiver<RemoteStatus>,
        trust: watch::Receiver<RemoteTrust>,
        route_priority: watch::Receiver<Vec<RouteKind>>,
        network_signal: watch::Receiver<u64>,
        route_usage_recorder: Arc<std::sync::OnceLock<super::channels::RouteUsageRecorder>>,
        events: crate::events::EventChannel,
        cancel: CancellationToken,
        http: transport::HttpClient,
        power_rx: watch::Receiver<liveness::PowerSnapshot>,
        wake_released_rx: watch::Receiver<u64>,
        clock: Clock,
    ) -> Self {
        Self::new_with_routes_and_reset_gate(
            root,
            store,
            super::ResetGate::new(),
            None,
            Arc::new(AtomicU64::new(0)),
            status,
            trust,
            route_priority,
            network_signal,
            route_usage_recorder,
            events,
            cancel,
            http,
            power_rx,
            wake_released_rx,
            clock,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_routes_and_reset_gate(
        root: PathBuf,
        store: Arc<dyn SecretStore>,
        reset_gate: Arc<super::ResetGate>,
        identity_requester: Option<super::ClientIdentityRequester>,
        match_revision: Arc<AtomicU64>,
        status: watch::Receiver<RemoteStatus>,
        trust: watch::Receiver<RemoteTrust>,
        route_priority: watch::Receiver<Vec<RouteKind>>,
        network_signal: watch::Receiver<u64>,
        route_usage_recorder: Arc<std::sync::OnceLock<super::channels::RouteUsageRecorder>>,
        events: crate::events::EventChannel,
        cancel: CancellationToken,
        http: transport::HttpClient,
        power_rx: watch::Receiver<liveness::PowerSnapshot>,
        wake_released_rx: watch::Receiver<u64>,
        clock: Clock,
    ) -> Self {
        let initial_local = directory::LocalDirectory::load(&root).unwrap_or_default();
        let initial_has_paired = !initial_local.is_empty();
        let attachment_cache = Arc::new(attachments::AttachmentCache::new(&root));
        let client = Self(Arc::new(Inner {
            root,
            store,
            reset_gate,
            identity_requester,
            match_revision,
            status,
            trust,
            route_priority,
            network_signal,
            route_usage_recorder,
            has_paired: AtomicBool::new(initial_has_paired),
            http,
            power_rx,
            wake_released_rx,
            clock,
            attachment_cache,
            in_flight_attachments: Arc::new(attachments::InFlightRegistry::default()),
            active_mission_posts: StdMutex::new(HashMap::new()),
            active_attachment_ops: StdMutex::new(HashMap::new()),
            thumbnail_semaphores: StdMutex::new(HashMap::new()),
            events,
            cancel,
            writes: Default::default(),
            service: Default::default(),
            directory: Mutex::new(None),
            list_refresh: StdMutex::new(None),
            next_list_refresh_id: AtomicU64::new(1),
            account_epoch: AtomicU64::new(0),
            cached: Mutex::new(Cached {
                local: initial_local,
                ..Default::default()
            }),
            routes: StdMutex::new(HashMap::new()),
            window_visibility: StdMutex::new(WindowVisibilityState::default()),
            diagnostics: StdMutex::new(DirectDiagnostics::default()),
            active_endpoint_tests: StdMutex::new(EndpointTestRegistry::default()),
            next_endpoint_test_id: AtomicU64::new(1),
            tailscale_provider: StdMutex::new(super::tailscale::system_tailscale_provider()),
            magicdns: StdMutex::new(MagicDnsRegistry::default()),
            next_magicdns_internal_id: AtomicU64::new(1),
            active_pairs: StdMutex::new(ActivePairs::default()),
            next_pair_id: AtomicU64::new(0),
            pairing: Arc::new(Mutex::new(())),
            #[cfg(test)]
            hooks: ClientTestHooks::default(),
        }));
        let weak = Arc::downgrade(&client.0);
        let mut status = client.0.status.clone();
        let cancel = client.0.cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    changed = status.changed() => if changed.is_err() { break; },
                }
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let current = status.borrow_and_update().clone();
                let mut cached = inner.cached.lock().await;
                let changed = cached.synchronize(&current);
                if changed {
                    inner.account_epoch.fetch_add(1, Ordering::AcqRel);
                    {
                        let mut routes = inner.routes.lock().unwrap_or_else(|e| e.into_inner());
                        reconcile_routes_after_account_change(&mut routes, &cached.local);
                    }
                    drop(cached);
                    *inner.directory.lock().await = None;
                }
            }
        });
        client
    }

    pub fn has_paired_computers(&self) -> bool {
        !self.0.reset_gate.is_blocked() && self.0.has_paired.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn set_fail_directory_save(&self, fail: bool) {
        self.0
            .hooks
            .fail_directory_save
            .store(fail, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn hooks_for_test(&self) -> &ClientTestHooks {
        &self.0.hooks
    }

    #[cfg(test)]
    pub(super) fn inject_service_for_test(&self, service: Arc<dyn Service>) {
        let _ = self.0.service.set(service);
    }

    pub(super) fn has_identity_requester(&self) -> bool {
        self.0.identity_requester.is_some()
    }

    pub(super) fn set_tailscale_provider(
        &self,
        provider: Arc<dyn super::tailscale::TailscaleProvider>,
    ) {
        *self
            .0
            .tailscale_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = provider;
    }

    fn tailscale_provider(&self) -> Arc<dyn super::tailscale::TailscaleProvider> {
        self.0
            .tailscale_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) async fn local_paired_outgoing_keys(&self) -> Result<Vec<(String, Vec<u8>)>> {
        self.ensure_not_reset_pending().await?;
        let mut cached = self.cached().await;
        let keys = self.load_keys(&mut cached).await?;
        Ok(keys
            .0
            .iter()
            .filter(|(computer_id, key)| {
                key.public.len() == 32 && remote::fingerprint(&key.public) == **computer_id
            })
            .map(|(computer_id, key)| (computer_id.clone(), key.public.clone()))
            .collect())
    }

    pub(super) fn identity_requester(&self) -> Option<super::ClientIdentityRequester> {
        self.0.identity_requester.clone()
    }

    pub(super) fn is_installation_identity_current(&self, identity_generation: u64) -> bool {
        self.0
            .identity_requester
            .as_ref()
            .is_some_and(|requester| requester.is_generation_current(identity_generation))
    }

    pub(super) async fn request_installation_identity(
        &self,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Option<(remote::HostKey, u64)> {
        let requester = self.0.identity_requester.as_ref()?;
        #[cfg(test)]
        let timeout = self
            .0
            .hooks
            .installation_proof_identity_timeout_override
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or(timeout);
        requester.request(timeout, cancel).await
    }

    #[cfg(test)]
    pub(super) fn notify_installation_proof_sent(&self, id: u64) {
        if let Some(tx) = self
            .0
            .hooks
            .installation_proof_sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(id);
        }
    }

    #[cfg(test)]
    pub(super) fn notify_installation_proof_decision(&self, scheduled: bool) {
        if let Some(tx) = self
            .0
            .hooks
            .installation_proof_decision
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(scheduled);
        }
    }

    #[cfg(test)]
    pub(super) fn notify_installation_proof_finished(&self, res: std::result::Result<(), String>) {
        if let Some(tx) = self
            .0
            .hooks
            .installation_proof_finished
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(res);
        }
    }

    #[cfg(test)]
    pub(super) fn is_pairing_locked_for_test(&self) -> bool {
        self.0.pairing.try_lock().is_err()
    }

    async fn ensure_not_reset_pending(&self) -> Result<()> {
        if self.0.reset_gate.is_blocked() {
            return Err(
                "Remote access reset did not finish; retry reset to clear old credentials.".into(),
            );
        }
        if !self.0.reset_gate.is_startup_verified() {
            let root = self.0.root.clone();
            let marker =
                tokio::task::spawn_blocking(move || super::store::check_reset_pending_file(&root))
                    .await
                    .map_err(|_| "Remote identity check failed".to_owned())?;
            match marker {
                super::store::ResetCleanupMarker::Clear => {
                    self.0.reset_gate.mark_startup_verified();
                    if self.0.reset_gate.is_blocked() {
                        return Err(
                            "Remote access reset did not finish; retry reset to clear old credentials."
                                .into(),
                        );
                    }
                }
                super::store::ResetCleanupMarker::Pending => {
                    return Err("Remote access reset is still completing; try again.".into());
                }
                super::store::ResetCleanupMarker::Inconclusive(err) => {
                    return Err(format!(
                        "Could not verify whether a remote access reset is pending ({err}); try again."
                    ));
                }
            }
        }
        Ok(())
    }

    fn resolve_visibility_computer(&self, id: &str) -> String {
        self.active_route(id)
            .map_or_else(|| id.to_owned(), |route| route.fingerprint)
    }

    fn notify_priority_route(&self, computer: &str) {
        if let Some(route) = self.active_route(computer) {
            route.priority_ready.notify_one();
        }
    }

    pub fn report_window_visibility(
        &self,
        label: String,
        computer: Option<String>,
        focused: Option<String>,
        visible: Vec<String>,
    ) {
        let next_entry = computer.filter(|c| !c.is_empty()).map(|raw| {
            let computer = self.resolve_visibility_computer(&raw);
            let focused = focused.filter(|id| !id.is_empty());
            let mut visible_set: BTreeSet<String> =
                visible.into_iter().filter(|id| !id.is_empty()).collect();
            if let Some(ref id) = focused {
                visible_set.insert(id.clone());
            }
            WindowVisibilityEntry {
                computer,
                focused,
                visible: visible_set,
            }
        });
        let (old_computer, new_computer) = {
            let mut state = self
                .0
                .window_visibility
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if state.by_window.get(&label) == next_entry.as_ref() {
                return;
            }
            let old_computer = state.by_window.remove(&label).map(|entry| entry.computer);
            let new_computer = next_entry.as_ref().map(|entry| entry.computer.clone());
            if let Some(entry) = next_entry {
                state.by_window.insert(label, entry);
            }
            (old_computer, new_computer)
        };
        if let Some(old) = old_computer.as_deref() {
            self.notify_priority_route(old);
        }
        if let Some(new) = new_computer.as_deref() {
            if old_computer.as_deref() != Some(new) {
                self.notify_priority_route(new);
            }
        }
    }

    pub fn clear_window_visibility(&self, label: &str) {
        let old_computer = {
            let mut state = self
                .0
                .window_visibility
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.by_window.remove(label).map(|entry| entry.computer)
        };
        if let Some(old) = old_computer {
            self.notify_priority_route(&old);
        }
    }

    pub(super) fn desired_stream_priority(
        &self,
        fingerprint: &str,
        relay_host_id: Option<&str>,
        relay_host_aliases: &[String],
    ) -> Option<MergedStreamPriority> {
        let state = self
            .0
            .window_visibility
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut matched = false;
        let mut focused = BTreeSet::new();
        let mut visible = BTreeSet::new();
        for entry in state.by_window.values() {
            let matches_host = entry.computer == fingerprint
                || relay_host_id == Some(entry.computer.as_str())
                || relay_host_aliases
                    .iter()
                    .any(|alias| alias == &entry.computer);
            if !matches_host {
                continue;
            }
            matched = true;
            if let Some(ref id) = entry.focused {
                focused.insert(id.clone());
            }
            visible.extend(entry.visible.iter().cloned());
        }
        if !matched {
            return None;
        }
        let focused_vec: Vec<String> = focused
            .into_iter()
            .take(c::STREAM_PRIORITY_MAX_SESSIONS)
            .collect();
        let mut visible_capped: BTreeSet<String> = focused_vec.iter().cloned().collect();
        for id in visible {
            if visible_capped.len() >= c::STREAM_PRIORITY_MAX_SESSIONS {
                break;
            }
            visible_capped.insert(id);
        }
        Some(MergedStreamPriority {
            focused: focused_vec,
            visible: visible_capped.into_iter().collect(),
        })
    }

    pub(super) fn record_route_usage(&self, route: RouteKind) {
        if let Some(recorder) = self.0.route_usage_recorder.get() {
            (recorder)(route);
        }
    }

    pub(super) fn subscribe_route_priority(&self) -> watch::Receiver<Vec<RouteKind>> {
        self.0.route_priority.clone()
    }

    pub(super) fn subscribe_network_signal(&self) -> watch::Receiver<u64> {
        self.0.network_signal.clone()
    }

    fn notify_policy_changed(&self, fingerprint: &str) {
        let routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(route) = routes.get(fingerprint) {
            route.notify_policy_changed();
        }
    }

    pub(super) async fn record_welcome_metadata(&self, fingerprint: &str, welcome: &c::Welcome) {
        let mut cached = self.cached().await;
        if cached.keys.is_none() && self.load_keys(&mut cached).await.is_err() {
            return;
        }
        let now = Some(self.0.clock.now().to_rfc3339());
        if cached.local.record_welcome_metadata(
            fingerprint,
            &welcome.name,
            &welcome.platform,
            &welcome.runner_version,
            now,
        ) {
            let _ = self.save_directory(&mut cached).await;
        }
    }

    pub(super) async fn effective_dial_plan(
        &self,
        fingerprint: &str,
        fallback_relay: Option<(&str, &str)>,
    ) -> Vec<DialTarget> {
        let context = if signed_in(&self.0.status.borrow()) {
            self.context_opt().await.ok().flatten()
        } else {
            None
        };
        let cached = self.cached().await;
        let status = self.0.status.borrow().clone();
        let context = if signed_in(&status) { context } else { None };
        let global_priority = self.0.route_priority.borrow().clone();
        let local = cached.local.get(fingerprint).cloned();
        drop(cached);
        let relay_host_id = if let Some(ctx) = &context {
            local
                .as_ref()
                .and_then(|l| l.relay.as_ref())
                .filter(|r| r.origin == ctx.origin)
                .map(|r| r.host_id.clone())
                .or_else(|| {
                    fallback_relay
                        .filter(|(origin, _)| *origin == ctx.origin)
                        .map(|(_, host_id)| host_id.to_owned())
                })
        } else {
            None
        };
        let order = directory::effective_routes(
            local.as_ref(),
            relay_host_id.as_deref(),
            &global_priority,
            context.is_some(),
        );
        let mut plan = Vec::with_capacity(order.len());
        for kind in order {
            match kind {
                RouteKind::Lan => {
                    if let Some(ep) = local.as_ref().and_then(|l| l.lan.as_ref()) {
                        plan.push(DialTarget::Lan(ep.endpoint.clone()));
                    }
                }
                RouteKind::Tailscale => {
                    if let Some(ep) = local.as_ref().and_then(|l| l.tailscale.as_ref()) {
                        plan.push(DialTarget::Tailscale(ep.endpoint.clone()));
                    }
                }
                RouteKind::Relay => {
                    if let (Some(ctx), Some(host_id)) = (&context, &relay_host_id) {
                        plan.push(DialTarget::Relay {
                            context: ctx.clone(),
                            host_id: host_id.clone(),
                        });
                    }
                }
            }
        }
        plan
    }

    pub(super) async fn higher_route_targets(
        &self,
        fingerprint: &str,
        fallback_relay: Option<(&str, &str)>,
        active: &DialTarget,
    ) -> (bool, Vec<DialTarget>) {
        let plan = self.effective_dial_plan(fingerprint, fallback_relay).await;
        let active_allowed = plan.iter().any(|target| target.same_target(active));
        let higher = plan
            .into_iter()
            .take_while(|t| !t.same_target(active))
            .collect();
        (active_allowed, higher)
    }

    fn emit_route_diagnostic(
        &self,
        fingerprint: &str,
        route: RouteKind,
        diagnostic: Option<&DirectRouteDiagnostic>,
    ) {
        self.0.events.emit(
            "remote/route-diagnostic",
            &serde_json::json!({
                "computer": fingerprint,
                "route": route.as_str(),
                "diagnostic": diagnostic,
            }),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn log_direct_probe_failure(
        &self,
        fingerprint: &str,
        host_name: &str,
        route: RouteKind,
        endpoint: &DirectEndpoint,
        kind: DirectProbeFailureKind,
        next_retry_s: Option<u64>,
        explicit_test: bool,
    ) {
        let should_log = {
            let mut state = self.0.diagnostics.lock().unwrap_or_else(|e| e.into_inner());
            let key = (fingerprint.to_owned(), route);
            let next = LoggedDirectFailure {
                endpoint: endpoint.clone(),
                kind,
            };
            let bucket = if explicit_test {
                &mut state.last_logged_explicit
            } else {
                &mut state.last_logged_scheduled
            };
            if bucket.get(&key) == Some(&next) {
                false
            } else {
                bucket.insert(key, next);
                true
            }
        };
        if !should_log {
            return;
        }
        let host = sanitize_log_host(host_name);
        let endpoint_str = endpoint.format_host_port();
        let line = match next_retry_s {
            Some(retry_s) => format!(
                "direct probe failed host={host} route={} endpoint={endpoint_str} reason={} next_retry_s={retry_s}",
                route.as_str(),
                kind.as_str(),
            ),
            None => format!(
                "direct probe failed host={host} route={} endpoint={endpoint_str} reason={}",
                route.as_str(),
                kind.as_str(),
            ),
        };
        log::warn!(target: "runner_daemon::remote::client::route", "{line}");
        #[cfg(test)]
        if let Some(observer) = self
            .0
            .hooks
            .direct_probe_log_observer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            observer(line);
        }
    }

    async fn direct_route_matches_current(
        &self,
        fingerprint: &str,
        route: RouteKind,
        endpoint: &DirectEndpoint,
    ) -> bool {
        if route == RouteKind::Relay {
            return false;
        }
        let mut cached = self.cached().await;
        let Ok(keys) = self.load_keys(&mut cached).await else {
            return false;
        };
        if !keys.0.contains_key(fingerprint) {
            return false;
        }
        let Some(local) = cached.local.get(fingerprint) else {
            return false;
        };
        if local
            .route_override
            .as_ref()
            .is_some_and(|p| p.disabled.contains(&route))
        {
            return false;
        }
        let current = match route {
            RouteKind::Lan => local.lan.as_ref().map(|e| &e.endpoint),
            RouteKind::Tailscale => local.tailscale.as_ref().map(|e| &e.endpoint),
            RouteKind::Relay => None,
        };
        current == Some(endpoint)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn record_direct_failure(
        &self,
        fingerprint: &str,
        host_name: &str,
        route: RouteKind,
        endpoint: DirectEndpoint,
        kind: DirectProbeFailureKind,
        explicit_or_manual: bool,
        next_retry_s: Option<u64>,
    ) {
        if route == RouteKind::Relay {
            return;
        }
        if !self
            .direct_route_matches_current(fingerprint, route, &endpoint)
            .await
        {
            return;
        }
        let now = self.0.clock.now().to_rfc3339();
        let emitted = {
            let mut state = self.0.diagnostics.lock().unwrap_or_else(|e| e.into_inner());
            let key = (fingerprint.to_owned(), route);
            let prev = state.active.get(&key);
            let manual_or_explicit = explicit_or_manual
                || prev.is_some_and(|p| p.endpoint == endpoint && p.manual_or_explicit);
            let next = DirectRouteDiagnostic {
                kind,
                endpoint: endpoint.clone(),
                failed_at: now,
                manual_or_explicit,
            };
            let changed = prev.is_none_or(|p| {
                p.kind != next.kind
                    || p.endpoint != next.endpoint
                    || p.manual_or_explicit != next.manual_or_explicit
            }) || explicit_or_manual;
            state.active.insert(key, next.clone());
            changed.then_some(next)
        };
        self.log_direct_probe_failure(
            fingerprint,
            host_name,
            route,
            &endpoint,
            kind,
            next_retry_s,
            false,
        );
        if let Some(diag) = emitted {
            self.emit_route_diagnostic(fingerprint, route, Some(&diag));
        }
    }

    pub(super) fn clear_direct_diagnostic(&self, fingerprint: &str, route: RouteKind) {
        if route == RouteKind::Relay {
            return;
        }
        let removed = {
            let mut state = self.0.diagnostics.lock().unwrap_or_else(|e| e.into_inner());
            let key = (fingerprint.to_owned(), route);
            state.last_logged_scheduled.remove(&key);
            state.last_logged_explicit.remove(&key);
            state.active.remove(&key).is_some()
        };
        if removed {
            self.emit_route_diagnostic(fingerprint, route, None);
        }
    }

    pub(super) fn clear_direct_diagnostic_for_endpoint(
        &self,
        fingerprint: &str,
        route: RouteKind,
        endpoint: &DirectEndpoint,
    ) {
        if route == RouteKind::Relay {
            return;
        }
        let removed = {
            let mut state = self.0.diagnostics.lock().unwrap_or_else(|e| e.into_inner());
            let key = (fingerprint.to_owned(), route);
            if state
                .last_logged_scheduled
                .get(&key)
                .is_some_and(|logged| &logged.endpoint == endpoint)
            {
                state.last_logged_scheduled.remove(&key);
            }
            if state
                .last_logged_explicit
                .get(&key)
                .is_some_and(|logged| &logged.endpoint == endpoint)
            {
                state.last_logged_explicit.remove(&key);
            }
            if state
                .active
                .get(&key)
                .is_some_and(|diag| &diag.endpoint == endpoint)
            {
                state.active.remove(&key);
                true
            } else {
                false
            }
        };
        if removed {
            self.emit_route_diagnostic(fingerprint, route, None);
        }
    }

    fn clear_computer_diagnostics(&self, fingerprint: &str) {
        for route in RouteKind::ALL {
            self.cancel_endpoint_test(fingerprint, route);
            self.clear_direct_diagnostic(fingerprint, route);
        }
    }

    fn clear_all_diagnostics(&self) {
        let active_tests: Vec<CancellationToken> = {
            let mut reg = self
                .0
                .active_endpoint_tests
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            reg.cancelled.clear();
            reg.active.drain().map(|(_, entry)| entry.cancel).collect()
        };
        for tok in active_tests {
            tok.cancel();
        }
        let cleared: Vec<(String, RouteKind)> = {
            let mut state = self.0.diagnostics.lock().unwrap_or_else(|e| e.into_inner());
            state.last_logged_scheduled.clear();
            state.last_logged_explicit.clear();
            state.active.drain().map(|(k, _)| k).collect()
        };
        for (fingerprint, route) in cleared {
            self.emit_route_diagnostic(&fingerprint, route, None);
        }
    }

    fn cancel_endpoint_test(&self, fingerprint: &str, route: RouteKind) {
        if let Some(entry) = self
            .0
            .active_endpoint_tests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .remove(&(fingerprint.to_owned(), route))
        {
            entry.cancel.cancel();
        }
    }

    fn attach_diagnostics(
        &self,
        computers: &mut [Computer],
        active_endpoints: &HashMap<String, DirectEndpoint>,
    ) {
        let state = self.0.diagnostics.lock().unwrap_or_else(|e| e.into_inner());
        for computer in computers {
            let disabled = computer
                .route_override
                .as_ref()
                .map(|p| p.disabled.as_slice())
                .unwrap_or(&[]);
            let active_ep = active_endpoints.get(&computer.fingerprint);
            computer.lan_diagnostic = if let Some(lan_ep) = computer.lan_endpoint.as_ref() {
                let lan_active_same_ep = computer.active_route == Some(RouteKind::Lan)
                    && active_ep.is_none_or(|ep| ep == lan_ep);
                if !disabled.contains(&RouteKind::Lan) && !lan_active_same_ep {
                    state
                        .active
                        .get(&(computer.fingerprint.clone(), RouteKind::Lan))
                        .filter(|diag| &diag.endpoint == lan_ep)
                        .cloned()
                } else {
                    None
                }
            } else {
                None
            };
            computer.tailscale_diagnostic =
                if let Some(ts_ep) = computer.tailscale_endpoint.as_ref() {
                    let ts_active_same_ep = computer.active_route == Some(RouteKind::Tailscale)
                        && active_ep.is_none_or(|ep| ep == ts_ep);
                    if !disabled.contains(&RouteKind::Tailscale) && !ts_active_same_ep {
                        state
                            .active
                            .get(&(computer.fingerprint.clone(), RouteKind::Tailscale))
                            .filter(|diag| &diag.endpoint == ts_ep)
                            .cloned()
                    } else {
                        None
                    }
                } else {
                    None
                };
        }
    }

    pub(super) fn is_sleeping(&self) -> bool {
        self.0.power_rx.borrow().sleeping
    }

    pub(super) fn is_fenced(&self) -> bool {
        let snap = *self.0.power_rx.borrow();
        snap.sleeping || *self.0.wake_released_rx.borrow() < snap.generation
    }

    pub(super) fn subscribe_power(&self) -> watch::Receiver<liveness::PowerSnapshot> {
        self.0.power_rx.clone()
    }

    pub(super) fn subscribe_wake_released(&self) -> watch::Receiver<u64> {
        self.0.wake_released_rx.clone()
    }

    async fn wait_for_wake_release(&self) -> Result<()> {
        let mut power_rx = self.subscribe_power();
        let mut wake_released_rx = self.subscribe_wake_released();
        loop {
            let snap = *power_rx.borrow_and_update();
            if snap.sleeping {
                return Err(SLEEPING_ERROR.into());
            }
            if *wake_released_rx.borrow_and_update() >= snap.generation {
                return Ok(());
            }
            #[cfg(test)]
            if let Some(notify) = self
                .0
                .hooks
                .wake_release_wait_entered
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                notify.notify_one();
            }
            tokio::select! {
                biased;
                _ = self.0.cancel.cancelled() => return Err("Remote channel closed".into()),
                _ = wait_for_power_change(&mut power_rx) => {}
                _ = wait_for_u64_change(&mut wake_released_rx) => {}
            }
        }
    }

    pub(super) fn snapshot_shutdown_routes(
        &self,
    ) -> Vec<(Option<super::WriterCloseHandle>, watch::Receiver<bool>)> {
        let routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
        routes
            .values()
            .map(|route| {
                let close_handle = route
                    .handoff
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .close_handle
                    .clone();
                (close_handle, route.subscribe_exited())
            })
            .collect()
    }

    pub(super) async fn finish_shutdown_routes(
        routes: Vec<(Option<super::WriterCloseHandle>, watch::Receiver<bool>)>,
    ) {
        if routes.is_empty() {
            return;
        }
        let close_deadline = tokio::time::Instant::now() + Duration::from_millis(800);
        for (close_handle, _) in &routes {
            if let Some(handle) = close_handle {
                handle.trigger_close(None, CloseCode::Normal, close_deadline, None);
            }
        }
        for (_, mut exited) in routes {
            let _ = tokio::time::timeout_at(close_deadline, exited.wait_for(|done| *done)).await;
        }
    }

    pub(super) fn begin_sleep(
        &self,
        generation: u64,
        deadline: tokio::time::Instant,
    ) -> ClientSleepSnapshot {
        let magicdns_cancels = self
            .0
            .magicdns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel_all();
        for tok in magicdns_cancels {
            tok.cancel();
        }
        let mut targets = Vec::new();
        let mut pre_recorded = Vec::new();
        {
            let routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
            for route in routes.values() {
                if route.cancel.is_cancelled() {
                    let mut handoff = route.handoff.lock().unwrap_or_else(|e| e.into_inner());
                    if handoff.snapshotted_gen.is_none_or(|sg| sg < generation) {
                        if let Some((g, Some(outcome))) = handoff.close_outcome {
                            if g >= generation {
                                handoff.snapshotted_gen = Some(generation);
                                pre_recorded.push(outcome);
                            }
                        }
                    }
                    continue;
                }
                let close_handle = {
                    let mut handoff = route.handoff.lock().unwrap_or_else(|e| e.into_inner());
                    handoff.sleep_requested = Some((generation, deadline));
                    handoff.snapshotted_gen = Some(generation);
                    handoff.close_handle.clone()
                };
                let parked_rx = route.parked_rx();
                let parked_tx = route.parked_tx();
                let handoff_ref = route.handoff.clone();
                if let Some(handle) = &close_handle {
                    let handoff_for_done = handoff_ref.clone();
                    handle.trigger_close(
                        Some(generation),
                        CloseCode::Away,
                        deadline,
                        Some(Box::new(move |outcome| {
                            let latest = {
                                let mut handoff =
                                    handoff_for_done.lock().unwrap_or_else(|e| e.into_inner());
                                let latest = handoff
                                    .sleep_requested
                                    .map_or(generation, |(req_gen, _)| req_gen.max(generation));
                                handoff.close_outcome = Some((latest, Some(outcome)));
                                latest
                            };
                            advance_parked(&parked_tx, latest);
                        })),
                    );
                }
                targets.push(SnapshottedTarget {
                    parked_rx,
                    close_handle,
                    route_handoff: Some(handoff_ref),
                    pair_entry: None,
                });
            }
        }
        let mut to_advance = Vec::new();
        {
            let mut active_pairs = self
                .0
                .active_pairs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (g, outcome) in active_pairs.early_outcomes.drain(..) {
                if g >= generation {
                    pre_recorded.push(outcome);
                }
            }
            for entry in active_pairs.entries.values() {
                let (close_handle, pre_outcome) = {
                    let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.sleep_requested = Some((generation, deadline));
                    state.snapshotted_gen = Some(generation);
                    if state.transport_closed {
                        to_advance.push((entry.parked_tx.clone(), generation));
                        let pre = state
                            .close_outcome
                            .filter(|(g, _)| *g >= generation)
                            .and_then(|(_, outcome)| outcome);
                        (None, Some(pre))
                    } else {
                        (state.close_handle.clone(), None)
                    }
                };
                if let Some(pre) = pre_outcome {
                    if let Some(outcome) = pre {
                        pre_recorded.push(outcome);
                    }
                    continue;
                }
                let parked_rx = entry.parked_tx.subscribe();
                if let Some(handle) = &close_handle {
                    let entry_for_done = entry.clone();
                    handle.trigger_close(
                        Some(generation),
                        CloseCode::Away,
                        deadline,
                        Some(Box::new(move |outcome| {
                            let latest = {
                                let mut state = entry_for_done
                                    .state
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                let latest = state
                                    .sleep_requested
                                    .map_or(generation, |(req_gen, _)| req_gen.max(generation));
                                state.close_outcome = Some((latest, Some(outcome)));
                                state.transport_closed = true;
                                state.close_handle = None;
                                latest
                            };
                            advance_parked(&entry_for_done.parked_tx, latest);
                        })),
                    );
                }
                targets.push(SnapshottedTarget {
                    parked_rx,
                    close_handle,
                    route_handoff: None,
                    pair_entry: Some(entry.clone()),
                });
            }
        }
        for (parked_tx, gen_to_publish) in to_advance {
            advance_parked(&parked_tx, gen_to_publish);
        }
        ClientSleepSnapshot {
            targets,
            pre_recorded,
        }
    }

    pub(super) async fn wait_parked(
        &self,
        snapshot: ClientSleepSnapshot,
        generation: u64,
        deadline: tokio::time::Instant,
    ) -> ClientSleepSummary {
        let futures = snapshot.targets.into_iter().map(|mut target| {
            #[cfg(test)]
            let after_wait_for_gate = self
                .0
                .hooks
                .wait_parked_after_wait_for_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            async move {
            let waited_ok = tokio::time::timeout_at(
                deadline,
                target.parked_rx.wait_for(|&parked| parked >= generation),
            )
            .await
            .is_ok();
            #[cfg(test)]
            if waited_ok {
                if let Some(gate) = after_wait_for_gate {
                    gate.wait().await;
                }
            }
            if waited_ok {
                target
                    .close_handle
                    .as_ref()
                    .and_then(|h| h.outcome())
                    .or_else(|| {
                        target.pair_entry.as_ref().and_then(|e| {
                            let state = e.state.lock().unwrap_or_else(|e| e.into_inner());
                            state
                                .close_outcome
                                .filter(|(g, _)| *g >= generation)
                                .and_then(|(_, outcome)| outcome)
                                .or_else(|| state.close_handle.as_ref().and_then(|h| h.outcome()))
                        })
                    })
                    .or_else(|| {
                        target.route_handoff.as_ref().and_then(|h| {
                            let state = h.lock().unwrap_or_else(|e| e.into_inner());
                            state
                                .close_outcome
                                .filter(|(g, _)| *g >= generation)
                                .and_then(|(_, outcome)| outcome)
                                .or_else(|| state.close_handle.as_ref().and_then(|h| h.outcome()))
                        })
                    })
            } else {
                let handle = target
                    .close_handle
                    .or_else(|| {
                        target.route_handoff.as_ref().and_then(|h| {
                            h.lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .close_handle
                                .clone()
                        })
                    })
                    .or_else(|| {
                        target.pair_entry.as_ref().and_then(|e| {
                            e.state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .close_handle
                                .clone()
                        })
                    });
                let outcome = handle.map_or(liveness::CloseOutcome::TimedOut, |h| {
                    h.abort_timeout()
                });
                if let Some(entry) = target.pair_entry {
                    let latest = {
                        let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                        let latest = state
                            .sleep_requested
                            .map_or(generation, |(req_gen, _)| req_gen.max(generation));
                        state.close_outcome = Some((latest, Some(outcome)));
                        state.transport_closed = true;
                        state.close_handle = None;
                        latest
                    };
                    advance_parked(&entry.parked_tx, latest);
                }
                if let Some(handoff) = target.route_handoff {
                    let mut state = handoff.lock().unwrap_or_else(|e| e.into_inner());
                    let latest = state
                        .sleep_requested
                        .map_or(generation, |(req_gen, _)| req_gen.max(generation));
                    state.close_outcome = Some((latest, Some(outcome)));
                }
                log::warn!(
                    "remote: client transport close timed out on sleep (gen={generation}, outcome={outcome:?})"
                );
                Some(outcome)
            }
            }
        });
        let outcomes = futures_util::future::join_all(futures).await;
        let mut summary = ClientSleepSummary::default();
        for outcome in snapshot
            .pre_recorded
            .into_iter()
            .chain(outcomes.into_iter().flatten())
        {
            match outcome {
                liveness::CloseOutcome::Sent => summary.sent += 1,
                liveness::CloseOutcome::TimedOut => summary.timed_out += 1,
                liveness::CloseOutcome::AlreadyClosed => {}
            }
        }
        summary
    }

    async fn cached(&self) -> tokio::sync::MutexGuard<'_, Cached> {
        let mut cached = self.0.cached.lock().await;
        let current = self.0.status.borrow().clone();
        if cached.synchronize(&current) {
            self.0.account_epoch.fetch_add(1, Ordering::AcqRel);
            let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
            reconcile_routes_after_account_change(&mut routes, &cached.local);
        }
        cached
    }
    async fn service(&self) -> Result<Arc<dyn Service>> {
        self.0
            .service
            .get_or_try_init(|| async {
                Ok::<Arc<dyn Service>, String>(Arc::new(HttpService(self.0.http.clone())))
            })
            .await
            .cloned()
    }
    async fn context_opt(&self) -> Result<Option<Context>> {
        let status = self.0.status.borrow().clone();
        if !signed_in(&status) {
            return Ok(None);
        }
        self.context().await.map(Some)
    }
    async fn context(&self) -> Result<Context> {
        let status = self.0.status.borrow().clone();
        if !signed_in(&status) {
            return Err("Sign in to your account first.".into());
        }
        let mut cached = self.cached().await;
        if let Some(context) = &cached.context {
            return Ok(context.clone());
        }
        let root = self.0.root.clone();
        let store = self.0.store.clone();
        let context = tokio::task::spawn_blocking(move || {
            let saved = Saved::load(&root)?
                .filter(|s| s.activated && s.stopped.is_none())
                .ok_or("This computer's enrollment is not activated.")?;
            let bytes = store
                .get(&saved.origin)?
                .ok_or("This computer has no enrollment credential.")?;
            let secrets: Secrets =
                serde_json::from_slice(&bytes).map_err(|_| "Invalid enrollment credential")?;
            Ok::<_, &'static str>(Context {
                origin: saved.origin,
                host_id: saved.host_id,
                name: saved.host_name,
                credential: secrets.credential,
            })
        })
        .await
        .map_err(|_| "Remote credential worker failed")??;
        let status = self.0.status.borrow().clone();
        if !signed_in(&status)
            || context.origin != status.origin
            || Some(&context.host_id) != status.host_id.as_ref()
        {
            return Err("The signed-in computer changed; try again.".into());
        }
        cached.context = Some(context.clone());
        Ok(context)
    }
    async fn keys(&self) -> Result<ClientKeys> {
        let mut cached = self.cached().await;
        self.load_keys(&mut cached).await
    }
    async fn load_keys(&self, cached: &mut Cached) -> Result<ClientKeys> {
        self.ensure_not_reset_pending().await?;
        if let Some(keys) = &cached.keys {
            return Ok(keys.clone());
        }
        let store = self.0.store.clone();
        let writes = self.0.writes.clone();
        let root = self.0.root.clone();
        let (keys, local) = tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().map_err(|_| "Client keys lock failed")?;
            Ok::<_, &'static str>((
                ClientKeys::load(store.as_ref())?,
                directory::LocalDirectory::load(&root)?,
            ))
        })
        .await
        .map_err(|_| "Client keys worker failed")?
        .map_err(String::from)?;
        cached.local = local;
        self.0
            .has_paired
            .store(!keys.0.is_empty(), Ordering::Release);
        cached.keys = Some(keys.clone());
        Ok(keys)
    }
    async fn sync_directory(&self, cached: &mut Cached, hosts: &[Computer]) {
        if let Some(keys) = &cached.keys {
            if cached.local.update(&cached.identity.0, hosts, keys) {
                let _ = self.save_directory(cached).await;
            }
        }
    }
    async fn save_directory(&self, cached: &mut Cached) -> Result<()> {
        let root = self.0.root.clone();
        let writes = self.0.writes.clone();
        let directory = cached.local.clone();
        #[cfg(test)]
        let fail_directory_save = self.0.hooks.fail_directory_save.load(Ordering::Acquire);
        let result = tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().map_err(|_| "Client keys lock failed")?;
            #[cfg(test)]
            if fail_directory_save {
                return Err("Could not replace remote-computers.json");
            }
            directory.save(&root)
        })
        .await
        .unwrap_or(Err("Remote directory worker failed"));
        if let Err(error) = result {
            log::warn!("remote: {error}");
            // Reload both on the next list so a failed metadata write can be retried.
            cached.keys = None;
            return Err(error.to_owned());
        }
        Ok(())
    }
    async fn save_paired(&self, computer: &Computer, origin: &str, key: ClientKey) -> Result<()> {
        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .update_key_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
        }
        let mut cached = self.cached().await;
        let store = self.0.store.clone();
        let writes = self.0.writes.clone();
        let root = self.0.root.clone();
        let fingerprint = computer.fingerprint.clone();
        let computer_copy = computer.clone();
        let origin = origin.to_owned();
        #[cfg(test)]
        let fail_directory_save = self.0.hooks.fail_directory_save.load(Ordering::Acquire);
        let saved = tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().map_err(|_| "Client keys lock failed")?;
            let mut keys = ClientKeys::load(store.as_ref())?;
            let previous_keys = keys.clone();
            let mut local = directory::LocalDirectory::load(&root)?;
            keys.0.insert(fingerprint.clone(), key);
            local.update(&origin, std::slice::from_ref(&computer_copy), &keys);
            local.set_initial_endpoints(
                &fingerprint,
                computer_copy.lan_endpoint.clone(),
                computer_copy.tailscale_endpoint.clone(),
                computer_copy.last_seen_at.clone(),
            );
            keys.save(store.as_ref())?;
            #[cfg(test)]
            let save_result = if fail_directory_save {
                Err("Could not replace remote-computers.json")
            } else {
                local.save(&root)
            };
            #[cfg(not(test))]
            let save_result = local.save(&root);
            if let Err(error) = save_result {
                if let Err(rollback) = previous_keys.save(store.as_ref()) {
                    log::warn!(
                        "remote: failed to roll back client keys after directory save failure: {rollback}"
                    );
                }
                return Err(error);
            }
            Ok::<_, &'static str>((keys, local))
        })
        .await
        .map_err(|_| "Client keys worker failed")?;
        match saved {
            Ok((keys, local)) => {
                self.0
                    .has_paired
                    .store(!keys.0.is_empty(), Ordering::Release);
                cached.keys = Some(keys);
                cached.local = local;
                super::emit_device_matches_changed(&self.0.events, &self.0.match_revision);
                Ok(())
            }
            Err(error) => {
                cached.keys = None;
                Err(error.to_owned())
            }
        }
    }
    async fn update_key(
        &self,
        fingerprint: String,
        key: Option<ClientKey>,
        hosts: &[Computer],
    ) -> Result<()> {
        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .update_key_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
        }
        let mut cached = self.cached().await;
        let store = self.0.store.clone();
        let writes = self.0.writes.clone();
        let root = cached.keys.is_none().then(|| self.0.root.clone());
        let (keys, local) = tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().map_err(|_| "Client keys lock failed")?;
            let mut keys = ClientKeys::load(store.as_ref())?;
            let local = root
                .as_deref()
                .map(directory::LocalDirectory::load)
                .transpose()?;
            if let Some(key) = key {
                keys.0.insert(fingerprint, key);
            } else {
                keys.0.remove(&fingerprint);
            }
            keys.save(store.as_ref())?;
            Ok::<_, &'static str>((keys, local))
        })
        .await
        .map_err(|_| "Client keys worker failed")?
        .map_err(String::from)?;
        if let Some(local) = local {
            cached.local = local;
        }
        self.0
            .has_paired
            .store(!keys.0.is_empty(), Ordering::Release);
        cached.keys = Some(keys);
        self.sync_directory(&mut cached, hosts).await;
        super::emit_device_matches_changed(&self.0.events, &self.0.match_revision);
        Ok(())
    }
    #[cfg(test)]
    pub(super) async fn clear_directory(&self) {
        *self.0.directory.lock().await = None;
    }

    #[cfg(test)]
    pub(super) fn in_flight_list_refresh_rx(&self) -> Option<watch::Receiver<bool>> {
        self.0
            .list_refresh
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|entry| entry.done.clone())
    }

    fn is_list_refresh_reservation_pending(&self, id: u64) -> bool {
        self.0
            .list_refresh
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|entry| entry.id == id && entry.unclaimed_tx.is_some())
    }

    fn claim_or_register_list_refresh(
        &self,
        context: &Context,
        account_epoch: u64,
        reserved_id: Option<u64>,
    ) -> ListRefreshClaim {
        let (claim, prev_unclaimed) = {
            let mut slot = self
                .0
                .list_refresh
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(id) = reserved_id {
                let claim = match slot.as_mut() {
                    Some(entry)
                        if entry.id == id
                            && entry.origin == context.origin
                            && entry.host_id == context.host_id
                            && entry.account_epoch == account_epoch
                            && !*entry.done.borrow() =>
                    {
                        if let Some(done_tx) = entry.unclaimed_tx.take() {
                            ListRefreshClaim::Guard(ListRefreshGuard {
                                client: self.clone(),
                                id,
                                done_tx,
                            })
                        } else {
                            ListRefreshClaim::AlreadyHandled
                        }
                    }
                    _ => ListRefreshClaim::AlreadyHandled,
                };
                (claim, None)
            } else if let Some(existing) = slot.as_mut().filter(|existing| {
                existing.origin == context.origin
                    && existing.host_id == context.host_id
                    && existing.account_epoch == account_epoch
                    && !*existing.done.borrow()
            }) {
                if let Some(done_tx) = existing.unclaimed_tx.take() {
                    (
                        ListRefreshClaim::Guard(ListRefreshGuard {
                            client: self.clone(),
                            id: existing.id,
                            done_tx,
                        }),
                        None,
                    )
                } else {
                    (ListRefreshClaim::None, None)
                }
            } else {
                let id = self.0.next_list_refresh_id.fetch_add(1, Ordering::Relaxed);
                let (done_tx, done_rx) = watch::channel(false);
                let prev = slot.replace(InFlightListRefresh {
                    id,
                    origin: context.origin.clone(),
                    host_id: context.host_id.clone(),
                    account_epoch,
                    done: done_rx,
                    unclaimed_tx: None,
                });
                (
                    ListRefreshClaim::Guard(ListRefreshGuard {
                        client: self.clone(),
                        id,
                        done_tx,
                    }),
                    prev.and_then(|entry| entry.unclaimed_tx),
                )
            }
        };
        if let Some(done_tx) = prev_unclaimed {
            done_tx.send_replace(true);
        }
        claim
    }

    fn prepare_background_list_refresh(&self, context: &Context) -> BackgroundRefreshPlan {
        if self.0.cancel.is_cancelled() {
            return BackgroundRefreshPlan::None;
        }
        let account_epoch = self.0.account_epoch.load(Ordering::Acquire);
        let (plan, prev_unclaimed) = {
            let mut slot = self
                .0
                .list_refresh
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = slot.as_ref() {
                if existing.origin == context.origin
                    && existing.host_id == context.host_id
                    && existing.account_epoch == account_epoch
                    && !*existing.done.borrow()
                {
                    return BackgroundRefreshPlan::Existing(existing.done.clone());
                }
            }
            let http_generation = self.0.http.generation();
            if let Ok(cache) = self.0.directory.try_lock() {
                if cache
                    .as_ref()
                    .is_some_and(|entry| entry.is_fresh(context, http_generation, Instant::now()))
                {
                    return BackgroundRefreshPlan::None;
                }
            }
            let id = self.0.next_list_refresh_id.fetch_add(1, Ordering::Relaxed);
            let (done_tx, done_rx) = watch::channel(false);
            let prev = slot.replace(InFlightListRefresh {
                id,
                origin: context.origin.clone(),
                host_id: context.host_id.clone(),
                account_epoch,
                done: done_rx.clone(),
                unclaimed_tx: Some(done_tx),
            });
            (
                BackgroundRefreshPlan::Spawn {
                    reservation: ListRefreshReservation {
                        client: self.clone(),
                        id,
                    },
                    done_rx,
                },
                prev.and_then(|entry| entry.unclaimed_tx),
            )
        };
        if let Some(done_tx) = prev_unclaimed {
            done_tx.send_replace(true);
        }
        plan
    }

    fn launch_background_list_refresh(&self, plan: BackgroundRefreshPlan) {
        let BackgroundRefreshPlan::Spawn { reservation, .. } = plan else {
            return;
        };
        let client = self.clone();
        let cancel = self.0.cancel.clone();
        tokio::spawn(async move {
            let reservation = reservation;
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = client.computers_inner(Some(reservation.id)) => {}
            }
        });
    }

    pub async fn computers(&self) -> Result<Vec<Computer>> {
        self.computers_inner(None).await
    }

    async fn computers_inner(&self, reserved_id: Option<u64>) -> Result<Vec<Computer>> {
        self.ensure_not_reset_pending().await?;
        if let Some(id) = reserved_id {
            if !self.is_list_refresh_reservation_pending(id) {
                return Ok(Vec::new());
            }
        }
        if self.is_sleeping() {
            return Err(SLEEPING_ERROR.into());
        }
        self.wait_for_wake_release().await?;
        let context = self.context_opt().await?;
        let (origin, mut computers) = if let Some(context) = context {
            let start_epoch = self.0.account_epoch.load(Ordering::Acquire);
            let mut cache = self.0.directory.lock().await;
            let generation = self.0.http.generation();
            let cached_entry = cache
                .as_ref()
                .filter(|entry| entry.is_fresh(&context, generation, Instant::now()));
            let mut _refresh_guard = None;
            let relay_result = match cached_entry {
                Some(entry) => {
                    if let Some(id) = reserved_id {
                        match self.claim_or_register_list_refresh(&context, start_epoch, Some(id)) {
                            ListRefreshClaim::Guard(guard) => _refresh_guard = Some(guard),
                            ListRefreshClaim::AlreadyHandled => return Ok(Vec::new()),
                            ListRefreshClaim::None => {}
                        }
                    }
                    entry.computers.clone()
                }
                None => {
                    match self.claim_or_register_list_refresh(&context, start_epoch, reserved_id) {
                        ListRefreshClaim::Guard(guard) => _refresh_guard = Some(guard),
                        ListRefreshClaim::AlreadyHandled => return Ok(Vec::new()),
                        ListRefreshClaim::None => {}
                    }
                    #[cfg(test)]
                    {
                        let gate = self
                            .0
                            .hooks
                            .before_list_gate
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take();
                        if let Some(gate) = gate {
                            gate.wait().await;
                        }
                    }
                    let service = self.service().await?;
                    self.wait_for_wake_release().await?;
                    let generation = self.0.http.generation();
                    let computers = service
                        .list(&context)
                        .await
                        .map(directory::select_relay_hosts);
                    let after_generation = self.0.http.generation();
                    let rate_limited = is_rate_limited(&computers);
                    let delay = if rate_limited { 60 } else { 5 };
                    let current_status = self.0.status.borrow().clone();
                    let same_account = self.0.account_epoch.load(Ordering::Acquire) == start_epoch
                        && signed_in(&current_status)
                        && current_status.origin == context.origin
                        && current_status.host_id.as_deref() == Some(context.host_id.as_str());
                    if same_account
                        && (computers.is_ok() || rate_limited || after_generation == generation)
                    {
                        *cache = Some(Directory {
                            origin: context.origin.clone(),
                            host: context.host_id.clone(),
                            http_generation: after_generation,
                            expires: Instant::now() + Duration::from_secs(delay),
                            computers: computers.clone(),
                        });
                    } else {
                        *cache = None;
                    }
                    computers
                }
            };
            drop(cache);
            let mut cached = self.cached().await;
            if self.0.account_epoch.load(Ordering::Acquire) != start_epoch
                || cached.identity.0 != context.origin
                || cached.identity.1.as_ref() != Some(&context.host_id)
                || !cached.identity.2
            {
                return Err("The signed-in computer changed; try again.".into());
            }
            let list = match relay_result {
                Ok(mut list) => {
                    let keys = self.load_keys(&mut cached).await?;
                    self.sync_directory(&mut cached, &list).await;
                    cached.local.merge(Some(&context.origin), &mut list, &keys);
                    {
                        let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
                        for computer in &list {
                            let Some(route) = routes.get_mut(&computer.id) else {
                                continue;
                            };
                            let next_relay_origin = computer
                                .relay_host_id
                                .as_ref()
                                .map(|_| context.origin.clone());
                            if route.relay_host_id != computer.relay_host_id
                                || route.relay_origin != next_relay_origin
                            {
                                route.relay_host_id.clone_from(&computer.relay_host_id);
                                route.relay_origin = next_relay_origin;
                                let has_direct = computer.lan_endpoint.is_some()
                                    || computer.tailscale_endpoint.is_some();
                                if (route.active_route() == Some(RouteKind::Relay)
                                    || route.active_route().is_none())
                                    && !has_direct
                                {
                                    route.cancel.cancel();
                                    continue;
                                }
                                route.notify_relay_updated();
                            }
                            route.relay_host_aliases = if computer.relay_host_id.is_some() {
                                computer.relay_host_aliases.clone()
                            } else {
                                Vec::new()
                            };
                            if !computer.online
                                && !route.cancel.is_cancelled()
                                && !route.ready.load(Ordering::Acquire)
                                && !computer.is_turned_off()
                            {
                                route.mark_offline();
                            }
                        }
                    }
                    list
                }
                Err(err) => {
                    let Ok(keys) = self.load_keys(&mut cached).await else {
                        return Err(err);
                    };
                    let mut local_list = Vec::new();
                    cached
                        .local
                        .merge(Some(&context.origin), &mut local_list, &keys);
                    local_list
                        .retain(|c| c.lan_endpoint.is_some() || c.tailscale_endpoint.is_some());
                    if local_list.is_empty() {
                        return Err(err);
                    }
                    local_list
                }
            };
            (Some(context.origin), list)
        } else {
            let mut cached = self.cached().await;
            let keys = self.load_keys(&mut cached).await?;
            let mut list = Vec::new();
            cached.local.merge(None, &mut list, &keys);
            (None, list)
        };
        let _ = origin;
        let mut active_endpoints = HashMap::new();
        {
            let routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
            for computer in &mut computers {
                if let Some(route) = routes
                    .get(&computer.id)
                    .filter(|r| !r.cancel.is_cancelled())
                {
                    if route.ready.load(Ordering::Acquire) {
                        computer.online = true;
                        computer.active_route = route.active_route();
                        computer.active_rtt_ms = route.active_rtt_ms();
                        if let Some(ep) = route.active_direct_endpoint() {
                            active_endpoints.insert(computer.fingerprint.clone(), ep);
                        }
                    }
                }
            }
        }
        self.attach_diagnostics(&mut computers, &active_endpoints);
        Ok(computers)
    }

    async fn computer(&self, id: &str) -> Result<Computer> {
        match self.computers().await {
            Ok(computers) => {
                let cached = self.cached().await;
                let current_origin = (cached.identity.2 && !cached.identity.0.is_empty())
                    .then_some(cached.identity.0.as_str());
                computers
                    .into_iter()
                    .find(|c| {
                        matches_computer(c, id)
                            || (c.relay_host_id.is_none()
                                && current_origin.is_some_and(|origin| {
                                    cached.local.relay_id_for_origin(&c.id, origin) == Some(id)
                                }))
                    })
                    .ok_or_else(|| "No other computer has that id.".into())
            }
            Err(err) => {
                let mut cached = self.cached().await;
                let Ok(keys) = self.load_keys(&mut cached).await else {
                    return Err(err);
                };
                let origin = cached.identity.0.clone();
                let origin_opt =
                    (cached.identity.2 && !origin.is_empty()).then_some(origin.as_str());
                let mut local_list = Vec::new();
                cached.local.merge(origin_opt, &mut local_list, &keys);
                local_list
                    .into_iter()
                    .find(|c| {
                        matches_computer(c, id)
                            || (c.relay_host_id.is_none()
                                && origin_opt.is_some_and(|origin| {
                                    cached.local.relay_id_for_origin(&c.id, origin) == Some(id)
                                }))
                    })
                    .ok_or(err)
            }
        }
    }

    async fn local_paired_computer(&self, id: &str) -> Result<Computer> {
        self.local_paired_computer_with_epoch(id)
            .await
            .map(|(computer, _)| computer)
    }

    async fn local_paired_computer_with_epoch(&self, id: &str) -> Result<(Computer, u64)> {
        let cached_relay = self.0.directory.try_lock().ok().and_then(|cache| {
            cache.as_ref().and_then(|entry| {
                entry
                    .computers
                    .as_ref()
                    .ok()
                    .map(|list| (entry.origin.clone(), entry.host.clone(), list.clone()))
            })
        });
        let mut cached = self.cached().await;
        let keys = self.load_keys(&mut cached).await?;
        let current = self.0.status.borrow().clone();
        if cached.synchronize(&current) {
            self.0.account_epoch.fetch_add(1, Ordering::AcqRel);
            let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
            reconcile_routes_after_account_change(&mut routes, &cached.local);
        }
        let account_epoch = self.0.account_epoch.load(Ordering::Acquire);
        let origin = cached.identity.0.clone();
        let origin_opt = (cached.identity.2 && !origin.is_empty()).then_some(origin.as_str());
        let mut list = match cached_relay {
            Some((dir_origin, dir_host, relay_list))
                if cached.identity.2
                    && dir_origin == cached.identity.0
                    && cached.identity.1.as_deref() == Some(dir_host.as_str()) =>
            {
                relay_list
            }
            _ => Vec::new(),
        };
        cached.local.merge(origin_opt, &mut list, &keys);
        for (fp, key) in &keys.0 {
            if !list.iter().any(|c| c.id == *fp) {
                list.push(Computer {
                    id: fp.clone(),
                    fingerprint: fp.clone(),
                    name: key.name.clone(),
                    paired_at: Some(key.paired_at.to_rfc3339()),
                    paired: true,
                    ..Default::default()
                });
            }
        }
        let computer = list
            .into_iter()
            .find(|c| {
                matches_computer(c, id)
                    || (c.relay_host_id.is_none()
                        && origin_opt.is_some_and(|origin| {
                            cached.local.relay_id_for_origin(&c.id, origin) == Some(id)
                        }))
            })
            .ok_or_else(|| "Pair with this computer first.".to_owned())?;
        if !computer.paired || !keys.0.contains_key(&computer.fingerprint) {
            return Err("Pair with this computer first.".into());
        }
        Ok((computer, account_epoch))
    }

    async fn resolve_paired_computer(&self, id: &str) -> Result<Computer> {
        if let Ok(computer) = self.local_paired_computer(id).await {
            return Ok(computer);
        }
        if remote::valid_fingerprint(id) {
            return Err("Pair with this computer first.".into());
        }
        let computer = self.computer(id).await?;
        let keys = self.keys().await?;
        if !computer.paired || !keys.0.contains_key(&computer.fingerprint) {
            return Err("Pair with this computer first.".into());
        }
        Ok(computer)
    }

    pub(super) async fn is_computer_turned_off(&self, fingerprint: &str) -> bool {
        self.cached().await.local.is_turned_off(fingerprint)
    }

    pub async fn set_computer_routes(
        &self,
        id: String,
        policy: ComputerRoutePolicy,
    ) -> Result<Computer> {
        self.ensure_not_reset_pending().await?;
        let _pairing = self.0.pairing.lock().await;
        let computer = self.resolve_paired_computer(&id).await?;
        let mut cached = self.cached().await;
        let keys = self.load_keys(&mut cached).await?;
        let origin = cached.identity.0.clone();
        let previous_local = cached.local.clone();
        let was_turned_off = previous_local.is_turned_off(&computer.fingerprint);
        let previously_disabled: Vec<RouteKind> = previous_local
            .get(&computer.fingerprint)
            .and_then(|entry| entry.route_override.as_ref())
            .map(|saved| saved.disabled.clone())
            .unwrap_or_default();
        if cached.local.get(&computer.fingerprint).is_none() {
            cached
                .local
                .update(&origin, std::slice::from_ref(&computer), &keys);
        }
        if let Err(err) = cached
            .local
            .set_route_override(&computer.fingerprint, policy)
        {
            cached.local = previous_local;
            return Err(err.into());
        }
        if let Err(err) = self.save_directory(&mut cached).await {
            cached.local = previous_local;
            return Err(err);
        }
        let disabled_routes = cached
            .local
            .get(&computer.fingerprint)
            .and_then(|entry| entry.route_override.as_ref())
            .map(|saved| saved.disabled.clone())
            .unwrap_or_default();
        let now_turned_off = cached.local.is_turned_off(&computer.fingerprint);
        for route in disabled_routes {
            if !previously_disabled.contains(&route) {
                self.cancel_endpoint_test(&computer.fingerprint, route);
                if route != RouteKind::Relay {
                    self.clear_direct_diagnostic(&computer.fingerprint, route);
                }
            }
        }
        drop(cached);
        drop(_pairing);
        self.notify_policy_changed(&computer.fingerprint);
        if was_turned_off && !now_turned_off {
            self.start_reenabled_route(&computer.fingerprint).await;
        }
        self.computer_snapshot(&computer.fingerprint).await
    }

    async fn start_reenabled_route(&self, fingerprint: &str) {
        if self.is_sleeping() || self.is_fenced() || self.active_route(fingerprint).is_some() {
            return;
        }
        let Ok(mut computer) = self.local_paired_computer(fingerprint).await else {
            return;
        };
        if !computer.paired || computer.is_turned_off() {
            return;
        }
        let context = if signed_in(&self.0.status.borrow()) {
            self.context_opt().await.ok().flatten()
        } else {
            None
        };
        let fallback_relay = if let Some(ctx) = &context {
            if computer.relay_host_id.is_none() {
                let cached = self.cached().await;
                if let Some(id) = cached
                    .local
                    .relay_id_for_origin(&computer.fingerprint, &ctx.origin)
                {
                    computer.relay_host_id = Some(id.to_owned());
                }
            }
            computer
                .relay_host_id
                .as_deref()
                .map(|id| (ctx.origin.as_str(), id))
        } else {
            None
        };
        if self
            .effective_dial_plan(&computer.fingerprint, fallback_relay)
            .await
            .is_empty()
        {
            return;
        }
        if self.is_sleeping() || self.is_fenced() {
            return;
        }
        let next_relay_origin = computer
            .relay_host_id
            .as_ref()
            .and_then(|_| context.as_ref().map(|ctx| ctx.origin.clone()));
        let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
        if routes.get(&computer.fingerprint).is_some_and(|r| {
            !r.cancel.is_cancelled()
                && r.relay_host_id == computer.relay_host_id
                && r.relay_origin == next_relay_origin
        }) {
            return;
        }
        if let Some(old) = routes.remove(&computer.fingerprint) {
            old.cancel.cancel();
        }
        let route = route::spawn(self.clone(), computer, context, None, None, None);
        routes.insert(route.fingerprint.clone(), route);
    }

    async fn computer_snapshot(&self, fingerprint: &str) -> Result<Computer> {
        let mut computer = self.local_paired_computer(fingerprint).await?;
        let mut active_endpoints = HashMap::new();
        {
            let routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(route) = routes
                .get(&computer.id)
                .filter(|r| !r.cancel.is_cancelled())
            {
                if route.ready.load(Ordering::Acquire) {
                    computer.online = true;
                    computer.active_route = route.active_route();
                    computer.active_rtt_ms = route.active_rtt_ms();
                    if let Some(ep) = route.active_direct_endpoint() {
                        active_endpoints.insert(computer.fingerprint.clone(), ep);
                    }
                } else {
                    computer.active_route = None;
                    computer.active_rtt_ms = None;
                }
            }
        }
        self.attach_diagnostics(std::slice::from_mut(&mut computer), &active_endpoints);
        Ok(computer)
    }

    #[cfg(test)]
    pub(super) async fn set_computer_endpoint(
        &self,
        id: String,
        route: RouteKind,
        address: Option<String>,
        port: Option<u16>,
    ) -> Result<Computer> {
        let _pairing = self.0.pairing.lock().await;
        let computer = self.resolve_paired_computer(&id).await?;
        let mut cached = self.cached().await;
        let keys = self.load_keys(&mut cached).await?;
        let origin = cached.identity.0.clone();
        let previous_local = cached.local.clone();
        if cached.local.get(&computer.fingerprint).is_none() {
            cached
                .local
                .update(&origin, std::slice::from_ref(&computer), &keys);
        }
        if let Err(err) =
            cached
                .local
                .set_manual_endpoint(&computer.fingerprint, route, address, port)
        {
            cached.local = previous_local;
            return Err(err.into());
        }
        if let Err(err) = self.save_directory(&mut cached).await {
            cached.local = previous_local;
            return Err(err);
        }
        drop(cached);
        self.cancel_endpoint_test(&computer.fingerprint, route);
        self.clear_direct_diagnostic(&computer.fingerprint, route);
        self.notify_policy_changed(&computer.fingerprint);
        self.computer_snapshot(&computer.fingerprint).await
    }

    fn register_endpoint_test(
        &self,
        fingerprint: &str,
        route: RouteKind,
        client_attempt_id: Option<u64>,
    ) -> Result<RegisteredEndpointTest> {
        let probe_cancel = self.0.cancel.child_token();
        let internal_id = self.0.next_endpoint_test_id.fetch_add(1, Ordering::Relaxed);
        let map_key = (fingerprint.to_owned(), route);
        {
            let mut reg = self
                .0
                .active_endpoint_tests
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(attempt_id) = client_attempt_id {
                if reg.take_cancelled(fingerprint, route, attempt_id) {
                    return Err("Remote endpoint test cancelled.".into());
                }
            }
            if let Some(prev) = reg.active.insert(
                map_key.clone(),
                ActiveEndpointTest {
                    internal_id,
                    client_attempt_id,
                    cancel: probe_cancel.clone(),
                },
            ) {
                prev.cancel.cancel();
            }
        }
        Ok(RegisteredEndpointTest {
            client: self.clone(),
            key: map_key,
            internal_id,
            cancel: probe_cancel,
        })
    }

    pub async fn save_computer_endpoint(
        &self,
        id: String,
        route: RouteKind,
        address: String,
        port: u16,
        attempt_id: Option<u64>,
    ) -> Result<DirectEndpointSaveResult> {
        self.ensure_not_reset_pending().await?;
        let endpoint = directory::normalize_direct_endpoint(route, &address, port)?;
        if self.is_fenced() {
            return Err(SLEEPING_ERROR.into());
        }
        let computer = self.resolve_paired_computer(&id).await?;
        let keys = self.keys().await?;
        let key = keys
            .0
            .get(&computer.fingerprint)
            .ok_or_else(|| "Pair with this computer first.".to_owned())?;
        if remote::fingerprint(&key.public) != computer.fingerprint {
            return Err("The pinned computer key does not match.".into());
        }
        let private = remote::HostKey::from_private(&key.private.0)?;
        let public = key.public.clone();
        let test = self.register_endpoint_test(&computer.fingerprint, route, attempt_id)?;
        let result = self
            .probe_direct_endpoint_with_test(&endpoint, route, &private, &public, &test)
            .await?;
        match result {
            DirectEndpointTestResult::Reachable { rtt_ms } => {
                #[cfg(test)]
                {
                    let gate = self
                        .0
                        .hooks
                        .test_endpoint_before_save_gate
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                }
                let _pairing = self.0.pairing.lock().await;
                if !test.is_still_active() {
                    return Err("Remote endpoint test cancelled.".into());
                }
                let mut cached = self.cached().await;
                let current_keys = self.load_keys(&mut cached).await?;
                if !current_keys
                    .0
                    .get(&computer.fingerprint)
                    .is_some_and(|k| k.public == public)
                {
                    return Err("Pair with this computer first.".into());
                }
                // Claim commit ownership only after all outstanding awaits so a concurrent
                // cancellation or import cannot be overwritten by a stale probe.
                if !test.claim_for_commit() {
                    return Err("Remote endpoint test cancelled.".into());
                }
                let origin = cached.identity.0.clone();
                let previous_local = cached.local.clone();
                if cached.local.get(&computer.fingerprint).is_none() {
                    cached
                        .local
                        .update(&origin, std::slice::from_ref(&computer), &current_keys);
                }
                if let Err(err) =
                    cached
                        .local
                        .set_saved_endpoint(&computer.fingerprint, route, endpoint)
                {
                    cached.local = previous_local;
                    return Err(err.into());
                }
                if let Err(err) = self.save_directory(&mut cached).await {
                    cached.local = previous_local;
                    return Err(err);
                }
                self.clear_direct_diagnostic(&computer.fingerprint, route);
                drop(cached);
                drop(_pairing);
                drop(test);
                self.notify_policy_changed(&computer.fingerprint);
                let updated = self.computer_snapshot(&computer.fingerprint).await?;
                Ok(DirectEndpointSaveResult::Saved {
                    rtt_ms,
                    computer: Box::new(updated),
                })
            }
            DirectEndpointTestResult::Failed { kind, message } => {
                self.log_direct_probe_failure(
                    &computer.fingerprint,
                    &computer.name,
                    route,
                    &endpoint,
                    kind,
                    None,
                    true,
                );
                Ok(DirectEndpointSaveResult::Failed { kind, message })
            }
        }
    }

    pub async fn import_computer_routes(
        &self,
        id: String,
        fingerprint: String,
        lan: Option<DirectEndpoint>,
        tailscale: Option<DirectEndpoint>,
    ) -> Result<Computer> {
        self.ensure_not_reset_pending().await?;
        let link_fp = fingerprint.trim();
        if !remote::valid_fingerprint(link_fp) {
            return Err("Invalid pairing link fingerprint.".into());
        }
        let next_lan = lan
            .as_ref()
            .map(|ep| directory::normalize_direct_endpoint(RouteKind::Lan, &ep.address, ep.port))
            .transpose()?;
        let next_ts = tailscale
            .as_ref()
            .map(|ep| {
                directory::normalize_direct_endpoint(RouteKind::Tailscale, &ep.address, ep.port)
            })
            .transpose()?;

        let _pairing = self.0.pairing.lock().await;
        let computer = self.resolve_paired_computer(&id).await?;
        if link_fp != computer.fingerprint {
            return Err("This pairing link belongs to a different computer.".into());
        }
        let mut cached = self.cached().await;
        let keys = self.load_keys(&mut cached).await?;
        if !keys.0.contains_key(&computer.fingerprint) {
            return Err("Pair with this computer first.".into());
        }
        let origin = cached.identity.0.clone();
        let previous_local = cached.local.clone();
        let had_entry = cached.local.get(&computer.fingerprint).is_some();
        if !had_entry {
            cached
                .local
                .update(&origin, std::slice::from_ref(&computer), &keys);
        }
        let outcome = match cached
            .local
            .import_endpoints(&computer.fingerprint, next_lan, next_ts)
        {
            Ok(outcome) => outcome,
            Err(err) => {
                cached.local = previous_local;
                return Err(err.into());
            }
        };
        if !outcome.any_changed() {
            if !had_entry {
                cached.local = previous_local;
            }
            drop(cached);
            drop(_pairing);
            return self.computer_snapshot(&computer.fingerprint).await;
        }
        if let Err(err) = self.save_directory(&mut cached).await {
            cached.local = previous_local;
            return Err(err);
        }
        // Invalidate older endpoint tests before releasing `_pairing` so a waiting save
        // cannot acquire the lock next and overwrite the newly imported endpoints.
        if outcome.lan_changed {
            self.cancel_endpoint_test(&computer.fingerprint, RouteKind::Lan);
            self.clear_direct_diagnostic(&computer.fingerprint, RouteKind::Lan);
        }
        if outcome.tailscale_changed {
            self.cancel_endpoint_test(&computer.fingerprint, RouteKind::Tailscale);
            self.clear_direct_diagnostic(&computer.fingerprint, RouteKind::Tailscale);
        }
        drop(cached);
        drop(_pairing);
        self.notify_policy_changed(&computer.fingerprint);
        self.computer_snapshot(&computer.fingerprint).await
    }

    pub async fn test_computer_endpoint(
        &self,
        id: String,
        route: RouteKind,
        address: String,
        port: u16,
        attempt_id: Option<u64>,
    ) -> Result<DirectEndpointTestResult> {
        self.ensure_not_reset_pending().await?;
        if route == RouteKind::Relay {
            return self.test_computer_relay(id, attempt_id).await;
        }
        let endpoint = directory::normalize_direct_endpoint(route, &address, port)?;
        if self.is_fenced() {
            return Err(SLEEPING_ERROR.into());
        }
        let computer = self.resolve_paired_computer(&id).await?;
        let result = self
            .probe_direct_endpoint_once(&computer, route, &endpoint, attempt_id)
            .await?;
        match &result {
            DirectEndpointTestResult::Reachable { .. } => {
                self.clear_direct_diagnostic_for_endpoint(&computer.fingerprint, route, &endpoint);
            }
            DirectEndpointTestResult::Failed { kind, .. } => {
                self.log_direct_probe_failure(
                    &computer.fingerprint,
                    &computer.name,
                    route,
                    &endpoint,
                    *kind,
                    None,
                    true,
                );
            }
        }
        Ok(result)
    }

    async fn test_computer_relay(
        &self,
        id: String,
        attempt_id: Option<u64>,
    ) -> Result<DirectEndpointTestResult> {
        if self.is_fenced() {
            return Err(SLEEPING_ERROR.into());
        }
        let computer = self.resolve_paired_computer(&id).await?;
        let context = match self.context_opt().await {
            Ok(Some(context)) => context,
            Ok(None) => {
                return Ok(DirectEndpointTestResult::Failed {
                    kind: DirectProbeFailureKind::Unreachable,
                    message: "Sign in to your account to use Runner relay.".into(),
                });
            }
            Err(err) => {
                return Ok(DirectEndpointTestResult::Failed {
                    kind: DirectProbeFailureKind::Unreachable,
                    message: remote::redact(&err),
                });
            }
        };
        let relay_host_id = {
            let cached = self.cached().await;
            cached
                .local
                .relay_id_for_origin(&computer.fingerprint, &context.origin)
                .map(str::to_owned)
        };
        let relay_host_id = match relay_host_id {
            Some(host_id) => host_id,
            None => match self.computer(&computer.fingerprint).await {
                Ok(fresh) if fresh.relay_host_id.is_some() => fresh.relay_host_id.unwrap(),
                _ => {
                    return Ok(DirectEndpointTestResult::Failed {
                        kind: DirectProbeFailureKind::Unreachable,
                        message: "This computer is not available on Runner relay on this account."
                            .into(),
                    });
                }
            },
        };
        let keys = self.keys().await?;
        let key = keys
            .0
            .get(&computer.fingerprint)
            .ok_or_else(|| "Pair with this computer first.".to_owned())?;
        if remote::fingerprint(&key.public) != computer.fingerprint {
            return Err("The pinned computer key does not match.".into());
        }
        let private = remote::HostKey::from_private(&key.private.0)?;
        let public = key.public.clone();
        let service = self.service().await?;
        let test =
            self.register_endpoint_test(&computer.fingerprint, RouteKind::Relay, attempt_id)?;

        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .test_endpoint_before_open_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                tokio::select! {
                    biased;
                    _ = test.cancel.cancelled() => return Err("Remote endpoint test cancelled.".into()),
                    _ = gate.wait() => {}
                }
            }
        }

        let mut power_rx = self.subscribe_power();
        let start_snap = *power_rx.borrow_and_update();
        if start_snap.sleeping || *self.0.wake_released_rx.borrow() < start_snap.generation {
            return Err(SLEEPING_ERROR.into());
        }
        let start_sleep_gen = start_snap.last_sleep_gen;
        let started = Instant::now();
        let deadline = started + route::EXPLICIT_RELAY_TEST_TIMEOUT;

        enum OpenStep {
            Opened(Box<transport::Socket>),
            Failed(DirectProbeFailureKind, String),
            Power,
            Cancelled,
        }
        let open_step = {
            let open_fut =
                tokio::time::timeout_at(deadline, service.open(&context, &relay_host_id));
            tokio::pin!(open_fut);
            loop {
                let snap = *power_rx.borrow_and_update();
                if snap.sleeping
                    || snap.last_sleep_gen > start_sleep_gen
                    || *self.0.wake_released_rx.borrow() < snap.generation
                {
                    break OpenStep::Power;
                }
                tokio::select! {
                    biased;
                    _ = test.cancel.cancelled() => break OpenStep::Cancelled,
                    _ = wait_for_power_change(&mut power_rx) => {}
                    res = &mut open_fut => break match res {
                        Ok(Ok((socket, _))) => OpenStep::Opened(Box::new(socket)),
                        Ok(Err(failure)) => {
                            let (kind, msg) = classify_relay_test_open_failure(&failure);
                            OpenStep::Failed(kind, msg)
                        }
                        Err(_) => OpenStep::Failed(
                            DirectProbeFailureKind::TimedOut,
                            "Runner relay connection timed out.".into(),
                        ),
                    },
                }
            }
        };
        let mut socket = match open_step {
            OpenStep::Opened(socket) => *socket,
            OpenStep::Failed(kind, message) => {
                if test.cancel.is_cancelled() {
                    return Err("Remote endpoint test cancelled.".into());
                }
                return Ok(DirectEndpointTestResult::Failed { kind, message });
            }
            OpenStep::Power => return Err(SLEEPING_ERROR.into()),
            OpenStep::Cancelled => return Err("Remote endpoint test cancelled.".into()),
        };

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            drop(socket);
            return Ok(DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::TimedOut,
                message: "Runner relay connection timed out.".into(),
            });
        }

        enum HandshakeStep {
            Ok,
            Failed(DirectProbeFailureKind, String),
            Power(liveness::PowerSnapshot),
            Cancelled,
        }
        let hs_step = {
            let hs_fut = route::connect_handshake(
                &mut socket,
                &private,
                &public,
                remaining,
                RouteKind::Relay,
            );
            tokio::pin!(hs_fut);
            loop {
                let snap = *power_rx.borrow_and_update();
                if snap.sleeping || snap.last_sleep_gen > start_sleep_gen {
                    break HandshakeStep::Power(snap);
                }
                tokio::select! {
                    biased;
                    _ = test.cancel.cancelled() => break HandshakeStep::Cancelled,
                    _ = wait_for_power_change(&mut power_rx) => {}
                    res = &mut hs_fut => break match res {
                        Ok((_records, _welcome, _context)) => HandshakeStep::Ok,
                        Err(err) => {
                            let (kind, msg) = classify_relay_test_handshake_failure(&err);
                            HandshakeStep::Failed(kind, msg)
                        }
                    },
                }
            }
        };
        match hs_step {
            HandshakeStep::Ok => {
                let rtt_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(250),
                )
                .await;
                if test.cancel.is_cancelled() {
                    return Err("Remote endpoint test cancelled.".into());
                }
                Ok(DirectEndpointTestResult::Reachable { rtt_ms })
            }
            HandshakeStep::Failed(kind, message) => {
                drop(socket);
                if test.cancel.is_cancelled() {
                    return Err("Remote endpoint test cancelled.".into());
                }
                Ok(DirectEndpointTestResult::Failed { kind, message })
            }
            HandshakeStep::Power(snap) => {
                let _ = transport::close_raw_socket(socket, CloseCode::Away, snap.close_deadline())
                    .await;
                Err(SLEEPING_ERROR.into())
            }
            HandshakeStep::Cancelled => {
                drop(socket);
                Err("Remote endpoint test cancelled.".into())
            }
        }
    }

    pub async fn cancel_computer_endpoint_test(
        &self,
        id: String,
        route: RouteKind,
        attempt_id: u64,
    ) {
        let fingerprint = if remote::valid_fingerprint(&id) {
            id
        } else if let Ok(computer) = self.resolve_paired_computer(&id).await {
            computer.fingerprint
        } else {
            return;
        };
        let mut reg = self
            .0
            .active_endpoint_tests
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let key = (fingerprint.clone(), route);
        let matches_active = reg
            .active
            .get(&key)
            .is_some_and(|entry| entry.client_attempt_id == Some(attempt_id));
        if matches_active {
            if let Some(entry) = reg.active.remove(&key) {
                entry.cancel.cancel();
            }
        } else {
            reg.record_cancelled((fingerprint, route, attempt_id));
        }
    }

    pub async fn retry_computer_route(
        &self,
        id: String,
        route: RouteKind,
    ) -> Result<DirectEndpointTestResult> {
        self.ensure_not_reset_pending().await?;
        if route == RouteKind::Relay {
            return Err("Only direct routes can be retried directly.".into());
        }
        if self.is_fenced() {
            return Err(SLEEPING_ERROR.into());
        }
        let computer = self.resolve_paired_computer(&id).await?;
        if computer.is_turned_off()
            || computer
                .route_override
                .as_ref()
                .is_some_and(|p| p.disabled.contains(&route))
        {
            return Err("This route is disabled for this computer.".into());
        }
        let endpoint = match route {
            RouteKind::Lan => computer.lan_endpoint.clone(),
            RouteKind::Tailscale => computer.tailscale_endpoint.clone(),
            RouteKind::Relay => None,
        }
        .ok_or_else(|| "No direct address is saved for this route.".to_owned())?;
        let result = self
            .probe_direct_endpoint_once(&computer, route, &endpoint, None)
            .await?;
        if !self
            .direct_route_matches_current(&computer.fingerprint, route, &endpoint)
            .await
        {
            return Ok(result);
        }
        match &result {
            DirectEndpointTestResult::Reachable { .. } => {
                self.clear_direct_diagnostic_for_endpoint(&computer.fingerprint, route, &endpoint);
                self.notify_policy_changed(&computer.fingerprint);
            }
            DirectEndpointTestResult::Failed { kind, .. } => {
                self.record_direct_failure(
                    &computer.fingerprint,
                    &computer.name,
                    route,
                    endpoint,
                    *kind,
                    true,
                    Some(route::HIGHER_ROUTE_PROBE_BACKOFF_INITIAL_SECS),
                )
                .await;
            }
        }
        Ok(result)
    }

    async fn probe_direct_endpoint_once(
        &self,
        computer: &Computer,
        route: RouteKind,
        endpoint: &DirectEndpoint,
        client_attempt_id: Option<u64>,
    ) -> Result<DirectEndpointTestResult> {
        let keys = self.keys().await?;
        let key = keys
            .0
            .get(&computer.fingerprint)
            .ok_or_else(|| "Pair with this computer first.".to_owned())?;
        if remote::fingerprint(&key.public) != computer.fingerprint {
            return Err("The pinned computer key does not match.".into());
        }
        let private = remote::HostKey::from_private(&key.private.0)?;
        let public = key.public.clone();
        let test = self.register_endpoint_test(&computer.fingerprint, route, client_attempt_id)?;
        self.probe_direct_endpoint_with_test(endpoint, route, &private, &public, &test)
            .await
    }

    async fn probe_direct_endpoint_with_test(
        &self,
        endpoint: &DirectEndpoint,
        route: RouteKind,
        private: &remote::HostKey,
        public: &[u8],
        test: &RegisteredEndpointTest,
    ) -> Result<DirectEndpointTestResult> {
        let service = self.service().await?;
        let probe_cancel = &test.cancel;

        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .test_endpoint_before_open_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                tokio::select! {
                    biased;
                    _ = probe_cancel.cancelled() => return Err("Remote endpoint test cancelled.".into()),
                    _ = gate.wait() => {}
                }
            }
        }

        let mut power_rx = self.subscribe_power();
        let start_snap = *power_rx.borrow_and_update();
        if start_snap.sleeping || *self.0.wake_released_rx.borrow() < start_snap.generation {
            return Err(SLEEPING_ERROR.into());
        }
        let start_sleep_gen = start_snap.last_sleep_gen;
        let started = Instant::now();
        let deadline = started + route::EXPLICIT_DIRECT_TEST_TIMEOUT;

        enum OpenStep {
            Opened(Box<transport::Socket>),
            Failed(DirectProbeFailureKind),
            Power,
            Cancelled,
        }
        let open_step = {
            let open_fut = service.open_direct(endpoint, route::EXPLICIT_DIRECT_TEST_TIMEOUT);
            tokio::pin!(open_fut);
            loop {
                let snap = *power_rx.borrow_and_update();
                if snap.sleeping
                    || snap.last_sleep_gen > start_sleep_gen
                    || *self.0.wake_released_rx.borrow() < snap.generation
                {
                    break OpenStep::Power;
                }
                tokio::select! {
                    biased;
                    _ = probe_cancel.cancelled() => break OpenStep::Cancelled,
                    _ = wait_for_power_change(&mut power_rx) => {}
                    res = &mut open_fut => break match res {
                        Ok(socket) => OpenStep::Opened(Box::new(socket)),
                        Err(failure) => OpenStep::Failed(route::classify_direct_open_failure(&failure)),
                    },
                }
            }
        };
        let mut socket = match open_step {
            OpenStep::Opened(socket) => *socket,
            OpenStep::Failed(kind) => {
                return Ok(DirectEndpointTestResult::Failed {
                    kind,
                    message: direct_probe_failure_message(route, kind).into(),
                });
            }
            OpenStep::Power => return Err(SLEEPING_ERROR.into()),
            OpenStep::Cancelled => return Err("Remote endpoint test cancelled.".into()),
        };

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            drop(socket);
            return Ok(DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::TimedOut,
                message: direct_probe_failure_message(route, DirectProbeFailureKind::TimedOut)
                    .into(),
            });
        }

        enum HandshakeStep {
            Ok,
            Failed(DirectProbeFailureKind),
            Power(liveness::PowerSnapshot),
            Cancelled,
        }
        let hs_step = {
            let hs_fut = route::connect_handshake(&mut socket, private, public, remaining, route);
            tokio::pin!(hs_fut);
            loop {
                let snap = *power_rx.borrow_and_update();
                if snap.sleeping || snap.last_sleep_gen > start_sleep_gen {
                    break HandshakeStep::Power(snap);
                }
                tokio::select! {
                    biased;
                    _ = probe_cancel.cancelled() => break HandshakeStep::Cancelled,
                    _ = wait_for_power_change(&mut power_rx) => {}
                    res = &mut hs_fut => break match res {
                        Ok((_records, _welcome, _context)) => HandshakeStep::Ok,
                        Err(err) => HandshakeStep::Failed(err.direct_failure_kind()),
                    },
                }
            }
        };
        match hs_step {
            HandshakeStep::Ok => {
                let rtt_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(250),
                )
                .await;
                if probe_cancel.is_cancelled() {
                    return Err("Remote endpoint test cancelled.".into());
                }
                Ok(DirectEndpointTestResult::Reachable { rtt_ms })
            }
            HandshakeStep::Failed(kind) => {
                drop(socket);
                if probe_cancel.is_cancelled() {
                    return Err("Remote endpoint test cancelled.".into());
                }
                Ok(DirectEndpointTestResult::Failed {
                    kind,
                    message: direct_probe_failure_message(route, kind).into(),
                })
            }
            HandshakeStep::Power(snap) => {
                let _ = transport::close_raw_socket(socket, CloseCode::Away, snap.close_deadline())
                    .await;
                Err(SLEEPING_ERROR.into())
            }
            HandshakeStep::Cancelled => {
                drop(socket);
                Err("Remote endpoint test cancelled.".into())
            }
        }
    }

    pub async fn forget(&self, id: String) -> Result<()> {
        self.ensure_not_reset_pending().await?;
        let _pairing = self.0.pairing.lock().await;
        drop(self.cached().await);
        let fingerprint = if let Some(route) = self.active_route(&id) {
            route.fingerprint
        } else {
            self.wait_for_wake_release().await?;
            let context = self.context_opt().await?;
            if remote::valid_fingerprint(&id) && self.keys().await?.0.contains_key(&id) {
                id
            } else {
                let computer = self.computer(&id).await?;
                let cached = self.cached().await;
                // Pair again names the replacement identity, while the saved key belongs to its predecessor.
                match (&computer.relay_host_id, computer.paired, context.as_ref()) {
                    (Some(host_id), false, Some(ctx)) => cached
                        .local
                        .fingerprint_for_relay(&ctx.origin, host_id)
                        .unwrap_or(&computer.id)
                        .to_owned(),
                    _ => computer.id,
                }
            }
        };
        if let Some(route) = self
            .0
            .routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&fingerprint)
        {
            route.cancel.cancel();
        }
        self.clear_computer_diagnostics(&fingerprint);
        self.wipe_attachment_cache(&fingerprint);
        self.update_key(fingerprint, None, &[]).await
    }
    fn cancel_live_work(&self) {
        let drained: Vec<_> = self
            .0
            .routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        for (_, route) in drained {
            route.cancel.cancel();
        }
        let tests: Vec<_> = self
            .0
            .active_endpoint_tests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .drain()
            .collect();
        for (_, test) in tests {
            test.cancel.cancel();
        }
        let magicdns_cancels = self
            .0
            .magicdns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel_all();
        for tok in magicdns_cancels {
            tok.cancel();
        }
        let pairs: Vec<_> = self
            .0
            .active_pairs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .values()
            .cloned()
            .collect();
        for entry in pairs {
            entry.cancel.cancel();
        }
        let posts: Vec<_> = self
            .0
            .active_mission_posts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        for (_, token) in posts {
            token.cancel();
        }
        let ops: Vec<_> = self
            .0
            .active_attachment_ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        for (_, op) in ops {
            op.cancel();
        }
        self.0.in_flight_attachments.cancel_all();
    }

    pub(super) async fn begin_reset_attempt(&self) -> ResetAttemptGuard {
        self.0.reset_gate.set_blocked(true);
        self.cancel_live_work();
        let pairing = self.0.pairing.clone().lock_owned().await;
        // Cancel once more after taking `pairing` in case a route spawned just before blocking.
        self.cancel_live_work();
        ResetAttemptGuard {
            reset_gate: self.0.reset_gate.clone(),
            _pairing: pairing,
            finished: false,
        }
    }

    async fn reset_storage_locked(&self) -> Result<()> {
        self.cancel_live_work();
        self.clear_all_diagnostics();
        self.0.attachment_cache.wipe_all();
        *self.0.directory.lock().await = None;
        let mut cached = self.cached().await;
        let store = self.0.store.clone();
        let writes = self.0.writes.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().map_err(|_| "Client keys lock failed")?;
            ClientKeys::reset(store.as_ref())
        })
        .await
        .map_err(|_| "Client keys worker failed")?
        .map_err(String::from)?;
        self.0.has_paired.store(false, Ordering::Release);
        cached.keys = Some(ClientKeys::default());
        cached.local = directory::LocalDirectory::default();
        self.save_directory(&mut cached).await?;
        super::emit_device_matches_changed(&self.0.events, &self.0.match_revision);
        Ok(())
    }

    pub(super) async fn finish_reset_storage(&self, _guard: &ResetAttemptGuard) -> Result<()> {
        self.reset_storage_locked().await
    }

    #[cfg(test)]
    pub async fn reset(&self) -> Result<()> {
        let _pairing = self.0.pairing.lock().await;
        self.reset_storage_locked().await
    }

    pub async fn pair(&self, id: String, pin: Secret) -> Result<()> {
        self.ensure_not_reset_pending().await?;
        remote::validate_pin_format(&pin.0).map_err(|error| error.message())?;
        if self.is_fenced() {
            return Err(SLEEPING_ERROR.into());
        }
        let context = self.context().await?;
        let computer = self.computer(&id).await?;
        {
            let status = self.0.status.borrow();
            let trust = self.0.trust.borrow();
            let same_fp = status.fingerprint.as_deref() == Some(computer.fingerprint.as_str())
                || trust.fingerprint.as_deref() == Some(computer.fingerprint.as_str());
            let same_host_id = signed_in(&status)
                && computer
                    .relay_host_id
                    .as_deref()
                    .is_some_and(|hid| status.host_id.as_deref() == Some(hid));
            if computer.is_self || same_fp || same_host_id {
                return Err("You can't pair a computer with itself.".into());
            }
        }
        let host_id = match computer.relay_host_id.clone() {
            Some(host_id) => host_id,
            None if computer.lan_endpoint.is_some() || computer.tailscale_endpoint.is_some() => {
                return Err("This computer is not available on Runner relay.".into());
            }
            None => return Err("This computer is offline.".into()),
        };
        // PIN pairing always uses the authenticated Runner relay, overriding route priority
        // even when a direct LAN/Tailscale address is known.
        let targets = vec![DialTarget::Relay {
            context: context.clone(),
            host_id: host_id.clone(),
        }];
        let relay_origin = context.origin.clone();
        self.pair_with_targets(PairRequest {
            fingerprint: computer.fingerprint,
            secret: pin,
            mode: runner_core::companion::channel::PairMode::Pin,
            targets,
            context_opt: Some(context),
            expected_name: (!computer.name.trim().is_empty()).then_some(computer.name),
            relay_host_id: Some(host_id),
            relay_origin,
            fallback_lan: None,
            fallback_tailscale: None,
            fallback_info: Some(computer.info),
        })
        .await?;
        Ok(())
    }

    pub async fn pair_link(&self, raw_link: Secret) -> Result<Computer> {
        self.ensure_not_reset_pending().await?;
        let link = remote::PairingLink::parse(&raw_link.0).map_err(|error| error.to_string())?;
        if self.is_fenced() {
            return Err(SLEEPING_ERROR.into());
        }
        {
            let status = self.0.status.borrow();
            let trust = self.0.trust.borrow();
            let same_fp = status.fingerprint.as_deref() == Some(link.fingerprint.as_str())
                || trust.fingerprint.as_deref() == Some(link.fingerprint.as_str());
            let status_origin = remote::canonical_origin(&status.origin)
                .unwrap_or_else(|_| remote::DEFAULT_ORIGIN.to_owned());
            let same_host_id = signed_in(&status)
                && status_origin == link.origin
                && link
                    .relay_host_id
                    .as_deref()
                    .is_some_and(|hid| status.host_id.as_deref() == Some(hid));
            if same_fp || same_host_id {
                return Err("You can't pair a computer with itself.".into());
            }
        }
        let context_opt = self.context_opt().await?;
        let global_priority = RouteKind::normalize_priority(&self.0.route_priority.borrow());
        let mut targets: Vec<DialTarget> = Vec::new();
        let mut relay_origin_mismatch = false;
        let mut relay_needs_signin = false;
        for kind in global_priority {
            match kind {
                RouteKind::Lan => {
                    if let Some(lan_addr) = link.lan.clone() {
                        targets.push(DialTarget::Lan(DirectEndpoint {
                            address: lan_addr,
                            port: link.port,
                        }));
                    }
                }
                RouteKind::Tailscale => {
                    if let Some(ts_addr) = link.tailscale.clone() {
                        targets.push(DialTarget::Tailscale(DirectEndpoint {
                            address: ts_addr,
                            port: link.port,
                        }));
                    }
                }
                RouteKind::Relay => {
                    if let Some(host_id) = link.relay_host_id.clone() {
                        match &context_opt {
                            Some(ctx) if ctx.origin == link.origin => {
                                targets.push(DialTarget::Relay {
                                    context: ctx.clone(),
                                    host_id,
                                });
                            }
                            Some(_) => relay_origin_mismatch = true,
                            None => relay_needs_signin = true,
                        }
                    }
                }
            }
        }
        if targets.is_empty() {
            if relay_origin_mismatch {
                return Err(format!(
                    "This pairing link belongs to a different remote service ({}).",
                    link.origin
                ));
            }
            if relay_needs_signin {
                return Err("Sign in to your account first.".into());
            }
            return Err("This pairing link has no reachable route.".into());
        }
        let fallback_lan = link.lan.clone().map(|address| DirectEndpoint {
            address,
            port: link.port,
        });
        let fallback_tailscale = link.tailscale.clone().map(|address| DirectEndpoint {
            address,
            port: link.port,
        });
        self.pair_with_targets(PairRequest {
            fingerprint: link.fingerprint,
            secret: link.secret,
            mode: runner_core::companion::channel::PairMode::Link,
            targets,
            context_opt,
            expected_name: link.name,
            relay_host_id: link.relay_host_id,
            relay_origin: link.origin,
            fallback_lan,
            fallback_tailscale,
            fallback_info: None,
        })
        .await
    }

    async fn pair_with_targets(&self, request: PairRequest) -> Result<Computer> {
        let PairRequest {
            fingerprint,
            secret,
            mode,
            targets,
            context_opt,
            expected_name,
            relay_host_id,
            relay_origin,
            fallback_lan,
            fallback_tailscale,
            fallback_info,
        } = request;
        let _pairing = self.0.pairing.lock().await;
        self.ensure_not_reset_pending().await?;
        if self.keys().await?.0.contains_key(&fingerprint) {
            return Err("This computer is already paired; Forget it before pairing again.".into());
        }
        if let Some(route) = self
            .0
            .routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&fingerprint)
        {
            if !route.cancel.is_cancelled() {
                return Err("A channel to this computer is already open.".into());
            }
        }
        let key = remote::HostKey::generate().map_err(|_| "Could not generate a client key")?;
        let service = self.service().await?;

        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .before_pair_open_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
        }
        self.wait_for_wake_release().await?;
        let pair_id = self.0.next_pair_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (parked_tx, _) = watch::channel(0u64);
        let pair_cancel = self.0.cancel.child_token();
        let entry = Arc::new(PairEntry {
            state: StdMutex::new(PairState {
                close_handle: None,
                transport_closed: false,
                sleep_requested: None,
                close_outcome: None,
                snapshotted_gen: None,
            }),
            parked_tx: Arc::new(parked_tx),
            cancel: pair_cancel.clone(),
        });
        let pair_start_sleep_gen = {
            let mut active = self
                .0
                .active_pairs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let snap = *self.0.power_rx.borrow();
            if snap.sleeping || *self.0.wake_released_rx.borrow() < snap.generation {
                return Err(SLEEPING_ERROR.into());
            }
            active.entries.insert(pair_id, entry.clone());
            snap.last_sleep_gen
        };

        struct PairGuard {
            client: Client,
            pair_id: u64,
            entry: Arc<PairEntry>,
            disarmed: bool,
        }
        impl Drop for PairGuard {
            fn drop(&mut self) {
                if !self.disarmed {
                    let req_gen = {
                        let mut active = self
                            .client
                            .0
                            .active_pairs
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        active.entries.remove(&self.pair_id);
                        let state = self.entry.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some((g, Some(outcome))) = state.close_outcome {
                            if state.snapshotted_gen.is_none_or(|sg| sg < g) {
                                active.early_outcomes.push((g, outcome));
                            }
                        }
                        state.sleep_requested.map(|(g, _)| g)
                    };
                    if let Some(g) = req_gen {
                        advance_parked(&self.entry.parked_tx, g);
                    }
                }
            }
        }
        let mut pair_guard = PairGuard {
            client: self.clone(),
            pair_id,
            entry: entry.clone(),
            disarmed: false,
        };

        let mut power_rx = self.subscribe_power();
        let client_name = match &context_opt {
            Some(ctx) => ctx.name.clone(),
            None => {
                let host = remote::HostInfo::current().hostname;
                if host.trim().is_empty() {
                    "Runner".into()
                } else {
                    host
                }
            }
        };
        let label = pairing_label(&client_name);

        struct PairedChannel {
            socket: transport::Socket,
            http_generation: Option<u64>,
            used_target: DialTarget,
            used_route: RouteKind,
            records: runner_core::companion::channel::Records,
            handshake_context: runner_core::companion::channel::HandshakeContext,
            public: Vec<u8>,
            welcome: c::Welcome,
        }
        let mut paired_result: Option<PairedChannel> = None;
        let mut last_error: Option<String> = None;

        for (index, target) in targets.iter().enumerate() {
            let has_next = index + 1 < targets.len();
            let direct_timeout = match target {
                DialTarget::Lan(_) => Some(route::DIRECT_LAN_TIMEOUT),
                DialTarget::Tailscale(_) => Some(route::DIRECT_TAILSCALE_TIMEOUT),
                DialTarget::Relay { .. } => None,
            };
            let is_direct = direct_timeout.is_some();
            let direct_deadline = direct_timeout.map(|timeout| Instant::now() + timeout);
            let pre_http_gen = self.0.http.generation();
            enum OpenOutcome {
                Opened(Box<(transport::Socket, Option<u64>)>),
                Power(liveness::PowerSnapshot),
                Failed(String),
            }
            let open_res = {
                let open_fut: BoxFuture<
                    '_,
                    std::result::Result<(transport::Socket, Option<u64>), transport::Failure>,
                > = match target {
                    DialTarget::Lan(ep) => Box::pin(async {
                        service
                            .open_direct(ep, route::DIRECT_LAN_TIMEOUT)
                            .await
                            .map(|s| (s, None))
                    }),
                    DialTarget::Tailscale(ep) => Box::pin(async {
                        service
                            .open_direct(ep, route::DIRECT_TAILSCALE_TIMEOUT)
                            .await
                            .map(|s| (s, None))
                    }),
                    DialTarget::Relay { context, host_id } => service.open(context, host_id),
                };
                tokio::pin!(open_fut);
                loop {
                    let snap = *power_rx.borrow_and_update();
                    if snap.sleeping
                        || snap.last_sleep_gen > pair_start_sleep_gen
                        || *self.0.wake_released_rx.borrow() < snap.generation
                    {
                        break OpenOutcome::Power(snap);
                    }
                    tokio::select! {
                        biased;
                        _ = pair_cancel.cancelled() => break OpenOutcome::Failed("Pairing cancelled.".into()),
                        _ = wait_for_power_change(&mut power_rx) => {}
                        res = &mut open_fut => break match res {
                            Ok(opened) => OpenOutcome::Opened(Box::new(opened)),
                            Err(f) => OpenOutcome::Failed(f.message),
                        },
                    }
                }
            };
            let (mut socket, http_generation) = match open_res {
                OpenOutcome::Opened(opened) => *opened,
                OpenOutcome::Power(snap) => {
                    if matches!(target, DialTarget::Relay { .. }) {
                        self.0.http.invalidate_generation(pre_http_gen);
                    }
                    let park_gen = if snap.sleeping {
                        snap.generation
                    } else {
                        snap.last_sleep_gen
                    };
                    {
                        let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                        state.close_outcome = Some((park_gen, None));
                        state.transport_closed = true;
                    }
                    advance_parked(&entry.parked_tx, park_gen);
                    return Err(SLEEPING_ERROR.into());
                }
                OpenOutcome::Failed(message) => {
                    last_error = Some(message);
                    if has_next {
                        continue;
                    }
                    return Err(last_error.unwrap());
                }
            };

            enum PairStep {
                Paired(
                    Box<(
                        runner_core::companion::channel::Records,
                        Vec<u8>,
                        c::Welcome,
                        runner_core::companion::channel::HandshakeContext,
                    )>,
                ),
                Power(liveness::PowerSnapshot),
                Failed(route::RouteError),
            }
            let pair_timeout = match direct_deadline {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        drop(socket);
                        last_error = Some(match target {
                            DialTarget::Tailscale(_) => "Tailscale pairing timed out.".into(),
                            _ => "Local network pairing timed out.".into(),
                        });
                        if has_next {
                            continue;
                        }
                        return Err(last_error.unwrap());
                    }
                    remaining
                }
                None => Duration::from_secs(20),
            };
            let pair_res = {
                let pair_fut = route::pair(
                    &mut socket,
                    &key,
                    mode,
                    &secret,
                    Some(fingerprint.as_str()),
                    label,
                    pair_timeout,
                    target.kind(),
                );
                tokio::pin!(pair_fut);
                loop {
                    let snap = *power_rx.borrow_and_update();
                    if snap.sleeping || snap.last_sleep_gen > pair_start_sleep_gen {
                        break PairStep::Power(snap);
                    }
                    tokio::select! {
                        biased;
                        _ = pair_cancel.cancelled() => break PairStep::Failed(route::RouteError {
                            message: "Pairing cancelled.".into(),
                            transport: false,
                            reject: None,
                            host_verified: false,
                            direct_failure: None,
                        }),
                        _ = wait_for_power_change(&mut power_rx) => {}
                        res = &mut pair_fut => break match res {
                            Ok(paired) => PairStep::Paired(Box::new(paired)),
                            Err(err) => PairStep::Failed(err),
                        },
                    }
                }
            };
            match pair_res {
                PairStep::Paired(paired) => {
                    let (records, public, welcome, handshake_context) = *paired;
                    paired_result = Some(PairedChannel {
                        socket,
                        http_generation,
                        used_target: target.clone(),
                        used_route: target.kind(),
                        records,
                        handshake_context,
                        public,
                        welcome,
                    });
                    break;
                }
                PairStep::Power(snap) => {
                    #[cfg(test)]
                    {
                        let gate = self
                            .0
                            .hooks
                            .pair_before_raw_close_gate
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take();
                        if let Some(gate) = gate {
                            gate.wait().await;
                        }
                    }
                    let close_outcome =
                        transport::close_raw_socket(socket, CloseCode::Away, snap.close_deadline())
                            .await;
                    if let Some(generation) = http_generation {
                        self.0.http.invalidate_generation(generation);
                    }
                    let park_gen = if snap.sleeping {
                        snap.generation
                    } else {
                        snap.last_sleep_gen
                    };
                    {
                        let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                        state.close_outcome = Some((park_gen, Some(close_outcome)));
                        state.transport_closed = true;
                    }
                    advance_parked(&entry.parked_tx, park_gen);
                    return Err(SLEEPING_ERROR.into());
                }
                PairStep::Failed(error) => {
                    if error.transport {
                        if let Some(generation) = http_generation {
                            self.0.http.invalidate_generation(generation);
                        }
                    }
                    // On direct LAN, a stale IP may point to a different Runner host that
                    // rejects pairing (noPin/pinLocked/wrongPin/badHandshake) or stalls.
                    // Fall through to relay before host verification, but stop once the
                    // target host's fingerprint was verified and it rejected the secret.
                    let verified_wrong_pin =
                        error.host_verified && error.reject.as_deref() == Some("wrongPin");
                    if !verified_wrong_pin && (is_direct || error.transport) && has_next {
                        last_error = Some(error.message);
                        continue;
                    }
                    let message = match mode {
                        runner_core::companion::channel::PairMode::Pin => error.message,
                        runner_core::companion::channel::PairMode::Link => {
                            let display_name = expected_name
                                .as_deref()
                                .filter(|name| !name.trim().is_empty())
                                .unwrap_or(&fingerprint);
                            match error.reject.as_deref() {
                                Some("noPin" | "pinLocked") => {
                                    format!(
                                        "Pairing isn't open on {display_name}. Choose Pair a device there."
                                    )
                                }
                                Some("wrongPin") => {
                                    "This pairing link has expired or was replaced.".into()
                                }
                                _ => error.message,
                            }
                        }
                    };
                    return Err(message);
                }
            }
        }
        let PairedChannel {
            socket,
            http_generation,
            used_target,
            used_route,
            records,
            handshake_context,
            public,
            welcome,
        } = match paired_result {
            Some(paired) => paired,
            None => {
                return Err(
                    last_error.unwrap_or_else(|| "Could not pair with this computer.".into())
                )
            }
        };
        self.record_route_usage(used_route);

        let paired_at = self.0.clock.now();
        let name = if !welcome.name.trim().is_empty() {
            welcome.name.clone()
        } else if let Some(expected) = expected_name.as_ref().filter(|n| !n.trim().is_empty()) {
            expected.clone()
        } else {
            fingerprint.clone()
        };
        let paired_at_rfc3339 = paired_at.to_rfc3339();
        // Store only the direct addresses from the accepted pairing link (none for PIN or
        // Relay-only links); never learn direct addresses from Welcome advertisements.
        let lan_endpoint = fallback_lan;
        let tailscale_endpoint = fallback_tailscale;
        let relay_matches_account = context_opt
            .as_ref()
            .is_some_and(|ctx| ctx.origin == relay_origin);
        let live_relay_host_id = relay_matches_account
            .then(|| relay_host_id.clone())
            .flatten();
        let available_routes = directory::available_routes(
            lan_endpoint.as_ref(),
            tailscale_endpoint.as_ref(),
            live_relay_host_id.as_deref(),
        );
        let info = match fallback_info {
            Some(mut existing) => {
                if existing.hostname.trim().is_empty() {
                    existing.hostname = name.clone();
                }
                if !welcome.platform.trim().is_empty() {
                    existing.platform = welcome.platform.clone();
                }
                if !welcome.runner_version.trim().is_empty() {
                    existing.runner_version = welcome.runner_version.clone();
                }
                existing
            }
            None => remote::HostInfo {
                hostname: name.clone(),
                platform: welcome.platform.clone(),
                arch: String::new(),
                os_version: String::new(),
                runner_version: welcome.runner_version.clone(),
            },
        };
        let computer = Computer {
            id: fingerprint.clone(),
            relay_host_id: live_relay_host_id,
            relay_host_aliases: Vec::new(),
            name: name.clone(),
            info,
            fingerprint: fingerprint.clone(),
            online: true,
            connected_at: Some(paired_at_rfc3339.clone()),
            last_seen_at: Some(paired_at_rfc3339.clone()),
            paired_at: Some(paired_at_rfc3339),
            is_self: false,
            paired: true,
            relay_configured: relay_host_id.is_some(),
            available_routes,
            active_route: Some(used_route),
            active_rtt_ms: None,
            lan_auto_learned: None,
            tailscale_auto_learned: None,
            lan_diagnostic: None,
            tailscale_diagnostic: None,
            lan_endpoint,
            tailscale_endpoint,
            route_pinned: false,
            route_override: None,
        };

        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .pair_before_install_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
        }

        let (mut writer, incoming) = route::Writer::new(socket);
        let close_handle = writer.close_handle();
        let trigger_target = {
            let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            state.close_handle = Some(close_handle.clone());
            let snap = *self.0.power_rx.borrow();
            state
                .sleep_requested
                .filter(|(req_gen, _)| *req_gen > pair_start_sleep_gen)
                .or_else(|| {
                    (snap.sleeping || snap.last_sleep_gen > pair_start_sleep_gen)
                        .then(|| (snap.last_sleep_gen, snap.close_deadline()))
                })
        };
        if let Some((sleep_gen, deadline)) = trigger_target {
            let entry_for_done = entry.clone();
            close_handle.trigger_close(
                Some(sleep_gen),
                CloseCode::Away,
                deadline,
                Some(Box::new(move |outcome| {
                    let latest = {
                        let mut state = entry_for_done
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let latest = state
                            .sleep_requested
                            .map_or(sleep_gen, |(req_gen, _)| req_gen.max(sleep_gen));
                        state.close_outcome = Some((latest, Some(outcome)));
                        state.transport_closed = true;
                        state.close_handle = None;
                        latest
                    };
                    advance_parked(&entry_for_done.parked_tx, latest);
                })),
            );
        }

        let mut computer_for_save = computer.clone();
        computer_for_save.relay_host_id = relay_host_id;
        let save_origin = if computer_for_save.relay_host_id.is_some() {
            relay_origin.as_str()
        } else {
            ""
        };
        self.save_paired(
            &computer_for_save,
            save_origin,
            ClientKey {
                private: Secret(remote::encode_key(&key.private)),
                public,
                name,
                paired_at,
            },
        )
        .await?;

        let dispose_deadline = {
            let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
            let mut active = self
                .0
                .active_pairs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            let snap = *self.0.power_rx.borrow();
            let released = *self.0.wake_released_rx.borrow();
            let can_install = !snap.sleeping
                && released >= snap.generation
                && snap.last_sleep_gen == pair_start_sleep_gen
                && !state.transport_closed
                && state
                    .sleep_requested
                    .is_none_or(|(req_gen, _)| req_gen <= pair_start_sleep_gen)
                && !close_handle.is_sleep_closed();
            if can_install {
                let relay_context = (used_route == RouteKind::Relay)
                    .then(|| context_opt.clone())
                    .flatten();
                let handle = route::spawn(
                    self.clone(),
                    computer.clone(),
                    context_opt,
                    Some(route::InitialRoute {
                        target: used_target,
                        route: used_route,
                        writer,
                        incoming,
                        records,
                        handshake_context,
                        welcome,
                        http_generation,
                        admitted_sleep_gen: pair_start_sleep_gen,
                        relay_context,
                        pending_higher: None,
                        installation_proof_completed: false,
                    }),
                    None,
                    None,
                );
                routes.insert(handle.fingerprint.clone(), handle);
                drop(state);
                active.entries.remove(&pair_id);
                pair_guard.disarmed = true;
                return Ok(computer);
            }
            let deadline = state
                .sleep_requested
                .filter(|(req_gen, _)| *req_gen > pair_start_sleep_gen)
                .map_or_else(|| snap.close_deadline(), |(_, d)| d);
            (snap.last_sleep_gen, deadline)
        };

        let close_outcome = writer.close(CloseCode::Away, dispose_deadline.1).await;
        drop((writer, incoming));
        let latest = {
            let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            state.transport_closed = true;
            state.close_handle = None;
            let latest = state
                .sleep_requested
                .map_or(dispose_deadline.0, |(req_gen, _)| {
                    req_gen.max(dispose_deadline.0)
                });
            if state.close_outcome.is_none_or(|(prev_gen, prev)| {
                latest > prev_gen || (latest == prev_gen && prev.is_none())
            }) {
                state.close_outcome = Some((latest, Some(close_outcome)));
            }
            latest
        };
        advance_parked(&entry.parked_tx, latest);
        Ok(computer)
    }
    fn active_route(&self, id: &str) -> Option<route::Handle> {
        let routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
        if id.parse::<u64>().is_ok() {
            let status = self.0.status.borrow();
            if !signed_in(&status) || status.origin.is_empty() {
                return None;
            }
            routes
                .values()
                .find(|r| {
                    !r.cancel.is_cancelled()
                        && r.relay_origin.as_deref() == Some(status.origin.as_str())
                        && (r.relay_host_id.as_deref() == Some(id)
                            || r.relay_host_aliases.iter().any(|alias| alias == id))
                })
                .cloned()
        } else {
            routes.get(id).filter(|r| !r.cancel.is_cancelled()).cloned()
        }
    }
    async fn route(&self, id: &str) -> Result<route::Handle> {
        self.ensure_not_reset_pending().await?;
        drop(self.cached().await);
        if let Some(route) = self.active_route(id) {
            if self.is_computer_turned_off(&route.fingerprint).await {
                return Err(remote::OUTGOING_TURNED_OFF_ERROR.into());
            }
            return Ok(route);
        }
        let mut local_opt = self.local_paired_computer_with_epoch(id).await.ok();
        if local_opt.as_ref().is_some_and(|(c, _)| c.is_turned_off()) {
            return Err(remote::OUTGOING_TURNED_OFF_ERROR.into());
        }
        if self.is_sleeping() {
            return Err(SLEEPING_ERROR.into());
        }
        if self.is_fenced() {
            self.wait_for_wake_release().await?;
            drop(self.cached().await);
            if let Some(route) = self.active_route(id) {
                if self.is_computer_turned_off(&route.fingerprint).await {
                    return Err(remote::OUTGOING_TURNED_OFF_ERROR.into());
                }
                return Ok(route);
            }
            local_opt = self.local_paired_computer_with_epoch(id).await.ok();
            if local_opt.as_ref().is_some_and(|(c, _)| c.is_turned_off()) {
                return Err(remote::OUTGOING_TURNED_OFF_ERROR.into());
            }
        }
        let (mut computer, from_local, mut local_epoch) =
            match local_opt.filter(|(local, _)| has_enabled_direct_route(local)) {
                Some((local, epoch)) => (local, true, epoch),
                None => (self.computer(id).await?, false, 0),
            };
        if computer.is_turned_off() {
            return Err(remote::OUTGOING_TURNED_OFF_ERROR.into());
        }
        #[cfg(test)]
        if from_local {
            let gate = self
                .0
                .hooks
                .route_after_local_resolve_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
        }
        let mut context = self.context_opt().await?;
        if from_local {
            let cached = self.cached().await;
            if cached
                .keys
                .as_ref()
                .is_some_and(|keys| !keys.0.contains_key(&computer.fingerprint))
            {
                return Err("Pair with this computer first.".into());
            }
            if cached.local.is_turned_off(&computer.fingerprint) {
                return Err(remote::OUTGOING_TURNED_OFF_ERROR.into());
            }
            let current_epoch = self.0.account_epoch.load(Ordering::Acquire);
            if current_epoch != local_epoch {
                if id.parse::<u64>().is_ok() {
                    return Err("The signed-in computer changed; try again.".into());
                }
                computer.relay_host_id = None;
                computer.relay_host_aliases.clear();
                local_epoch = current_epoch;
            }
            if context.as_ref().is_some_and(|ctx| {
                !cached.identity.2
                    || cached.identity.0 != ctx.origin
                    || cached.identity.1.as_deref() != Some(ctx.host_id.as_str())
            }) {
                context = None;
            }
            if let Some(ctx) = &context {
                if computer.relay_host_id.is_none() {
                    if let Some(saved_id) = cached
                        .local
                        .relay_id_for_origin(&computer.fingerprint, &ctx.origin)
                    {
                        computer.relay_host_id = Some(saved_id.to_owned());
                    }
                }
            } else {
                computer.relay_host_id = None;
                computer.relay_host_aliases.clear();
            }
        }
        let has_direct = computer.lan_endpoint.is_some() || computer.tailscale_endpoint.is_some();
        let has_any_route = has_direct || (context.is_some() && computer.relay_host_id.is_some());
        let route = {
            let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
            if from_local {
                let current_status = self.0.status.borrow();
                let same_epoch = self.0.account_epoch.load(Ordering::Acquire) == local_epoch;
                let ctx_matches = same_epoch
                    && context.as_ref().is_some_and(|ctx| {
                        signed_in(&current_status)
                            && current_status.origin == ctx.origin
                            && current_status.host_id.as_deref() == Some(ctx.host_id.as_str())
                    });
                if !ctx_matches {
                    if id.parse::<u64>().is_ok() {
                        return Err("The signed-in computer changed; try again.".into());
                    }
                    context = None;
                    computer.relay_host_id = None;
                    computer.relay_host_aliases.clear();
                }
            }
            let next_relay_origin = computer
                .relay_host_id
                .as_ref()
                .and_then(|_| context.as_ref().map(|c| c.origin.clone()));
            if let Some(route) = routes.get(&computer.fingerprint).filter(|r| {
                !r.cancel.is_cancelled()
                    && (from_local
                        || has_direct
                        || (r.relay_host_id == computer.relay_host_id
                            && r.relay_origin == next_relay_origin))
            }) {
                return Ok(route.clone());
            }
            if let Some(old) = routes.remove(&computer.fingerprint) {
                old.cancel.cancel();
            }
            if !computer.paired {
                return Err("Pair with this computer first.".into());
            }
            if !has_any_route {
                return Err("This computer is offline.".into());
            }
            if self.is_fenced() {
                return Err(SLEEPING_ERROR.into());
            }
            let refresh_plan = if from_local {
                context.as_ref().map_or(BackgroundRefreshPlan::None, |ctx| {
                    self.prepare_background_list_refresh(ctx)
                })
            } else {
                BackgroundRefreshPlan::None
            };
            let initial_refresh = refresh_plan.receiver();
            let route = route::spawn(self.clone(), computer, context, None, None, initial_refresh);
            routes.insert(route.fingerprint.clone(), route.clone());
            (route, refresh_plan)
        };
        let (route, refresh_plan) = route;
        self.launch_background_list_refresh(refresh_plan);
        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .after_route_spawn_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
        }
        Ok(route)
    }
    pub async fn request(
        &self,
        computer: String,
        mut request: c::ClientMessage,
    ) -> runner_core::protocol::ClientResult<remote::RemoteResult> {
        use runner_core::protocol::{ClientError, RemoteDispatch};
        if matches!(
            request,
            c::ClientMessage::Hello(_)
                | c::ClientMessage::Attach(_)
                | c::ClientMessage::Input(_)
                | c::ClientMessage::TakeControl(_)
                | c::ClientMessage::Viewport(_)
                | c::ClientMessage::Detach(_)
                | c::ClientMessage::Ping(_)
        ) {
            return Err(ClientError::remote_unsent("Use the terminal client path for terminal requests; the channel manages its handshake."));
        }
        if matches!(request, c::ClientMessage::StreamPriority(_)) {
            return Err(ClientError::remote_unsent(
                "Stream priority is managed automatically from desktop window visibility.",
            ));
        }
        if matches!(
            request,
            c::ClientMessage::UploadStart(_)
                | c::ClientMessage::UploadChunk(_)
                | c::ClientMessage::UploadCancel(_)
                | c::ClientMessage::TerminalPasteUploads(_)
        ) || matches!(&request, c::ClientMessage::Post(post) if !post.uploads.is_empty())
        {
            return Err(ClientError::remote_unsent(
                "Upload messages must use the dedicated remote upload path.",
            ));
        }
        if matches!(request, c::ClientMessage::AttachmentFetch(_)) {
            return Err(ClientError::remote_unsent(
                "Attachment fetch messages must use the dedicated remote attachment path.",
            ));
        }
        if matches!(request, c::ClientMessage::InstallationProof(_)) {
            return Err(ClientError::remote_unsent(
                "Installation proof is managed automatically by the remote channel.",
            ));
        }
        let route = self
            .route(&computer)
            .await
            .map_err(ClientError::remote_unsent)?;
        let result = route
            .request(move |id| {
                request.set_id(id);
                request
            })
            .await
            .map_err(|(dispatch, mut error)| {
                if error.remote_dispatch.is_none() {
                    error.remote_dispatch = Some(Box::new(match dispatch {
                        route::Dispatch::Unsent => RemoteDispatch::Unsent,
                        route::Dispatch::PossiblyDispatched => RemoteDispatch::PossiblyDispatched,
                    }));
                }
                error
            })?;
        let features = route.features.lock().unwrap().clone();
        Ok(remote::RemoteResult {
            result,
            features,
            supports_remote_session_launch: true,
            supports_remote_mission_extensions: true,
        })
    }
    pub async fn remote_terminal_paste_files(
        &self,
        computer: String,
        session: String,
        files: Vec<runner_core::attachments::AttachmentSource>,
        cancel: CancellationToken,
        started_at: Option<Instant>,
    ) -> std::result::Result<u32, runner_core::attachments::RemoteUploadError> {
        upload::paste_terminal_files(self, computer, session, files, cancel, started_at).await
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
        started_at: Option<Instant>,
    ) -> std::result::Result<(), runner_core::attachments::RemoteUploadError> {
        upload::post_mission_attachments(
            self, computer, mission, to, text, files, op_id, cancel, started_at,
        )
        .await
    }
    pub fn remote_mission_post_cancel(&self, op_id: &str) -> bool {
        let token = self
            .0
            .active_mission_posts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(op_id)
            .cloned();
        if let Some(token) = token {
            token.cancel();
            true
        } else {
            false
        }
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
    ) -> std::result::Result<remote::RemoteAttachmentFile, String> {
        attachments::fetch_attachment(
            self, computer, mission, event_id, index, variant, op_id, cancel,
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
    ) -> std::result::Result<u64, String> {
        attachments::save_attachment(
            self, computer, mission, event_id, index, dest_path, op_id, cancel,
        )
        .await
    }
    pub fn remote_mission_attachment_cancel(&self, op_id: &str) -> bool {
        let op = self
            .0
            .active_attachment_ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(op_id)
            .cloned();
        op.is_some_and(|op| op.cancel())
    }
    pub fn wipe_attachment_cache(&self, fingerprint: &str) {
        self.0.in_flight_attachments.cancel_computer(fingerprint);
        self.0.attachment_cache.wipe_computer(fingerprint);
    }
    #[cfg(test)]
    fn attachment_cache(&self) -> &attachments::AttachmentCache {
        &self.0.attachment_cache
    }
    pub async fn overview_for(&self, id: String, owner: Option<u64>) -> Result<c::Overview> {
        let route = self.route(&id).await?;
        let value = route.overview(owner).await.map_err(|error| error.message)?;
        serde_json::from_value(value).map_err(|_| "Invalid remote overview".into())
    }
    #[cfg(test)]
    pub async fn overview(&self, id: String) -> Result<c::Overview> {
        self.overview_for(id, None).await
    }
    pub async fn follow(&self, id: String, owner: u64, follow: bool) -> Result<()> {
        if !follow {
            let Some(route) = self.active_route(&id) else {
                return Ok(());
            };
            return route.send(route::Command::Follow(owner, false)).await;
        }
        drop(self.cached().await);
        if let Some(route) = self.active_route(&id) {
            return route.send(route::Command::Follow(owner, true)).await;
        }
        if let Ok(computer) = self.local_paired_computer(&id).await {
            if computer.is_turned_off() {
                let context = self.context_opt().await?;
                let next_relay_origin = computer
                    .relay_host_id
                    .as_ref()
                    .and_then(|_| context.as_ref().map(|c| c.origin.clone()));
                let existing = {
                    let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(route) = routes.get(&computer.fingerprint).filter(|r| {
                        !r.cancel.is_cancelled()
                            && r.relay_host_id == computer.relay_host_id
                            && r.relay_origin == next_relay_origin
                    }) {
                        Some(route.clone())
                    } else {
                        if let Some(old) = routes.remove(&computer.fingerprint) {
                            old.cancel.cancel();
                        }
                        let route =
                            route::spawn(self.clone(), computer, context, None, Some(owner), None);
                        routes.insert(route.fingerprint.clone(), route);
                        None
                    }
                };
                if let Some(route) = existing {
                    return route.send(route::Command::Follow(owner, true)).await;
                }
                return Ok(());
            }
        }
        if self.is_sleeping() {
            let context = self.context_opt().await?;
            let mut computer = if let Some(ctx) = &context {
                self.0.directory.try_lock().ok().and_then(|cache| {
                    cache
                        .as_ref()
                        .filter(|entry| entry.origin == ctx.origin && entry.host == ctx.host_id)
                        .and_then(|entry| entry.computers.as_ref().ok())
                        .and_then(|list| list.iter().find(|c| matches_computer(c, &id)).cloned())
                })
            } else {
                None
            };
            if computer.is_none() {
                let mut cached = self.cached().await;
                let keys = self.load_keys(&mut cached).await?;
                let mut local_list = Vec::new();
                cached.local.merge(None, &mut local_list, &keys);
                computer = local_list.into_iter().find(|c| matches_computer(c, &id));
            }
            let mut computer = computer.ok_or_else(|| SLEEPING_ERROR.to_owned())?;
            let keys = self.keys().await?;
            if !keys.0.contains_key(&computer.fingerprint) {
                return Err("Pair with this computer first.".into());
            }
            computer.paired = true;
            let next_relay_origin = computer
                .relay_host_id
                .as_ref()
                .and_then(|_| context.as_ref().map(|c| c.origin.clone()));
            let existing = {
                let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(route) = routes.get(&computer.fingerprint).filter(|r| {
                    !r.cancel.is_cancelled()
                        && r.relay_host_id == computer.relay_host_id
                        && r.relay_origin == next_relay_origin
                }) {
                    Some(route.clone())
                } else {
                    if let Some(old) = routes.remove(&computer.fingerprint) {
                        old.cancel.cancel();
                    }
                    let route =
                        route::spawn(self.clone(), computer, context, None, Some(owner), None);
                    routes.insert(route.fingerprint.clone(), route);
                    None
                }
            };
            if let Some(route) = existing {
                return route.send(route::Command::Follow(owner, true)).await;
            }
            return Ok(());
        }
        let route = self.route(&id).await?;
        route.send(route::Command::Follow(owner, true)).await
    }
    pub async fn owner_gone(&self, owner: u64) {
        if let Some(cancel) = self
            .0
            .magicdns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel_caller(owner)
        {
            cancel.cancel();
        }
        let routes: Vec<_> = self
            .0
            .routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for route in routes {
            let _ = route.send(route::Command::Follow(owner, false)).await;
        }
    }

    pub fn tailscale_cancel(&self, caller_id: u64, attempt_id: u64) {
        let cancel_tok = {
            let mut reg = self.0.magicdns.lock().unwrap_or_else(|e| e.into_inner());
            if attempt_id == 0 {
                reg.cancel_caller(caller_id)
            } else {
                reg.handles.retain(|_, entry| {
                    !(entry.caller_id == caller_id && entry.attempt_id == attempt_id)
                });
                let matched_active = reg
                    .active
                    .get(&caller_id)
                    .is_some_and(|entry| entry.attempt_id == attempt_id);
                if matched_active {
                    reg.active.remove(&caller_id).map(|entry| entry.cancel)
                } else {
                    reg.record_cancelled(caller_id, attempt_id);
                    None
                }
            }
        };
        if let Some(tok) = cancel_tok {
            tok.cancel();
        }
    }

    async fn find_exact_saved_tailscale_match(
        &self,
        canonical_fqdn: &str,
        port: u16,
    ) -> Option<(String, String)> {
        let mut cached = self.cached().await;
        let keys = self.load_keys(&mut cached).await.ok()?;
        let mut matched: Option<(String, String)> = None;
        for (fp, key) in &keys.0 {
            let Some(local) = cached.local.get(fp) else {
                continue;
            };
            let Some(ts) = local.tailscale.as_ref() else {
                continue;
            };
            if ts.endpoint.port == port && ts.endpoint.address.eq_ignore_ascii_case(canonical_fqdn)
            {
                if matched.is_some() {
                    // Ambiguous: do not suggest when multiple saved rows share the endpoint.
                    return None;
                }
                let name = if !key.name.trim().is_empty() {
                    key.name.clone()
                } else {
                    fp.clone()
                };
                matched = Some((fp.clone(), name));
            }
        }
        matched
    }

    pub async fn tailscale_preview(
        &self,
        caller_id: u64,
        raw_input: Secret,
        attempt_id: u64,
    ) -> Result<remote::MagicDnsPreviewResult> {
        if self.ensure_not_reset_pending().await.is_err() {
            return Ok(remote::MagicDnsPreviewResult::Failed {
                error: remote::MagicDnsErrorKind::ResetPending,
                message: "Remote access reset is still completing; try again.".into(),
                attempted_port: None,
                matching_computer_id: None,
                matching_computer_name: None,
            });
        }
        if self.is_fenced() {
            return Ok(remote::MagicDnsPreviewResult::Failed {
                error: remote::MagicDnsErrorKind::Sleeping,
                message: SLEEPING_ERROR.into(),
                attempted_port: None,
                matching_computer_id: None,
                matching_computer_name: None,
            });
        }

        let internal_id = self
            .0
            .next_magicdns_internal_id
            .fetch_add(1, Ordering::Relaxed);
        let attempt_cancel = self.0.cancel.child_token();
        let prev_cancel = {
            let mut reg = self.0.magicdns.lock().unwrap_or_else(|e| e.into_inner());
            reg.prune_expired(Instant::now());
            if reg.take_cancelled(caller_id, attempt_id) {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    attempted_port: None,
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            reg.handles.retain(|_, entry| entry.caller_id != caller_id);
            let prev = reg.active.insert(
                caller_id,
                ActiveMagicDnsAttempt {
                    attempt_id,
                    internal_id,
                    cancel: attempt_cancel.clone(),
                },
            );
            prev.map(|e| e.cancel)
        };
        if let Some(prev) = prev_cancel {
            prev.cancel();
        }
        struct AttemptGuard {
            client: Client,
            caller_id: u64,
            internal_id: u64,
        }
        impl Drop for AttemptGuard {
            fn drop(&mut self) {
                let mut reg = self
                    .client
                    .0
                    .magicdns
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if reg
                    .active
                    .get(&self.caller_id)
                    .is_some_and(|e| e.internal_id == self.internal_id)
                {
                    reg.active.remove(&self.caller_id);
                }
            }
        }
        let _attempt_guard = AttemptGuard {
            client: self.clone(),
            caller_id,
            internal_id,
        };

        let op_deadline = Instant::now() + MAGICDNS_PREVIEW_TOTAL_BUDGET;

        let parsed = match remote::parse_magicdns_input(&raw_input.0) {
            Ok(target) => target,
            Err(message) => {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::InvalidInput,
                    message: message.into(),
                    attempted_port: None,
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
        };
        let port = parsed.port;
        let provider = self.tailscale_provider();

        let local = match run_bounded(&attempt_cancel, op_deadline, |step_cancel| {
            let p = provider.clone();
            async move { p.probe_local_identity(&step_cancel).await }
        })
        .await
        {
            Ok(Ok(local)) => local,
            Err(true) => {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    attempted_port: Some(port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            Err(false) => {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::NoResponse,
                    message: "Tailscale verification timed out. Try again or use a pairing link."
                        .into(),
                    attempted_port: Some(port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            Ok(Err(_)) if attempt_cancel.is_cancelled() => {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    attempted_port: Some(port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            Ok(Err(unavail)) => {
                let (error, message) = map_magicdns_local_unavailable(unavail);
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error,
                    message,
                    attempted_port: Some(port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
        };
        let fqdn = match remote::qualify_magicdns_name(&parsed, &local.magic_dns_suffix) {
            Ok(fqdn) => fqdn,
            Err(message) => {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::InvalidInput,
                    message: message.into(),
                    attempted_port: Some(port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
        };
        let resolved = match run_bounded(&attempt_cancel, op_deadline, |step_cancel| {
            let p = provider.clone();
            let fqdn = fqdn.clone();
            async move {
                p.resolve_magicdns_destination(&fqdn, port, &step_cancel)
                    .await
            }
        })
        .await
        {
            Ok(Ok(resolved)) => resolved,
            Err(true) => {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    attempted_port: Some(port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            Err(false) => {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::NoResponse,
                    message:
                        "Resolving that MagicDNS name timed out. Try again or use a pairing link."
                            .into(),
                    attempted_port: Some(port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            Ok(Err(err)) => {
                let (error, message) = map_magicdns_resolve_error(err);
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error,
                    message,
                    attempted_port: Some(port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
        };

        let exact_saved = self
            .find_exact_saved_tailscale_match(&resolved.canonical_dns_name, resolved.port)
            .await;

        let service = self.service().await?;
        let (mut socket, local_addr, peer_addr, _pair_guard) = match self
            .open_magicdns_bound_socket(
                &provider,
                &service,
                &resolved,
                &attempt_cancel,
                op_deadline,
            )
            .await
        {
            Ok(opened) => opened,
            Err((error, message)) => {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error,
                    message,
                    attempted_port: Some(resolved.port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
        };

        let local_ip = canonical_ip(local_addr.ip());
        let peer_ip = canonical_ip(peer_addr.ip());
        if !resolved.local.tailscale_ips.contains(&local_ip)
            || resolved.local.tailscale_ips.contains(&peer_ip)
        {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsPreviewResult::Failed {
                error: remote::MagicDnsErrorKind::ResolutionFailed,
                message: "Connected Tailscale peer did not match the verified MagicDNS target. Use a pairing link instead.".into(),
                attempted_port: Some(resolved.port),
                matching_computer_id: None,
                matching_computer_name: None,
            });
        }

        // Revalidate connected socket endpoints before sending any pairing bytes.
        let reverified = match run_bounded(&attempt_cancel, op_deadline, |step_cancel| {
            let p = provider.clone();
            let local_ref = resolved.local.clone();
            async move {
                p.verify_peer_endpoint(&local_ref, local_addr, peer_addr, &step_cancel)
                    .await
            }
        })
        .await
        {
            Ok(Ok(peer))
                if peer.stable_node_id == resolved.peer.stable_node_id
                    && peer.canonical_dns_name == resolved.canonical_dns_name =>
            {
                peer
            }
            Ok(Ok(_)) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::ResolutionFailed,
                    message: "Connected Tailscale peer did not match the verified MagicDNS target. Use a pairing link instead.".into(),
                    attempted_port: Some(resolved.port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            Err(true) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    attempted_port: Some(resolved.port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            Err(false) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::NoResponse,
                    message: "Verifying the remote Tailscale peer timed out. Try again or use a pairing link.".into(),
                    attempted_port: Some(resolved.port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            Ok(Err(_)) if attempt_cancel.is_cancelled() => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    attempted_port: Some(resolved.port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            Ok(Err(_)) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::TailscaleUnavailable,
                    message:
                        "Could not verify the remote Tailscale peer. Use a pairing link instead."
                            .into(),
                    attempted_port: Some(resolved.port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
        };

        let prologue = runner_core::companion::channel::TailscalePairPrologue {
            operation: runner_core::companion::channel::TailscalePairOp::Preview,
            tailnet_stable_id: resolved.local.scope.tailnet_stable_id.clone(),
            host_node_id: reverified.stable_node_id.clone(),
            client_node_id: resolved.local.scope.self_node_id.clone(),
            owner_user_id: resolved.local.scope.owner_user_id,
        };
        let (preview_client, msg1) =
            match runner_core::companion::channel::TailscalePreviewClient::start(None, &prologue) {
                Ok(pair) => pair,
                Err(_) => {
                    let _ = transport::close_raw_socket(
                        socket,
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(200),
                    )
                    .await;
                    return Ok(remote::MagicDnsPreviewResult::Failed {
                        error: remote::MagicDnsErrorKind::Transport,
                        message: "Could not start MagicDNS preview handshake.".into(),
                        attempted_port: Some(resolved.port),
                        matching_computer_id: None,
                        matching_computer_name: None,
                    });
                }
            };

        let exchange = async {
            route::send(&mut socket, msg1).await?;
            route::read_raw(&mut socket, RouteKind::Tailscale).await
        };
        let exchange_deadline = op_deadline.min(Instant::now() + route::DIRECT_TAILSCALE_TIMEOUT);
        let reply = tokio::select! {
            biased;
            _ = attempt_cancel.cancelled() => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    attempted_port: Some(resolved.port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            res = tokio::time::timeout_at(exchange_deadline, exchange) => match res {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(_)) | Err(_) => {
                    let _ = transport::close_raw_socket(
                        socket,
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(200),
                    )
                    .await;
                    return Ok(remote::MagicDnsPreviewResult::Failed {
                        error: remote::MagicDnsErrorKind::NoResponse,
                        message: "No response from Runner on that Tailscale address. Make sure Tailscale incoming access is turned on and the port matches.".into(),
                        attempted_port: Some(resolved.port),
                        matching_computer_id: None,
                        matching_computer_name: None,
                    });
                }
            }
        };
        // Preview ALWAYS closes the socket immediately with zero writes.
        let _ = transport::close_raw_socket(
            socket,
            CloseCode::Normal,
            Instant::now() + Duration::from_millis(200),
        )
        .await;

        if let Some(reason) =
            runner_core::companion::channel::TailscaleRejectReason::parse_frame(&reply)
        {
            let (error, message, include_saved) = map_magicdns_reject_reason(reason);
            let (matching_computer_id, matching_computer_name) = if include_saved {
                exact_saved.map_or((None, None), |(id, name)| (Some(id), Some(name)))
            } else {
                (None, None)
            };
            return Ok(remote::MagicDnsPreviewResult::Failed {
                error,
                message,
                attempted_port: Some(resolved.port),
                matching_computer_id,
                matching_computer_name,
            });
        }
        if reply.first() == Some(&(runner_core::companion::channel::Kind::Reject as u8)) {
            let (matching_computer_id, matching_computer_name) =
                exact_saved.map_or((None, None), |(id, name)| (Some(id), Some(name)));
            return Ok(remote::MagicDnsPreviewResult::Failed {
                error: remote::MagicDnsErrorKind::HostDeclined,
                message: "This computer isn't accepting MagicDNS name pairing. Turn it on in Remote access settings or use a pairing link.".into(),
                attempted_port: Some(resolved.port),
                matching_computer_id,
                matching_computer_name,
            });
        }

        let preview = match preview_client.finish(&reply) {
            Ok(preview) => preview,
            Err(_) => {
                let (matching_computer_id, matching_computer_name) =
                    exact_saved.map_or((None, None), |(id, name)| (Some(id), Some(name)));
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::HostDeclined,
                    message: "This computer isn't accepting MagicDNS name pairing. Turn it on in Remote access settings or use a pairing link.".into(),
                    attempted_port: Some(resolved.port),
                    matching_computer_id,
                    matching_computer_name,
                });
            }
        };

        let host_fingerprint = remote::fingerprint(&preview.host_public_key);
        if self.0.status.borrow().fingerprint.as_deref() == Some(host_fingerprint.as_str()) {
            return Ok(remote::MagicDnsPreviewResult::Failed {
                error: remote::MagicDnsErrorKind::SelfConnection,
                message: "That's this computer's own Tailscale name.".into(),
                attempted_port: Some(resolved.port),
                matching_computer_id: None,
                matching_computer_name: None,
            });
        }

        // Check ClientKeys by verified full 32-byte host public key.
        let keys = self.keys().await?;
        if let Some(existing) = keys.0.get(&host_fingerprint) {
            if existing.public.as_slice() == preview.host_public_key.as_slice() {
                let computer_name = if !existing.name.trim().is_empty() {
                    existing.name.clone()
                } else {
                    preview.payload.host_name.clone()
                };
                return Ok(remote::MagicDnsPreviewResult::AlreadyPaired {
                    computer_id: host_fingerprint.clone(),
                    computer_name,
                    fingerprint: host_fingerprint,
                    tailscale_address: resolved.canonical_dns_name,
                    port: resolved.port,
                });
            }
            return Ok(remote::MagicDnsPreviewResult::Failed {
                error: remote::MagicDnsErrorKind::HostKeyChanged,
                message: "This computer's identity key does not match the saved pairing. Verify its fingerprint and use a pairing link instead.".into(),
                attempted_port: Some(resolved.port),
                matching_computer_id: None,
                matching_computer_name: None,
            });
        }
        if let Some((existing_fp, existing)) = keys
            .0
            .iter()
            .find(|(_, k)| k.public.as_slice() == preview.host_public_key.as_slice())
        {
            let computer_name = if !existing.name.trim().is_empty() {
                existing.name.clone()
            } else {
                preview.payload.host_name.clone()
            };
            return Ok(remote::MagicDnsPreviewResult::AlreadyPaired {
                computer_id: existing_fp.clone(),
                computer_name,
                fingerprint: host_fingerprint,
                tailscale_address: resolved.canonical_dns_name,
                port: resolved.port,
            });
        }

        let token = {
            use rand::RngCore;
            let mut raw = [0u8; 24];
            rand::rngs::OsRng.fill_bytes(&mut raw);
            runner_core::remote::encode_key(&raw)
        };
        {
            let mut reg = self.0.magicdns.lock().unwrap_or_else(|e| e.into_inner());
            let still_active = !attempt_cancel.is_cancelled()
                && reg
                    .active
                    .get(&caller_id)
                    .is_some_and(|active| active.internal_id == internal_id);
            if !still_active {
                return Ok(remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    attempted_port: Some(resolved.port),
                    matching_computer_id: None,
                    matching_computer_name: None,
                });
            }
            let now = Instant::now();
            reg.prune_expired(now);
            if reg.handles.len() >= MAGICDNS_MAX_HANDLES {
                if let Some(oldest) = reg
                    .handles
                    .iter()
                    .min_by_key(|(_, e)| e.expires_at)
                    .map(|(k, _)| k.clone())
                {
                    reg.handles.remove(&oldest);
                }
            }
            reg.handles.insert(
                token.clone(),
                MagicDnsReviewEntry {
                    caller_id,
                    attempt_id,
                    expires_at: now + MAGICDNS_REVIEW_TTL,
                    canonical_fqdn: resolved.canonical_dns_name.clone(),
                    port: resolved.port,
                    host_name: preview.payload.host_name.clone(),
                    host_platform: preview.payload.platform.clone(),
                    host_runner_version: preview.payload.runner_version.clone(),
                    host_public_key: preview.host_public_key,
                    host_fingerprint: host_fingerprint.clone(),
                    policy_revision: preview.payload.policy_revision,
                    local_scope: resolved.local.scope,
                    peer_stable_node_id: reverified.stable_node_id,
                },
            );
        }

        Ok(remote::MagicDnsPreviewResult::Review {
            review_handle: Secret(token),
            host_name: preview.payload.host_name,
            destination_host: resolved.canonical_dns_name,
            port: resolved.port,
            fingerprint: host_fingerprint,
            platform: preview.payload.platform,
            runner_version: preview.payload.runner_version,
        })
    }

    pub async fn tailscale_confirm(
        &self,
        caller_id: u64,
        review_handle: Secret,
        attempt_id: u64,
    ) -> Result<remote::MagicDnsConfirmResult> {
        #[cfg(test)]
        let post_proof_deadline_notify = self
            .0
            .hooks
            .magicdns_post_proof_deadline_notify
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        #[cfg(not(test))]
        let post_proof_deadline_notify: Option<Arc<tokio::sync::Notify>> = None;
        async fn wait_optional_notify(notify: &Option<Arc<tokio::sync::Notify>>) {
            match notify {
                Some(notify) => notify.notified().await,
                None => std::future::pending().await,
            }
        }
        let started_at = Instant::now();
        let op_deadline = started_at + MAGICDNS_CONFIRM_TOTAL_BUDGET;
        let proof_start_deadline =
            (started_at + MAGICDNS_CONFIRM_PRE_PROOF_BUDGET).min(op_deadline);

        if self.ensure_not_reset_pending().await.is_err() {
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::ResetPending,
                message: "Remote access reset is still completing; try again.".into(),
                safe_to_retry: true,
            });
        }
        if self.is_fenced() {
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::Sleeping,
                message: SLEEPING_ERROR.into(),
                safe_to_retry: true,
            });
        }

        let internal_id = self
            .0
            .next_magicdns_internal_id
            .fetch_add(1, Ordering::Relaxed);
        let attempt_cancel = self.0.cancel.child_token();
        let (review, prev_cancel) = {
            let mut reg = self.0.magicdns.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            reg.prune_expired(now);
            if reg.take_cancelled(caller_id, attempt_id) {
                reg.handles.retain(|_, entry| {
                    !(entry.caller_id == caller_id && entry.attempt_id == attempt_id)
                });
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    safe_to_retry: true,
                });
            }
            // Validate caller, expiry, and matching review `attempt_id` BEFORE consuming the
            // handle so another caller or mismatched attempt cannot delete a live review handle.
            let Some(entry) = reg.handles.get(&review_handle.0) else {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::HandleExpired,
                    message: "This pairing review expired or was already used. Check the MagicDNS name again.".into(),
                    safe_to_retry: true,
                });
            };
            if entry.caller_id != caller_id {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::HandleExpired,
                    message: "This pairing review expired or was already used. Check the MagicDNS name again.".into(),
                    safe_to_retry: true,
                });
            }
            if entry.expires_at <= now {
                reg.handles.remove(&review_handle.0);
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::HandleExpired,
                    message: "This pairing review expired or was already used. Check the MagicDNS name again.".into(),
                    safe_to_retry: true,
                });
            }
            if entry.attempt_id != attempt_id {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::HandleExpired,
                    message: "This pairing review no longer matches the active attempt. Check the MagicDNS name again.".into(),
                    safe_to_retry: true,
                });
            }
            let entry = reg
                .handles
                .remove(&review_handle.0)
                .expect("verified handle");
            let prev = reg.active.insert(
                caller_id,
                ActiveMagicDnsAttempt {
                    attempt_id,
                    internal_id,
                    cancel: attempt_cancel.clone(),
                },
            );
            (entry, prev.map(|e| e.cancel))
        };
        if let Some(prev) = prev_cancel {
            prev.cancel();
        }
        struct ConfirmAttemptGuard {
            client: Client,
            caller_id: u64,
            internal_id: u64,
        }
        impl Drop for ConfirmAttemptGuard {
            fn drop(&mut self) {
                let mut reg = self
                    .client
                    .0
                    .magicdns
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if reg
                    .active
                    .get(&self.caller_id)
                    .is_some_and(|e| e.internal_id == self.internal_id)
                {
                    reg.active.remove(&self.caller_id);
                }
            }
        }
        let _attempt_guard = ConfirmAttemptGuard {
            client: self.clone(),
            caller_id,
            internal_id,
        };

        let pairing_guard = tokio::select! {
            biased;
            _ = attempt_cancel.cancelled() => {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    safe_to_retry: true,
                });
            }
            _ = tokio::time::sleep_until(proof_start_deadline) => {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::NoResponse,
                    message: "Another pairing operation took too long. You can try again safely.".into(),
                    safe_to_retry: true,
                });
            }
            guard = self.0.pairing.clone().lock_owned() => guard,
        };

        if self.ensure_not_reset_pending().await.is_err() {
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::ResetPending,
                message: "Remote access reset is still completing; try again.".into(),
                safe_to_retry: true,
            });
        }
        if self.is_fenced() {
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::Sleeping,
                message: SLEEPING_ERROR.into(),
                safe_to_retry: true,
            });
        }

        if self.keys().await?.0.contains_key(&review.host_fingerprint) {
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::AlreadyPaired,
                message: "This computer is already paired.".into(),
                safe_to_retry: true,
            });
        }
        if let Some(route) = self
            .0
            .routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&review.host_fingerprint)
        {
            if !route.cancel.is_cancelled() {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::AlreadyPaired,
                    message: "A channel to this computer is already open.".into(),
                    safe_to_retry: true,
                });
            }
        }

        let client_key =
            remote::HostKey::generate().map_err(|_| "Could not generate a client key")?;
        let attempted_fingerprint = remote::fingerprint(&client_key.public);

        let provider = self.tailscale_provider();
        let local = match run_bounded(&attempt_cancel, proof_start_deadline, |step_cancel| {
            let p = provider.clone();
            async move { p.probe_local_identity(&step_cancel).await }
        })
        .await
        {
            Ok(Ok(local)) => local,
            Err(true) => {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    safe_to_retry: true,
                });
            }
            Err(false) => {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::NoResponse,
                    message: "Confirmation timed out before sending credentials. You can try again safely.".into(),
                    safe_to_retry: true,
                });
            }
            Ok(Err(_)) if attempt_cancel.is_cancelled() => {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    safe_to_retry: true,
                });
            }
            Ok(Err(unavail)) => {
                let (error, message) = map_magicdns_local_unavailable(unavail);
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error,
                    message,
                    safe_to_retry: true,
                });
            }
        };
        if local.scope.compare_to_grant(&review.local_scope)
            != super::tailscale::ScopeComparison::Matches
        {
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::PolicyChanged,
                message:
                    "Your Tailscale account or profile changed. Check the MagicDNS name again."
                        .into(),
                safe_to_retry: true,
            });
        }
        let resolved = match run_bounded(&attempt_cancel, proof_start_deadline, |step_cancel| {
            let p = provider.clone();
            let fqdn = review.canonical_fqdn.clone();
            let port = review.port;
            async move {
                p.resolve_magicdns_destination(&fqdn, port, &step_cancel)
                    .await
            }
        })
        .await
        {
            Ok(Ok(resolved)) => resolved,
            Err(true) => {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    safe_to_retry: true,
                });
            }
            Err(false) => {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::NoResponse,
                    message: "Confirmation timed out before sending credentials. You can try again safely.".into(),
                    safe_to_retry: true,
                });
            }
            Ok(Err(err)) => {
                let (error, message) = map_magicdns_resolve_error(err);
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error,
                    message,
                    safe_to_retry: true,
                });
            }
        };
        // Revalidate the SECOND local probe inside `resolve_magicdns_destination` against the
        // reviewed scope (including `profile_id` and `control_authority`, which are absent from
        // the Noise prologue).
        if resolved.local.scope.compare_to_grant(&review.local_scope)
            != super::tailscale::ScopeComparison::Matches
        {
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::PolicyChanged,
                message:
                    "Your Tailscale account or profile changed. Check the MagicDNS name again."
                        .into(),
                safe_to_retry: true,
            });
        }
        if resolved.canonical_dns_name != review.canonical_fqdn
            || resolved.peer.stable_node_id != review.peer_stable_node_id
        {
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::HostKeyChanged,
                message: "That MagicDNS name now resolves to a different Tailscale device. Review the computer again before pairing.".into(),
                safe_to_retry: true,
            });
        }

        let wake_res = tokio::select! {
            biased;
            _ = attempt_cancel.cancelled() => Err(remote::MagicDnsErrorKind::Cancelled),
            _ = tokio::time::sleep_until(proof_start_deadline) => Err(remote::MagicDnsErrorKind::NoResponse),
            res = self.wait_for_wake_release() => res.map_err(|_| remote::MagicDnsErrorKind::Sleeping),
        };
        if let Err(error) = wake_res {
            let message = match error {
                remote::MagicDnsErrorKind::Cancelled => "Pairing cancelled.".into(),
                remote::MagicDnsErrorKind::Sleeping => SLEEPING_ERROR.into(),
                _ => "Confirmation timed out before sending credentials. You can try again safely."
                    .into(),
            };
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error,
                message,
                safe_to_retry: true,
            });
        }
        let service = self.service().await?;
        let (mut socket, local_addr, peer_addr, mut pair_guard) = match self
            .open_magicdns_bound_socket(
                &provider,
                &service,
                &resolved,
                &attempt_cancel,
                proof_start_deadline,
            )
            .await
        {
            Ok(opened) => opened,
            Err((error, message)) => {
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error,
                    message,
                    safe_to_retry: true,
                });
            }
        };
        let pair_start_sleep_gen = pair_guard.start_sleep_gen;

        let local_ip = canonical_ip(local_addr.ip());
        let peer_ip = canonical_ip(peer_addr.ip());
        if !resolved.local.tailscale_ips.contains(&local_ip)
            || resolved.local.tailscale_ips.contains(&peer_ip)
        {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::HostKeyChanged,
                message: "Connected Tailscale peer did not match the reviewed computer. Review again before pairing.".into(),
                safe_to_retry: true,
            });
        }

        // Revalidate connected socket endpoints before starting Noise XX Confirm.
        match run_bounded(&attempt_cancel, proof_start_deadline, |step_cancel| {
            let p = provider.clone();
            let local_ref = resolved.local.clone();
            async move {
                p.verify_peer_endpoint(&local_ref, local_addr, peer_addr, &step_cancel)
                    .await
            }
        })
        .await
        {
            Ok(Ok(peer))
                if peer.stable_node_id == review.peer_stable_node_id
                    && peer.canonical_dns_name == review.canonical_fqdn => {}
            Err(true) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    safe_to_retry: true,
                });
            }
            Err(false) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::NoResponse,
                    message: "Confirmation timed out before sending credentials. You can try again safely.".into(),
                    safe_to_retry: true,
                });
            }
            _ => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: if attempt_cancel.is_cancelled() {
                        remote::MagicDnsErrorKind::Cancelled
                    } else {
                        remote::MagicDnsErrorKind::HostKeyChanged
                    },
                    message: if attempt_cancel.is_cancelled() {
                        "Pairing cancelled.".into()
                    } else {
                        "Connected Tailscale peer did not match the reviewed computer. Review again before pairing.".into()
                    },
                    safe_to_retry: true,
                });
            }
        }

        let prologue = runner_core::companion::channel::TailscalePairPrologue {
            operation: runner_core::companion::channel::TailscalePairOp::Confirm,
            tailnet_stable_id: resolved.local.scope.tailnet_stable_id.clone(),
            host_node_id: review.peer_stable_node_id.clone(),
            client_node_id: resolved.local.scope.self_node_id.clone(),
            owner_user_id: resolved.local.scope.owner_user_id,
        };
        let (confirm_client, msg1) =
            match runner_core::companion::channel::TailscaleConfirmClient::start(
                runner_core::companion::channel::NoiseKeys {
                    private: &client_key.private,
                    fixed_ephemeral: None,
                },
                &prologue,
                review.host_public_key,
                review.policy_revision.clone(),
            ) {
                Ok(pair) => pair,
                Err(_) => {
                    let _ = transport::close_raw_socket(
                        socket,
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(200),
                    )
                    .await;
                    return Ok(remote::MagicDnsConfirmResult::Failed {
                        error: remote::MagicDnsErrorKind::Transport,
                        message: "Could not start MagicDNS confirmation handshake.".into(),
                        safe_to_retry: true,
                    });
                }
            };

        let client_name = {
            let host = remote::HostInfo::current().hostname;
            if host.trim().is_empty() {
                "Runner".into()
            } else {
                host
            }
        };
        let label = pairing_label(&client_name);

        let msg2_deadline =
            proof_start_deadline.min(Instant::now() + route::DIRECT_TAILSCALE_TIMEOUT);
        let msg2 = tokio::select! {
            biased;
            _ = attempt_cancel.cancelled() => {
                let _ = transport::close_raw_socket(socket, CloseCode::Normal, Instant::now() + Duration::from_millis(200)).await;
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    message: "Pairing cancelled.".into(),
                    safe_to_retry: true,
                });
            }
            res = tokio::time::timeout_at(msg2_deadline, async {
                route::send(&mut socket, msg1).await?;
                route::read_raw(&mut socket, RouteKind::Tailscale).await
            }) => match res {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(_)) | Err(_) => {
                    let _ = transport::close_raw_socket(socket, CloseCode::Normal, Instant::now() + Duration::from_millis(200)).await;
                    return Ok(remote::MagicDnsConfirmResult::Failed {
                        error: remote::MagicDnsErrorKind::NoResponse,
                        message: "Lost connection before pairing could finish. You can try again safely.".into(),
                        safe_to_retry: true,
                    });
                }
            }
        };

        if let Some(reason) =
            runner_core::companion::channel::TailscaleRejectReason::parse_frame(&msg2)
        {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            let (error, message, _) = map_magicdns_reject_reason(reason);
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error,
                message,
                safe_to_retry: true,
            });
        }
        if msg2.first() == Some(&(runner_core::companion::channel::Kind::Reject as u8)) {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::HostDeclined,
                message:
                    "This computer declined MagicDNS name pairing. Use a pairing link instead."
                        .into(),
                safe_to_retry: true,
            });
        }

        let (transport, msg3, confirmed_host_name, handshake_context) = match confirm_client
            .finish(&msg2, label)
        {
            Ok(done) => done,
            Err(runner_core::companion::channel::TailscaleConfirmError::HostKeyMismatch) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsConfirmResult::Failed {
                        error: remote::MagicDnsErrorKind::HostKeyChanged,
                        message: "This computer's identity key changed since you reviewed it. Check the computer again before pairing.".into(),
                        safe_to_retry: true,
                    });
            }
            Err(runner_core::companion::channel::TailscaleConfirmError::PolicyChanged) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsConfirmResult::Failed {
                        error: remote::MagicDnsErrorKind::PolicyChanged,
                        message: "The host's Tailscale pairing state changed. Review the computer again to pair.".into(),
                        safe_to_retry: true,
                    });
            }
            Err(runner_core::companion::channel::TailscaleConfirmError::BadHandshake) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(remote::MagicDnsConfirmResult::Failed {
                        error: remote::MagicDnsErrorKind::HostDeclined,
                        message: "Could not verify the remote computer during confirmation. Use a pairing link instead.".into(),
                        safe_to_retry: true,
                    });
            }
        };

        // Send Noise XX message 3. Even if disconnected after msg 3 (before proof transmission),
        // the host cannot commit trust until it verifies our encrypted installation proof.
        let send_msg3_res = tokio::select! {
            biased;
            _ = attempt_cancel.cancelled() => Err(true),
            res = tokio::time::timeout_at(proof_start_deadline, route::send(&mut socket, msg3)) => {
                match res {
                    Ok(Ok(())) => Ok(()),
                    _ => Err(false),
                }
            }
        };
        if let Err(cancelled) = send_msg3_res {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: if cancelled {
                    remote::MagicDnsErrorKind::Cancelled
                } else {
                    remote::MagicDnsErrorKind::NoResponse
                },
                message: if cancelled {
                    "Pairing cancelled.".into()
                } else {
                    "Connection closed before confirmation started. You can try again safely."
                        .into()
                },
                safe_to_retry: true,
            });
        }

        #[cfg(test)]
        if self
            .0
            .hooks
            .magicdns_after_msg3_drop
            .swap(false, Ordering::AcqRel)
        {
            drop(socket);
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::NoResponse,
                message: "Connection closed before installation proof was sent. You can try again safely.".into(),
                safe_to_retry: true,
            });
        }

        let remaining_id_budget = proof_start_deadline.saturating_duration_since(Instant::now());
        if remaining_id_budget.is_zero() {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::NoResponse,
                message:
                    "Confirmation timed out before sending credentials. You can try again safely."
                        .into(),
                safe_to_retry: true,
            });
        }
        let Some((install_key, install_gen)) = self
            .request_installation_identity(
                route::INSTALLATION_PROOF_IDENTITY_TIMEOUT.min(remaining_id_budget),
                &attempt_cancel,
            )
            .await
        else {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: if attempt_cancel.is_cancelled() {
                    remote::MagicDnsErrorKind::Cancelled
                } else {
                    remote::MagicDnsErrorKind::TailscaleUnavailable
                },
                message: if attempt_cancel.is_cancelled() {
                    "Pairing cancelled.".into()
                } else {
                    "This computer's installation identity is unavailable right now. Try again or use a pairing link.".into()
                },
                safe_to_retry: true,
            });
        };

        let (proof_initiator, proof_bytes) =
            match runner_core::companion::channel::InstallationProofInitiator::start(
                runner_core::companion::channel::NoiseKeys {
                    private: &install_key.private,
                    fixed_ephemeral: None,
                },
                &handshake_context,
            ) {
                Ok(pair) => pair,
                Err(_) => {
                    let _ = transport::close_raw_socket(
                        socket,
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(200),
                    )
                    .await;
                    return Ok(remote::MagicDnsConfirmResult::Failed {
                        error: remote::MagicDnsErrorKind::Transport,
                        message:
                            "Could not construct installation proof. You can try again safely."
                                .into(),
                        safe_to_retry: true,
                    });
                }
            };

        let mut records = runner_core::companion::channel::Records::new(transport);
        if records
            .queue(
                runner_core::companion::channel::encode_pre_hello_proof_request(&proof_bytes)
                    .to_vec(),
            )
            .is_err()
        {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::Transport,
                message: "Could not encode installation proof. You can try again safely.".into(),
                safe_to_retry: true,
            });
        }

        let interrupted_host_name = if !confirmed_host_name.trim().is_empty() {
            confirmed_host_name.clone()
        } else {
            review.host_name.clone()
        };
        let make_interrupted =
            |local_save_failed: bool, message: String| remote::MagicDnsConfirmResult::Interrupted {
                message,
                attempted_fingerprint: attempted_fingerprint.clone(),
                host_name: interrupted_host_name.clone(),
                destination_host: review.canonical_fqdn.clone(),
                port: review.port,
                local_save_failed,
            };

        #[cfg(test)]
        let proof_start_deadline = {
            let gate = self
                .0
                .hooks
                .magicdns_before_proof_flush_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
            if self
                .0
                .hooks
                .magicdns_expire_pre_proof_deadline
                .swap(false, Ordering::AcqRel)
            {
                Instant::now()
            } else {
                proof_start_deadline
            }
        };

        // Last safe abort checks BEFORE transmitting proof bytes. Once `route::flush` begins,
        // the host may receive proof and commit, so never start proof after cancellation,
        // installation identity rotation, or the pre-proof deadline.
        if attempt_cancel.is_cancelled() {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::Cancelled,
                message: "Pairing cancelled.".into(),
                safe_to_retry: true,
            });
        }
        if !self.is_installation_identity_current(install_gen) {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::ResetPending,
                message:
                    "This computer's remote identity changed before confirmation started. Try again."
                        .into(),
                safe_to_retry: true,
            });
        }
        if Instant::now() >= proof_start_deadline {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::NoResponse,
                message:
                    "Confirmation timed out before sending credentials. You can try again safely."
                        .into(),
                safe_to_retry: true,
            });
        }

        // === PROOF TRANSMISSION BOUNDARY ===
        // Once proof bytes begin transmitting, only a verified encrypted pre-commit rejection
        // from the host can rule out a host-side save. Any disconnect, timeout, cancel, or
        // local save failure must surface `Interrupted` with the exact incoming key fingerprint.
        let flush_deadline = op_deadline.min(Instant::now() + route::DIRECT_TAILSCALE_TIMEOUT);
        let flush_res = tokio::select! {
            biased;
            _ = attempt_cancel.cancelled() => Err(()),
            res = tokio::time::timeout_at(flush_deadline, route::flush(&mut socket, &mut records)) => {
                match res {
                    Ok(Ok(())) => Ok(()),
                    _ => Err(()),
                }
            }
        };
        if flush_res.is_err() {
            let _ = transport::close_raw_socket(
                socket,
                CloseCode::Normal,
                Instant::now() + Duration::from_millis(200),
            )
            .await;
            return Ok(make_interrupted(
                false,
                "Confirmation was interrupted while sending proof. Check the remote computer before trying again.".into(),
            ));
        }

        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .magicdns_after_proof_sent_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
            if self
                .0
                .hooks
                .magicdns_drop_after_proof_sent
                .swap(false, Ordering::AcqRel)
            {
                drop(socket);
                return Ok(make_interrupted(
                    false,
                    "Confirmation reply was lost after proof was sent. Check the remote computer before trying again.".into(),
                ));
            }
        }

        enum PreHelloOutcome {
            ProofReply(Vec<u8>),
            Rejected(runner_core::companion::channel::TailscaleRejectReason),
            Interrupted,
        }
        let proof_reply_deadline = op_deadline
            .checked_sub(MAGICDNS_CONFIRM_PROOF_REPLY_MARGIN)
            .unwrap_or(op_deadline)
            .min(Instant::now() + route::INSTALLATION_PROOF_REPLY_TIMEOUT);
        let pre_hello = loop {
            let raw_frame = tokio::select! {
                biased;
                _ = attempt_cancel.cancelled() => break PreHelloOutcome::Interrupted,
                _ = wait_optional_notify(&post_proof_deadline_notify) => {
                    break PreHelloOutcome::Interrupted;
                }
                res = tokio::time::timeout_at(
                    proof_reply_deadline,
                    route::read_raw(&mut socket, RouteKind::Tailscale),
                ) => match res {
                    Ok(Ok(bytes)) => bytes,
                    Ok(Err(_)) | Err(_) => break PreHelloOutcome::Interrupted,
                }
            };
            let plain = match records.receive(&raw_frame) {
                Ok(Some(plain)) => plain,
                Ok(None) => continue,
                Err(_) => break PreHelloOutcome::Interrupted,
            };
            if let Some(reason) = runner_core::companion::channel::decode_pre_hello_reject(&plain) {
                break PreHelloOutcome::Rejected(reason);
            }
            if let Ok(reply_bytes) =
                runner_core::companion::channel::decode_pre_hello_proof_reply(&plain)
            {
                break PreHelloOutcome::ProofReply(reply_bytes.to_vec());
            }
            break PreHelloOutcome::Interrupted;
        };

        match pre_hello {
            PreHelloOutcome::Rejected(reason) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                let (error, message, _) = map_magicdns_reject_reason(reason);
                return Ok(remote::MagicDnsConfirmResult::Failed {
                    error,
                    message,
                    safe_to_retry: true,
                });
            }
            PreHelloOutcome::Interrupted => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(make_interrupted(
                    false,
                    "Confirmation was interrupted after sending proof. Check the remote computer before trying again.".into(),
                ));
            }
            PreHelloOutcome::ProofReply(reply_bytes) => {
                if proof_initiator.finish(&reply_bytes).is_err()
                    || !self.is_installation_identity_current(install_gen)
                {
                    let _ = transport::close_raw_socket(
                        socket,
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(200),
                    )
                    .await;
                    return Ok(make_interrupted(
                        false,
                        "Could not verify the host's confirmation reply after proof was sent. Check the remote computer before trying again.".into(),
                    ));
                }
                records.handled();
            }
        }

        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .magicdns_before_welcome_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
        }

        // Continue directly through `Hello` and `Welcome` on the SAME `Records` transport,
        // honoring cancellation and the overall RPC deadline with `Interrupted`.
        let welcome_deadline = op_deadline
            .checked_sub(MAGICDNS_CONFIRM_WELCOME_MARGIN)
            .unwrap_or(op_deadline)
            .min(Instant::now() + route::DIRECT_TAILSCALE_TIMEOUT);
        let welcome = tokio::select! {
            biased;
            _ = attempt_cancel.cancelled() => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(make_interrupted(
                    false,
                    "Confirmation was cancelled after the remote computer accepted pairing. Check the remote computer before trying again.".into(),
                ));
            }
            _ = wait_optional_notify(&post_proof_deadline_notify) => {
                let _ = transport::close_raw_socket(
                    socket,
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(200),
                )
                .await;
                return Ok(make_interrupted(
                    false,
                    "The remote computer accepted pairing, but the connection dropped before finishing setup. Check the remote computer before trying again.".into(),
                ));
            }
            res = tokio::time::timeout_at(
                welcome_deadline,
                route::welcome(&mut socket, &mut records, RouteKind::Tailscale),
            ) => match res {
                Ok(Ok(w)) => w,
                Ok(Err(_)) | Err(_) => {
                    let _ = transport::close_raw_socket(
                        socket,
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(200),
                    )
                    .await;
                    return Ok(make_interrupted(
                        false,
                        "The remote computer accepted pairing, but the connection dropped before finishing setup. Check the remote computer before trying again.".into(),
                    ));
                }
            }
        };

        self.record_route_usage(RouteKind::Tailscale);
        let paired_at = self.0.clock.now();
        let paired_at_rfc3339 = paired_at.to_rfc3339();
        let name = if !welcome.name.trim().is_empty() {
            welcome.name.clone()
        } else if !interrupted_host_name.trim().is_empty() {
            interrupted_host_name.clone()
        } else {
            review.host_fingerprint.clone()
        };
        let tailscale_endpoint = DirectEndpoint {
            address: review.canonical_fqdn.clone(),
            port: review.port,
        };
        let info = remote::HostInfo {
            hostname: name.clone(),
            platform: if !welcome.platform.trim().is_empty() {
                welcome.platform.clone()
            } else {
                review.host_platform.clone()
            },
            arch: String::new(),
            os_version: String::new(),
            runner_version: if !welcome.runner_version.trim().is_empty() {
                welcome.runner_version.clone()
            } else {
                review.host_runner_version.clone()
            },
        };
        let computer = Computer {
            id: review.host_fingerprint.clone(),
            relay_host_id: None,
            relay_host_aliases: Vec::new(),
            name: name.clone(),
            info,
            fingerprint: review.host_fingerprint.clone(),
            online: true,
            connected_at: Some(paired_at_rfc3339.clone()),
            last_seen_at: Some(paired_at_rfc3339.clone()),
            paired_at: Some(paired_at_rfc3339),
            is_self: false,
            paired: true,
            relay_configured: false,
            available_routes: vec![RouteKind::Tailscale],
            active_route: Some(RouteKind::Tailscale),
            active_rtt_ms: None,
            lan_auto_learned: None,
            tailscale_auto_learned: None,
            lan_diagnostic: None,
            tailscale_diagnostic: None,
            lan_endpoint: None,
            tailscale_endpoint: Some(tailscale_endpoint.clone()),
            route_pinned: false,
            route_override: None,
        };

        let (mut writer, incoming) = route::Writer::new(socket);
        let close_handle = writer.close_handle();
        let entry = pair_guard.entry.clone();
        let trigger_target = {
            let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            state.close_handle = Some(close_handle.clone());
            let snap = *self.0.power_rx.borrow();
            state
                .sleep_requested
                .filter(|(req_gen, _)| *req_gen > pair_start_sleep_gen)
                .or_else(|| {
                    (snap.sleeping || snap.last_sleep_gen > pair_start_sleep_gen)
                        .then(|| (snap.last_sleep_gen, snap.close_deadline()))
                })
        };
        if let Some((sleep_gen, deadline)) = trigger_target {
            let entry_for_done = entry.clone();
            close_handle.trigger_close(
                Some(sleep_gen),
                CloseCode::Away,
                deadline,
                Some(Box::new(move |outcome| {
                    let latest = {
                        let mut state = entry_for_done
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let latest = state
                            .sleep_requested
                            .map_or(sleep_gen, |(req_gen, _)| req_gen.max(sleep_gen));
                        state.close_outcome = Some((latest, Some(outcome)));
                        state.transport_closed = true;
                        state.close_handle = None;
                        latest
                    };
                    advance_parked(&entry_for_done.parked_tx, latest);
                })),
            );
        }

        // Save ONLY the verified canonical Tailscale endpoint and host key pin inside an owned
        // task that holds `pairing_guard` through cache reconciliation even if the caller times
        // out, cancels, or disconnects while the key store / disk write is still running.
        let (save_tx, mut save_rx) =
            tokio::sync::oneshot::channel::<(Result<()>, tokio::sync::OwnedMutexGuard<()>)>();
        let save_client = self.clone();
        let save_computer = computer.clone();
        let save_key = ClientKey {
            private: Secret(remote::encode_key(&client_key.private)),
            public: review.host_public_key.to_vec(),
            name,
            paired_at,
        };
        tokio::spawn(async move {
            let res = save_client.save_paired(&save_computer, "", save_key).await;
            let _ = save_tx.send((res, pairing_guard));
        });
        let save_outcome = tokio::select! {
            biased;
            _ = attempt_cancel.cancelled() => Err(None),
            _ = wait_optional_notify(&post_proof_deadline_notify) => Err(None),
            _ = tokio::time::sleep_until(op_deadline) => Err(None),
            res = &mut save_rx => match res {
                Ok((Ok(()), guard)) => Ok(guard),
                Ok((Err(err), _guard)) => Err(Some(err)),
                Err(_) => Err(None),
            }
        };
        let _pairing_guard = match save_outcome {
            Ok(guard) => guard,
            Err(detail) => {
                let _ = writer
                    .close(
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(200),
                    )
                    .await;
                let message = match detail {
                    Some(err) => format!(
                        "The remote computer accepted pairing, but this computer could not save it ({err}). Check the remote computer before trying again."
                    ),
                    None => "The remote computer accepted pairing, but saving it locally did not finish in time. Check both computers before trying again.".into(),
                };
                return Ok(make_interrupted(true, message));
            }
        };

        let dispose_deadline = {
            let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
            let mut active = self
                .0
                .active_pairs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            let snap = *self.0.power_rx.borrow();
            let released = *self.0.wake_released_rx.borrow();
            let can_install = !snap.sleeping
                && released >= snap.generation
                && snap.last_sleep_gen == pair_start_sleep_gen
                && !state.transport_closed
                && state
                    .sleep_requested
                    .is_none_or(|(req_gen, _)| req_gen <= pair_start_sleep_gen)
                && !close_handle.is_sleep_closed();
            if can_install {
                let handle = route::spawn(
                    self.clone(),
                    computer.clone(),
                    None,
                    Some(route::InitialRoute {
                        target: DialTarget::Tailscale(tailscale_endpoint),
                        route: RouteKind::Tailscale,
                        writer,
                        incoming,
                        records,
                        handshake_context,
                        welcome,
                        http_generation: None,
                        admitted_sleep_gen: pair_start_sleep_gen,
                        relay_context: None,
                        pending_higher: None,
                        installation_proof_completed: true,
                    }),
                    None,
                    None,
                );
                routes.insert(handle.fingerprint.clone(), handle);
                drop(state);
                active.entries.remove(&pair_guard.pair_id);
                pair_guard.disarmed = true;
                return Ok(remote::MagicDnsConfirmResult::Paired {
                    computer: Box::new(computer),
                });
            }
            let deadline = state
                .sleep_requested
                .filter(|(req_gen, _)| *req_gen > pair_start_sleep_gen)
                .map_or_else(|| snap.close_deadline(), |(_, d)| d);
            (snap.last_sleep_gen, deadline)
        };

        let close_outcome = writer.close(CloseCode::Away, dispose_deadline.1).await;
        drop((writer, incoming));
        let latest = {
            let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            state.transport_closed = true;
            state.close_handle = None;
            let latest = state
                .sleep_requested
                .map_or(dispose_deadline.0, |(req_gen, _)| {
                    req_gen.max(dispose_deadline.0)
                });
            state.close_outcome = Some((latest, Some(close_outcome)));
            latest
        };
        advance_parked(&entry.parked_tx, latest);
        Ok(remote::MagicDnsConfirmResult::Paired {
            computer: Box::new(computer),
        })
    }

    async fn open_magicdns_bound_socket(
        &self,
        provider: &Arc<dyn super::tailscale::TailscaleProvider>,
        service: &Arc<dyn Service>,
        resolved: &super::tailscale::ResolvedTailscaleTarget,
        attempt_cancel: &CancellationToken,
        deadline: Instant,
    ) -> std::result::Result<
        (
            transport::Socket,
            std::net::SocketAddr,
            std::net::SocketAddr,
            MagicDnsPairGuard,
        ),
        (remote::MagicDnsErrorKind, String),
    > {
        if Instant::now() >= deadline {
            return Err((
                remote::MagicDnsErrorKind::NoResponse,
                "Connection timed out before reaching the remote computer. You can try again safely.".into(),
            ));
        }
        let pair_id = self.0.next_pair_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (parked_tx, _) = watch::channel(0u64);
        let pair_cancel = self.0.cancel.child_token();
        let entry = Arc::new(PairEntry {
            state: StdMutex::new(PairState {
                close_handle: None,
                transport_closed: false,
                sleep_requested: None,
                close_outcome: None,
                snapshotted_gen: None,
            }),
            parked_tx: Arc::new(parked_tx),
            cancel: pair_cancel.clone(),
        });
        let start_sleep_gen = {
            let mut active = self
                .0
                .active_pairs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let snap = *self.0.power_rx.borrow();
            if snap.sleeping || *self.0.wake_released_rx.borrow() < snap.generation {
                return Err((remote::MagicDnsErrorKind::Sleeping, SLEEPING_ERROR.into()));
            }
            active.entries.insert(pair_id, entry.clone());
            snap.last_sleep_gen
        };
        let pair_guard = MagicDnsPairGuard {
            client: self.clone(),
            pair_id,
            entry: entry.clone(),
            start_sleep_gen,
            disarmed: false,
        };

        let host_header = format!("{}:{}", resolved.canonical_dns_name, resolved.port);
        let mut power_rx = self.subscribe_power();
        let mut tunnel_proof_errors: Vec<super::tailscale::TunnelProofError> = Vec::new();
        let mut unverified_connected = false;
        let mut last_dial_error: Option<String> = None;

        for target_addr in &resolved.addresses {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let local_ip = resolved
                .local
                .tailscale_ips
                .iter()
                .copied()
                .find(|ip| ip.is_ipv6() == target_addr.is_ipv6());
            let Some(local_ip) = local_ip else {
                continue;
            };
            let binding = match provider.verify_tunnel_for_ip(local_ip) {
                Ok(binding) => binding,
                Err(err) => {
                    tunnel_proof_errors.push(err);
                    continue;
                }
            };
            let dial_timeout = route::DIRECT_TAILSCALE_TIMEOUT.min(remaining);
            let open_fut =
                service.open_direct_bound(*target_addr, &binding, &host_header, dial_timeout);
            tokio::pin!(open_fut);
            let outcome = loop {
                let snap = *power_rx.borrow_and_update();
                if snap.sleeping
                    || snap.last_sleep_gen > start_sleep_gen
                    || *self.0.wake_released_rx.borrow() < snap.generation
                {
                    let park_gen = if snap.sleeping {
                        snap.generation
                    } else {
                        snap.last_sleep_gen
                    };
                    {
                        let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                        state.close_outcome = Some((park_gen, None));
                        state.transport_closed = true;
                    }
                    advance_parked(&entry.parked_tx, park_gen);
                    return Err((remote::MagicDnsErrorKind::Sleeping, SLEEPING_ERROR.into()));
                }
                tokio::select! {
                    biased;
                    _ = attempt_cancel.cancelled() => {
                        return Err((
                            remote::MagicDnsErrorKind::Cancelled,
                            "Pairing cancelled.".into(),
                        ));
                    }
                    _ = pair_cancel.cancelled() => {
                        return Err((
                            remote::MagicDnsErrorKind::Cancelled,
                            "Pairing cancelled.".into(),
                        ));
                    }
                    _ = tokio::time::sleep_until(deadline) => {
                        return Err((
                            remote::MagicDnsErrorKind::NoResponse,
                            "Connection timed out before reaching the remote computer. You can try again safely.".into(),
                        ));
                    }
                    _ = wait_for_power_change(&mut power_rx) => {}
                    res = &mut open_fut => break res,
                }
            };
            match outcome {
                Ok(conn) => {
                    if !conn.tunnel_verified {
                        let _ = transport::close_raw_socket(
                            conn.stream,
                            CloseCode::Normal,
                            Instant::now() + Duration::from_millis(200),
                        )
                        .await;
                        unverified_connected = true;
                        continue;
                    }
                    return Ok((conn.stream, conn.local_addr, conn.peer_addr, pair_guard));
                }
                Err(failure) => {
                    last_dial_error = Some(failure.message);
                }
            }
        }

        if last_dial_error.is_none() && (!tunnel_proof_errors.is_empty() || unverified_connected) {
            return match super::tailscale::classify_client_tunnel_proof_errors(
                &tunnel_proof_errors,
                unverified_connected,
            ) {
                super::tailscale::TailscaleIdentityUnavailable::IpForwardingEnabled => Err((
                    remote::MagicDnsErrorKind::IpForwardingEnabled,
                    "IP forwarding is enabled on this computer, so macOS cannot verify exclusive Tailscale tunnel binding for pairing by name. Make sure the other computer has Tailscale enabled and use a fresh pairing link instead.".into(),
                )),
                _ => Err((
                    remote::MagicDnsErrorKind::TunnelVerificationUnavailable,
                    "Runner could not verify exclusive Tailscale tunnel binding on this computer. Make sure the other computer has Tailscale enabled and use a fresh pairing link instead.".into(),
                )),
            };
        }
        Err((
            remote::MagicDnsErrorKind::NoResponse,
            "No response from Runner on that Tailscale address. Make sure Tailscale incoming access is turned on and the port matches.".into(),
        ))
    }
    pub async fn attach(&self, terminal: RemoteTerminal) -> Result<TerminalAttachment> {
        let route = self.route(&terminal.computer).await?;
        let target = terminal.session.clone();
        let (reply, receive) = oneshot::channel();
        route.send(route::Command::Attach(terminal, reply)).await?;
        let result = match tokio::time::timeout(Duration::from_secs(35), receive).await {
            Ok(reply) => reply.map_err(|_| route.failure())?,
            Err(_) => Err("Remote terminal attach timed out".into()),
        };
        if result.is_err() {
            tokio::spawn(async move {
                let _ = route.send(route::Command::Detach(target, 0)).await;
            });
        }
        result
    }
    pub async fn input(&self, computer: String, session: String, bytes: Vec<u8>) -> Result<()> {
        #[cfg(test)]
        {
            let gate = self
                .0
                .hooks
                .remote_input_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
        }
        // Input uses an existing ready route only. Opening or reconnecting must never queue keystrokes.
        let (route, generation) = {
            let route = self
                .active_route(&computer)
                .ok_or("Remote computer is disconnected; input was discarded.")?;
            let generation = route.generation();
            if !route.ready.load(std::sync::atomic::Ordering::Acquire) {
                return Err("Remote computer is reconnecting; input was discarded.".into());
            }
            (route, generation)
        };
        route.input(generation, session, bytes).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn queue_viewport(
        &self,
        computer: String,
        target: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> Result<()> {
        let route = self
            .active_route(&computer)
            .filter(|r| r.ready.load(std::sync::atomic::Ordering::Acquire))
            .ok_or("Remote computer is reconnecting; viewport was discarded.")?;
        route.viewport(target, cols, rows, cell_width, cell_height);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn viewport(
        &self,
        computer: String,
        session: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        take: bool,
    ) -> Result<()> {
        let route = self.route(&computer).await?;
        let (cell_width, cell_height) = wire_cell_size(cell_width, cell_height);
        route
            .request(move |id| {
                let viewport = c::ViewportRequest {
                    id,
                    session,
                    cols,
                    rows,
                    cell_width,
                    cell_height,
                };
                if take {
                    c::ClientMessage::TakeControl(viewport)
                } else {
                    c::ClientMessage::Viewport(viewport)
                }
            })
            .await
            .map(|_| ())
            .map_err(|(_, error)| error.message)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn claim_control(
        &self,
        computer: String,
        session: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> Result<()> {
        let route = self.route(&computer).await?;
        let (reply, receive) = oneshot::channel();
        let timeout = Duration::from_secs(30);
        route
            .send(route::Command::Claim {
                session,
                cols,
                rows,
                cell_width,
                cell_height,
                reply,
            })
            .await?;
        tokio::time::timeout(timeout + Duration::from_secs(5), receive)
            .await
            .map_err(|_| "Remote request timed out")?
            .map_err(|_| route.failure())?
            .map(|_| ())
            .map_err(|error| error.message)
    }
}
fn has_enabled_direct_route(computer: &Computer) -> bool {
    if computer.is_turned_off() {
        return false;
    }
    let disabled = computer
        .route_override
        .as_ref()
        .map(|p| p.disabled.as_slice())
        .unwrap_or(&[]);
    (computer.lan_endpoint.is_some() && !disabled.contains(&RouteKind::Lan))
        || (computer.tailscale_endpoint.is_some() && !disabled.contains(&RouteKind::Tailscale))
}

fn matches_computer(computer: &Computer, id: &str) -> bool {
    !computer.is_self && (computer.id == id || computer.matches_relay_id(id))
}
fn is_rate_limited(result: &Result<Vec<Computer>>) -> bool {
    result
        .as_ref()
        .is_err_and(|error| error.contains("resource_exhausted"))
}
pub(super) fn wire_cell_size(width: u16, height: u16) -> (Option<u16>, Option<u16>) {
    runner_core::protocol::terminal::normalize_cell_size(width, height)
        .map_or((None, None), |(w, h)| (Some(w), Some(h)))
}
fn pairing_label(name: &str) -> &str {
    let mut end = name.len().min(64);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}
fn sanitize_log_host(name: &str) -> String {
    let redacted = remote::redact(name);
    let cleaned: String = redacted
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "[unknown]".into()
    } else {
        cleaned
    }
}

struct RegisteredEndpointTest {
    client: Client,
    key: (String, RouteKind),
    internal_id: u64,
    cancel: CancellationToken,
}

impl RegisteredEndpointTest {
    fn is_still_active(&self) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        let reg = self
            .client
            .0
            .active_endpoint_tests
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reg.active
            .get(&self.key)
            .is_some_and(|entry| entry.internal_id == self.internal_id)
    }

    fn claim_for_commit(&self) -> bool {
        let mut reg = self
            .client
            .0
            .active_endpoint_tests
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.cancel.is_cancelled() {
            return false;
        }
        let matches = reg
            .active
            .get(&self.key)
            .is_some_and(|entry| entry.internal_id == self.internal_id);
        if !matches {
            return false;
        }
        reg.active.remove(&self.key);
        true
    }
}

impl Drop for RegisteredEndpointTest {
    fn drop(&mut self) {
        let mut reg = self
            .client
            .0
            .active_endpoint_tests
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if reg
            .active
            .get(&self.key)
            .is_some_and(|entry| entry.internal_id == self.internal_id)
        {
            reg.active.remove(&self.key);
        }
    }
}

fn classify_relay_test_open_failure(
    failure: &transport::Failure,
) -> (DirectProbeFailureKind, String) {
    if failure.code == "not_found"
        || failure.message.contains("4404")
        || failure.message.contains("4409")
        || failure.message.to_ascii_lowercase().contains("offline")
    {
        return (
            DirectProbeFailureKind::Unreachable,
            "This computer is offline on Runner relay.".into(),
        );
    }
    if matches!(failure.retry, remote::Retry::After(_)) || failure.code == "resource_exhausted" {
        return (
            DirectProbeFailureKind::Unreachable,
            "Runner relay is rate limited. Try again shortly.".into(),
        );
    }
    if matches!(failure.retry, remote::Retry::Stop(_)) {
        return (
            DirectProbeFailureKind::Unreachable,
            "Sign in to your account to use Runner relay.".into(),
        );
    }
    if failure.code == "timed_out" || failure.message.to_ascii_lowercase().contains("timed out") {
        return (
            DirectProbeFailureKind::TimedOut,
            "Runner relay connection timed out.".into(),
        );
    }
    (
        DirectProbeFailureKind::Unreachable,
        remote::redact(&failure.message),
    )
}

fn classify_relay_test_handshake_failure(
    err: &route::RouteError,
) -> (DirectProbeFailureKind, String) {
    if err.reject.as_deref() == Some("unknownDevice") {
        return (
            DirectProbeFailureKind::HostMismatch,
            "This computer no longer recognizes this pairing.".into(),
        );
    }
    if err.reject.as_deref() == Some("badHandshake") || err.message.contains("badHandshake") {
        return (
            DirectProbeFailureKind::HostMismatch,
            "A different computer answered on Runner relay.".into(),
        );
    }
    if err.message.contains("4409") || err.message.contains("offline") {
        return (
            DirectProbeFailureKind::Unreachable,
            "This computer is offline on Runner relay.".into(),
        );
    }
    if err.message.to_ascii_lowercase().contains("timed out") {
        return (
            DirectProbeFailureKind::TimedOut,
            "Runner relay connection timed out.".into(),
        );
    }
    (
        DirectProbeFailureKind::Unreachable,
        remote::redact(&err.message),
    )
}

fn direct_probe_failure_message(route: RouteKind, kind: DirectProbeFailureKind) -> &'static str {
    match (route, kind) {
        (RouteKind::Tailscale, DirectProbeFailureKind::TimedOut) => {
            "Tailscale connection timed out."
        }
        (_, DirectProbeFailureKind::TimedOut) => "Local network connection timed out.",
        (RouteKind::Tailscale, DirectProbeFailureKind::ConnectionRefused) => {
            "Tailscale connection refused."
        }
        (_, DirectProbeFailureKind::ConnectionRefused) => "Local network connection refused.",
        (_, DirectProbeFailureKind::HostMismatch) => {
            "A different computer answered at this address."
        }
        (RouteKind::Tailscale, DirectProbeFailureKind::Unreachable) => {
            "Tailscale route unreachable."
        }
        (_, DirectProbeFailureKind::Unreachable) => "Local network route unreachable.",
    }
}

fn signed_in(status: &RemoteStatus) -> bool {
    matches!(
        status.state,
        RemoteState::Connected { .. }
            | RemoteState::Connecting { .. }
            | RemoteState::Reconnecting { .. }
            | RemoteState::Paused
    ) || (matches!(status.state, RemoteState::Off)
        && status.host_id.is_some()
        && status.account.is_some()
        && !status.origin.is_empty()
        && status.last_error.is_some())
}

struct MagicDnsPairGuard {
    client: Client,
    pair_id: u64,
    entry: Arc<PairEntry>,
    start_sleep_gen: u64,
    disarmed: bool,
}

impl Drop for MagicDnsPairGuard {
    fn drop(&mut self) {
        if !self.disarmed {
            let req_gen = {
                let mut active = self
                    .client
                    .0
                    .active_pairs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                active.entries.remove(&self.pair_id);
                let state = self.entry.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((g, Some(outcome))) = state.close_outcome {
                    if state.snapshotted_gen.is_none_or(|sg| sg < g) {
                        active.early_outcomes.push((g, outcome));
                    }
                }
                state.sleep_requested.map(|(g, _)| g)
            };
            if let Some(g) = req_gen {
                advance_parked(&self.entry.parked_tx, g);
            }
        }
    }
}

fn map_magicdns_local_unavailable(
    unavail: super::tailscale::TailscaleIdentityUnavailable,
) -> (remote::MagicDnsErrorKind, String) {
    use super::tailscale::TailscaleIdentityUnavailable as U;
    match unavail {
        U::NotInstalled => (
            remote::MagicDnsErrorKind::TailscaleUnavailable,
            "Tailscale isn't installed on this computer. Use a pairing link instead.".into(),
        ),
        U::Disconnected => (
            remote::MagicDnsErrorKind::TailscaleUnavailable,
            "Connect this computer to Tailscale first, or use a pairing link instead.".into(),
        ),
        U::UserspaceTunnel => (
            remote::MagicDnsErrorKind::TailscaleUnavailable,
            "Tailscale is running in userspace mode, so MagicDNS pairing isn't available here. Use a pairing link instead.".into(),
        ),
        U::MagicDnsDisabled => (
            remote::MagicDnsErrorKind::MagicDnsDisabled,
            "Tailscale MagicDNS isn't turned on for this tailnet. Turn on MagicDNS or use a pairing link instead.".into(),
        ),
        U::TaggedDevice => (
            remote::MagicDnsErrorKind::OwnerMismatch,
            "Tagged devices can't pair by MagicDNS name. Use a pairing link instead.".into(),
        ),
        U::ProfileAccessDenied => (
            remote::MagicDnsErrorKind::TailscaleUnavailable,
            "Runner couldn't verify this computer's Tailscale profile without elevated permissions. Use a pairing link instead.".into(),
        ),
        U::UnverifiedControlAuthority => (
            remote::MagicDnsErrorKind::TailscaleUnavailable,
            "Runner couldn't verify this Tailscale control server. Use a pairing link instead.".into(),
        ),
        U::IpForwardingEnabled => (
            remote::MagicDnsErrorKind::IpForwardingEnabled,
            "IP forwarding is enabled on this computer, so macOS cannot verify exclusive Tailscale tunnel binding for pairing by name. Make sure the other computer has Tailscale enabled and use a fresh pairing link instead.".into(),
        ),
        U::TunnelProofUnavailable => (
            remote::MagicDnsErrorKind::TunnelVerificationUnavailable,
            "Runner could not verify exclusive Tailscale tunnel binding on this computer. Make sure the other computer has Tailscale enabled and use a fresh pairing link instead.".into(),
        ),
        U::VerificationUnavailable => (
            remote::MagicDnsErrorKind::TailscaleUnavailable,
            "Runner couldn't verify your Tailscale account right now. Try again or use a pairing link instead.".into(),
        ),
    }
}

fn map_magicdns_resolve_error(
    err: super::tailscale::ResolveError,
) -> (remote::MagicDnsErrorKind, String) {
    use super::tailscale::ResolveError as E;
    match err {
        E::Cancelled => (
            remote::MagicDnsErrorKind::Cancelled,
            "Pairing cancelled.".into(),
        ),
        E::SelfTarget => (
            remote::MagicDnsErrorKind::SelfConnection,
            "That's this computer's own Tailscale name.".into(),
        ),
        E::DifferentOwner => (
            remote::MagicDnsErrorKind::OwnerMismatch,
            "That computer belongs to a different Tailscale account. Use a pairing link instead."
                .into(),
        ),
        E::TaggedPeer => (
            remote::MagicDnsErrorKind::OwnerMismatch,
            "Tagged Tailscale devices can't pair by MagicDNS name. Use a pairing link instead."
                .into(),
        ),
        E::SharedPeer => (
            remote::MagicDnsErrorKind::OwnerMismatch,
            "Shared Tailscale devices can't pair by MagicDNS name. Use a pairing link instead."
                .into(),
        ),
        E::NotFound => (
            remote::MagicDnsErrorKind::ResolutionFailed,
            "Couldn't find a Tailscale device with that MagicDNS name.".into(),
        ),
        E::MixedOrInvalidAnswers | E::NameMismatch => (
            remote::MagicDnsErrorKind::ResolutionFailed,
            "That name didn't resolve cleanly to a single Tailscale device. Check the name or use a pairing link instead.".into(),
        ),
        E::LocalUnavailable(unavail) => map_magicdns_local_unavailable(unavail),
        E::VerificationUnavailable => (
            remote::MagicDnsErrorKind::TailscaleUnavailable,
            "Runner couldn't verify that Tailscale device right now. Try again or use a pairing link instead.".into(),
        ),
    }
}

fn map_magicdns_reject_reason(
    reason: runner_core::companion::channel::TailscaleRejectReason,
) -> (remote::MagicDnsErrorKind, String, bool) {
    use runner_core::companion::channel::TailscaleRejectReason as R;
    match reason {
        R::Disabled => (
            remote::MagicDnsErrorKind::HostDeclined,
            "This computer isn't allowing your Tailscale devices to pair without a link. Turn it on in Remote access settings or use a pairing link.".into(),
            true,
        ),
        R::Revoked => (
            remote::MagicDnsErrorKind::AccessRevoked,
            "Access for this computer was revoked on the remote host. To pair again, ask the host for a new pairing link.".into(),
            false,
        ),
        R::PolicyChanged => (
            remote::MagicDnsErrorKind::PolicyChanged,
            "The remote computer's Tailscale pairing state changed. Review the computer again to continue.".into(),
            false,
        ),
        R::Unavailable => (
            remote::MagicDnsErrorKind::TailscaleUnavailable,
            "The remote computer couldn't verify Tailscale pairing right now. Try again or use a pairing link.".into(),
            true,
        ),
        R::BadHandshake => (
            remote::MagicDnsErrorKind::HostDeclined,
            "This computer isn't accepting MagicDNS name pairing. Turn it on in Remote access settings or use a pairing link.".into(),
            true,
        ),
    }
}

#[cfg(test)]
pub(crate) use route::TestClientDecoder;

#[cfg(test)]
mod tests;
