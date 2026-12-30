use super::{
    direct_listener::{AcceptedDirect, HandshakeGuard},
    machine::Machine,
    pairing_window::{FinishGate, PairingWindow},
    trust::{FieldState, InstallationAdmissionCheck, LearnBindingError, LearnOutcome, Trust},
    Clock,
};
use futures_util::FutureExt;
use runner_core::{
    companion::{
        self,
        channel::{self, HandshakeContext, HostPair, NoiseKeys, Records, Reject, Transport},
    },
    remote::{self, Control, DirectEndpoint, RouteKind},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fmt,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
};
use tokio::{
    sync::{mpsc, oneshot, Notify, OwnedSemaphorePermit, Semaphore},
    task::AbortHandle,
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

pub(super) const MAX_CHANNELS: usize = 16;
const HOST_INSTALLATION_PROOF_DEADLINE: Duration = Duration::from_secs(10);

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[derive(Clone)]
pub(super) struct ProofLiveness {
    channel: CancellationToken,
    request: CancellationToken,
    deadline: std::time::Instant,
}

impl ProofLiveness {
    fn is_live(&self) -> bool {
        !self.channel.is_cancelled()
            && !self.request.is_cancelled()
            && std::time::Instant::now() < self.deadline
    }
}

pub(super) type DirectEndpointProvider =
    Arc<dyn Fn() -> (Option<DirectEndpoint>, Option<DirectEndpoint>) + Send + Sync>;

pub(super) type RouteUsageRecorder = Arc<dyn Fn(RouteKind) + Send + Sync>;

pub(super) enum ChannelSink {
    Relay {
        channel: u32,
        instance: u64,
        tx: mpsc::Sender<Event>,
    },
    Direct {
        tx: mpsc::Sender<Message>,
    },
}

impl ChannelSink {
    pub(super) fn encode_relay(channel: u32, frame: &[u8]) -> Message {
        Message::Binary(channel::wrap(channel, frame).into())
    }

    pub(super) fn encode_direct(frame: Vec<u8>) -> Message {
        Message::Binary(frame.into())
    }

    pub(super) async fn send(&self, frame: Vec<u8>) -> Result<(), &'static str> {
        match self {
            Self::Relay {
                channel,
                instance,
                tx,
            } => tx
                .send(Event::Send {
                    channel: *channel,
                    instance: *instance,
                    frame,
                })
                .await
                .map_err(|_| "route closed"),
            Self::Direct { tx } => tx
                .send(Self::encode_direct(frame))
                .await
                .map_err(|_| "route closed"),
        }
    }
}

pub(super) type InstallationProofReply =
    Result<[u8; channel::INSTALLATION_PROOF_REPLY_LEN], (companion::ErrorCode, &'static str)>;

pub(super) enum Event {
    Authenticated {
        channel: u32,
        instance: u64,
        kind: remote::DeviceKind,
    },
    Handshake {
        channel: u32,
        instance: u64,
        frame: Vec<u8>,
        reply: oneshot::Sender<Decision>,
    },
    InstallationProof {
        channel: u32,
        instance: u64,
        context: HandshakeContext,
        proof: [u8; channel::INSTALLATION_PROOF_REQUEST_LEN],
        cancel: CancellationToken,
        deadline: std::time::Instant,
        reply: oneshot::Sender<InstallationProofReply>,
    },
    Send {
        channel: u32,
        instance: u64,
        frame: Vec<u8>,
    },
    Finished {
        channel: u32,
        instance: u64,
        reason: &'static str,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PendingScope {
    All,
    Pin,
    Link,
}

enum ActivePair {
    Pin {
        pair: HostPair,
        pairing_generation: u64,
        pin_generation: u64,
    },
    Link {
        pair: HostPair,
        pairing_generation: u64,
        link_generation: u64,
        window_generation: u64,
    },
}

pub(super) struct Completion {
    channel: u32,
    instance: u64,
    reply: oneshot::Sender<Decision>,
    result: Authorized,
    saved: bool,
    receipt: Option<SaveReceipt>,
    paired: Option<(remote::PairedDevice, Option<u64>)>,
    host_generation: u64,
    pairing_generation: Option<u64>,
    pin_generation: Option<u64>,
    link_generation: Option<u64>,
    window_generation: Option<u64>,
    _permit: Option<OwnedSemaphorePermit>,
}
pub(super) enum Decision {
    Reply(Vec<u8>),
    Open {
        transport: Box<Transport>,
        context: HandshakeContext,
        reply: Option<Vec<u8>>,
        name: String,
        fingerprint: String,
        linger_token: crate::companion::LingerToken,
    },
    Reject(Reject),
}
struct QueuedFrame {
    frame: Vec<u8>,
    _permit: OwnedSemaphorePermit,
}
struct Entry {
    instance: u64,
    route: RouteKind,
    input: Option<mpsc::UnboundedSender<QueuedFrame>>,
    closing: Option<oneshot::Sender<companion::ClosingReason>>,
    alive: CancelOnDrop,
    budget: Arc<Semaphore>,
    abort: AbortHandle,
    pair: Option<ActivePair>,
    fingerprint: Option<String>,
    public_key: Option<String>,
    ready: bool,
    deadline: Instant,
}
pub(super) struct Channels {
    entries: HashMap<u32, Entry>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    pub writes: Arc<TrustWrites>,
    companion: Arc<std::sync::OnceLock<Arc<dyn crate::companion::core::Core>>>,
    linger: Arc<crate::companion::LingerStore>,
    initialize_slots: Arc<Semaphore>,
    initialize_timeout: Duration,
    endpoint_provider: DirectEndpointProvider,
    route_usage_recorder: Option<RouteUsageRecorder>,
    next_direct_id: u32,
    pub(super) features: Vec<&'static str>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PendingRevoke {
    pub host_public_key: String,
    pub pairing_public_key: String,
    pub fingerprint: String,
    pub installation_public_key: Option<String>,
    pub restrictive_revision: u64,
}

impl fmt::Debug for PendingRevoke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingRevoke")
            .field("fingerprint", &self.fingerprint)
            .field(
                "has_installation_binding",
                &self.installation_public_key.is_some(),
            )
            .field("restrictive_revision", &self.restrictive_revision)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RevokeCoverage {
    pub installation_blocked: bool,
    pub tailscale_node_blocked: bool,
}

#[derive(Clone)]
pub(super) struct SaveReceipt {
    pub host_generation: u64,
    pub revision: u64,
    pub wrote_disk: bool,
    pub private_match_changed: bool,
    pub durable_revoked_keys: BTreeSet<String>,
    pub updated_revocations: Option<Option<serde_json::Value>>,
    pub updated_bindings: Option<Option<serde_json::Value>>,
    pub updated_extra: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ReconcileOutcome {
    pub changed: bool,
    pub private_match_changed: bool,
}

impl fmt::Debug for SaveReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveReceipt")
            .field("host_generation", &self.host_generation)
            .field("revision", &self.revision)
            .field("wrote_disk", &self.wrote_disk)
            .field("durable_revoked_keys", &self.durable_revoked_keys.len())
            .field(
                "has_revocations_update",
                &self.updated_revocations.is_some(),
            )
            .field("has_bindings_update", &self.updated_bindings.is_some())
            .finish_non_exhaustive()
    }
}

impl SaveReceipt {
    fn skipped(host_generation: u64, revision: u64) -> Self {
        Self {
            host_generation,
            revision,
            wrote_disk: false,
            private_match_changed: false,
            durable_revoked_keys: BTreeSet::new(),
            updated_revocations: None,
            updated_bindings: None,
            updated_extra: None,
        }
    }
}

#[derive(Default)]
pub(super) struct SavedTrustState {
    public_issue_revision: u64,
    commit_revision: u64,
    host_generation: u64,
    host_public_key: Option<String>,
    has_durable_state: bool,
    last_durable_trust: Option<Trust>,
    revocations: Option<serde_json::Value>,
    installation_bindings: Option<serde_json::Value>,
    extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Default)]
struct TrustPolicyState {
    host_generation: u64,
    host_public_key: Option<String>,
    latest_restrictive_revision: u64,
    pending_revokes: HashMap<(String, String), PendingRevoke>,
    durable_revoked_keys: HashSet<(String, String)>,
    durable_blocked_installations: HashSet<(String, String)>,
    durable_revoke_installations: HashMap<(String, String), String>,
    known_bindings: HashMap<(String, String), String>,
    durable_bindings: HashMap<(String, String), String>,
}

#[derive(Debug)]
enum PersistError {
    Io(&'static str),
    Binding(LearnBindingError),
}

type SaveJobResult = Result<(SaveReceipt, RevokeCoverage, Option<LearnOutcome>), PersistError>;

impl PersistError {
    fn message(&self) -> &'static str {
        match self {
            Self::Io(reason) => reason,
            Self::Binding(LearnBindingError::InvalidKey(reason))
            | Self::Binding(LearnBindingError::Unreadable(reason)) => reason,
            Self::Binding(LearnBindingError::SelfBinding) => {
                "An installation cannot bind to itself"
            }
            Self::Binding(LearnBindingError::PairingKeyAsInstallation) => {
                "The outer pairing key cannot be used as the installation identity"
            }
            Self::Binding(LearnBindingError::DeviceNotTrusted) => {
                "Paired device is no longer trusted"
            }
            Self::Binding(LearnBindingError::KeyRevoked) => "Paired device key is revoked",
            Self::Binding(LearnBindingError::ConflictingBinding) => {
                "Paired device is already bound to a different installation"
            }
            Self::Binding(LearnBindingError::Cancelled) => {
                "Installation proof was cancelled before saving"
            }
        }
    }
}

struct SaveRequest {
    host_generation: u64,
    host_public_key: Option<String>,
    trust: Trust,
    root: PathBuf,
    is_reset: bool,
    require_revocations_writable: bool,
    target_revoke_key: Option<String>,
    binding_change: Option<(String, String)>,
    binding_liveness: Option<ProofLiveness>,
    #[cfg(test)]
    allow_test_gate: bool,
}

pub(super) struct TrustWrites {
    issued: AtomicU64,
    saved: Mutex<SavedTrustState>,
    in_flight_writes: Arc<AtomicUsize>,
    idle_notify: Arc<Notify>,
    slots: Arc<Semaphore>,
    // Authorization and save completions must outlive relay loss and remote-task restarts.
    unconfirmed: Mutex<HashMap<String, PendingDevice>>,
    policy: Mutex<TrustPolicyState>,
    tx: mpsc::Sender<Completion>,
    rx: tokio::sync::Mutex<mpsc::Receiver<Completion>>,
    receipt_tx: mpsc::UnboundedSender<SaveReceipt>,
    receipt_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<SaveReceipt>>,
    #[cfg(test)]
    test_save_gate: Mutex<Option<Arc<super::TestGate>>>,
    #[cfg(test)]
    fail_next_save: std::sync::atomic::AtomicBool,
}
struct InFlightWriteGuard {
    counter: Arc<AtomicUsize>,
    notify: Arc<Notify>,
}
impl Drop for InFlightWriteGuard {
    fn drop(&mut self) {
        if self.counter.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.notify.notify_waiters();
        }
    }
}
struct PendingDevice {
    instance: u64,
    count: usize,
    confirmed: bool,
    by_pin: bool,
}
impl Default for TrustWrites {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel(16);
        let (receipt_tx, receipt_rx) = mpsc::unbounded_channel();
        Self {
            issued: AtomicU64::new(0),
            saved: Mutex::new(SavedTrustState::default()),
            in_flight_writes: Arc::new(AtomicUsize::new(0)),
            idle_notify: Arc::new(Notify::new()),
            slots: Arc::new(Semaphore::new(16)),
            unconfirmed: Mutex::new(HashMap::new()),
            policy: Mutex::new(TrustPolicyState::default()),
            tx,
            rx: tokio::sync::Mutex::new(rx),
            receipt_tx,
            receipt_rx: tokio::sync::Mutex::new(receipt_rx),
            #[cfg(test)]
            test_save_gate: Mutex::new(None),
            #[cfg(test)]
            fail_next_save: std::sync::atomic::AtomicBool::new(false),
        }
    }
}
impl TrustWrites {
    #[cfg(test)]
    pub(super) fn set_test_save_gate(&self, gate: Option<Arc<super::TestGate>>) {
        *self
            .test_save_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = gate;
    }

    #[cfg(test)]
    pub(super) fn set_fail_next_save(&self, fail: bool) {
        self.fail_next_save.store(fail, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn seed_unconfirmed(&self, public_key: String, by_pin: bool) {
        self.unconfirmed.lock().unwrap().insert(
            public_key,
            PendingDevice {
                instance: 1,
                count: 1,
                confirmed: false,
                by_pin,
            },
        );
    }

    #[cfg(test)]
    pub(super) async fn wait_idle(&self) {
        loop {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.in_flight_writes.load(Ordering::Acquire) == 0 {
                break;
            }
            notified.await;
        }
        let mut rx = self.receipt_rx.lock().await;
        while rx.try_recv().is_ok() {}
    }

    pub(super) fn set_host_identity(&self, host_generation: u64, host_public_key: &str) {
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.host_generation = policy.host_generation.max(host_generation);
        if policy.host_public_key.as_deref() != Some(host_public_key) {
            saved.host_generation = saved.host_generation.max(host_generation);
            saved.host_public_key = Some(host_public_key.to_owned());
            saved.has_durable_state = false;
            saved.last_durable_trust = None;
            saved.revocations = None;
            saved.installation_bindings = None;
            saved.extra.clear();
            policy
                .pending_revokes
                .retain(|(host, _), _| host == host_public_key);
            policy
                .durable_revoked_keys
                .retain(|(host, _)| host == host_public_key);
            policy
                .durable_blocked_installations
                .retain(|(host, _)| host == host_public_key);
            policy
                .durable_revoke_installations
                .retain(|(host, _), _| host == host_public_key);
            policy
                .known_bindings
                .retain(|(host, _), _| host == host_public_key);
            policy
                .durable_bindings
                .retain(|(host, _), _| host == host_public_key);
            policy.host_public_key = Some(host_public_key.to_owned());
        }
    }

    pub(super) fn begin_reset(&self, new_host_generation: u64, new_host_public_key: &str) {
        let revision = self.issued.fetch_add(1, Ordering::Relaxed) + 1;
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        saved.public_issue_revision = saved.public_issue_revision.max(revision);
        saved.host_generation = saved.host_generation.max(new_host_generation);
        saved.host_public_key = Some(new_host_public_key.to_owned());
        saved.has_durable_state = false;
        saved.last_durable_trust = None;
        saved.revocations = None;
        saved.installation_bindings = None;
        saved.extra.clear();
        policy.host_generation = policy.host_generation.max(new_host_generation);
        policy.host_public_key = Some(new_host_public_key.to_owned());
        policy.latest_restrictive_revision = policy.latest_restrictive_revision.max(revision);
        policy.pending_revokes.clear();
        policy.durable_revoked_keys.clear();
        policy.durable_blocked_installations.clear();
        policy.durable_revoke_installations.clear();
        policy.known_bindings.clear();
        policy.durable_bindings.clear();
        self.unconfirmed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    #[cfg(test)]
    pub(super) fn reconcile_on_startup(
        &self,
        host_generation: u64,
        host_public_key: &str,
        trust: &mut Trust,
    ) {
        self.reconcile_on_startup_inner(host_generation, host_public_key, None, trust);
    }

    /// Fences older-generation writer jobs and reloads the current `remote-trust.json` under
    /// the writer's serialization lock before adopting the new host generation.
    pub(super) fn reconcile_on_startup_from_disk(
        &self,
        host_generation: u64,
        host_public_key: &str,
        root: &Path,
        trust: &mut Trust,
    ) {
        self.reconcile_on_startup_inner(host_generation, host_public_key, Some(root), trust);
    }

    fn reconcile_on_startup_inner(
        &self,
        host_generation: u64,
        host_public_key: &str,
        root: Option<&Path>,
        trust: &mut Trust,
    ) {
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.host_generation = policy.host_generation.max(host_generation);
        if let Some(root) = root {
            if let Ok(disk_trust) = Trust::load_strict_existing(root) {
                *trust = disk_trust;
            } else if saved.has_durable_state
                && saved.host_public_key.as_deref() == Some(host_public_key)
            {
                if let Some(ref latest) = saved.last_durable_trust {
                    *trust = latest.clone();
                }
            }
        }
        if policy.host_public_key.as_deref() != Some(host_public_key) {
            policy
                .pending_revokes
                .retain(|(host, _), _| host == host_public_key);
            policy
                .durable_revoked_keys
                .retain(|(host, _)| host == host_public_key);
            policy
                .durable_blocked_installations
                .retain(|(host, _)| host == host_public_key);
            policy
                .durable_revoke_installations
                .retain(|(host, _), _| host == host_public_key);
            policy
                .known_bindings
                .retain(|(host, _), _| host == host_public_key);
            policy
                .durable_bindings
                .retain(|(host, _), _| host == host_public_key);
            policy.host_public_key = Some(host_public_key.to_owned());
        }
        // Rebuild durable restrictions from the authoritative on-disk snapshot under `saved` lock.
        policy
            .durable_revoked_keys
            .retain(|(host, _)| host != host_public_key);
        policy
            .durable_blocked_installations
            .retain(|(host, _)| host != host_public_key);
        let parsed_revocations = trust.parse_revocations(host_public_key);
        if let FieldState::Valid(ref rev) = parsed_revocations {
            for key in &rev.revoked_keys {
                policy
                    .durable_revoked_keys
                    .insert((host_public_key.to_owned(), key.clone()));
            }
            for inst in &rev.blocked_installations {
                policy
                    .durable_blocked_installations
                    .insert((host_public_key.to_owned(), inst.clone()));
            }
            trust
                .devices
                .retain(|device| !rev.revoked_keys.contains(&device.public_key));
        }
        saved.host_generation = policy.host_generation;
        saved.host_public_key = Some(host_public_key.to_owned());
        saved.has_durable_state = true;
        saved.last_durable_trust = Some(trust.clone());
        saved.revocations = trust.revocations.clone();
        saved.installation_bindings = trust.installation_bindings.clone();
        saved.extra = trust.extra.clone();
        // Remove any pending revokes already durably satisfied on disk; keep unsaved ones restricted.
        policy
            .pending_revokes
            .retain(|(host, pairing_key), pending| {
                if host != host_public_key {
                    return false;
                }
                let absent_from_devices =
                    !trust.devices.iter().any(|d| d.public_key == *pairing_key);
                let durable_on_disk = matches!(
                    &parsed_revocations,
                    FieldState::Valid(rev)
                        if rev.revoked_keys.contains(pairing_key)
                            && pending
                                .installation_public_key
                                .as_ref()
                                .is_none_or(|inst| rev.blocked_installations.contains(inst))
                );
                !(absent_from_devices && durable_on_disk)
            });

        // Rebuild durable bindings from disk while preserving in-memory known_bindings across
        // actor restarts, and reconcile any recovered bindings for already-revoked keys into
        // blocked installations.
        policy
            .durable_bindings
            .retain(|(host, _), _| host != host_public_key);
        if let FieldState::Valid(bindings) = trust.parse_installation_bindings(host_public_key) {
            for (pairing_key, installation_key) in bindings.bindings {
                let key = (host_public_key.to_owned(), pairing_key.clone());
                let revoked_on_disk = policy.durable_revoked_keys.contains(&key);
                if revoked_on_disk || policy.pending_revokes.contains_key(&key) {
                    if revoked_on_disk {
                        policy
                            .durable_blocked_installations
                            .insert((host_public_key.to_owned(), installation_key.clone()));
                        if matches!(
                            &parsed_revocations,
                            FieldState::Valid(rev) if rev.blocked_installations.contains(&installation_key)
                        ) {
                            policy
                                .durable_revoke_installations
                                .insert(key.clone(), installation_key.clone());
                        }
                    }
                    if let Some(pending) = policy.pending_revokes.get_mut(&key) {
                        if pending.installation_public_key.is_none() {
                            pending.installation_public_key = Some(installation_key);
                        }
                    }
                } else {
                    policy
                        .durable_bindings
                        .insert(key.clone(), installation_key.clone());
                    policy.known_bindings.entry(key).or_insert(installation_key);
                }
            }
        }
    }

    pub(super) fn is_key_restricted(
        &self,
        host_public_key: &str,
        pairing_public_key: &str,
    ) -> bool {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        let key = (host_public_key.to_owned(), pairing_public_key.to_owned());
        policy.pending_revokes.contains_key(&key) || policy.durable_revoked_keys.contains(&key)
    }

    pub(super) fn known_binding(
        &self,
        host_public_key: &str,
        pairing_public_key: &str,
    ) -> Option<String> {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        let key = (host_public_key.to_owned(), pairing_public_key.to_owned());
        policy
            .pending_revokes
            .get(&key)
            .and_then(|pending| pending.installation_public_key.clone())
            .or_else(|| policy.known_bindings.get(&key).cloned())
            .or_else(|| policy.durable_bindings.get(&key).cloned())
    }

    pub(super) fn record_in_memory_binding(
        &self,
        host_public_key: &str,
        pairing_public_key: &str,
        installation_public_key: &str,
    ) -> Result<(), LearnBindingError> {
        if installation_public_key == host_public_key {
            return Err(LearnBindingError::SelfBinding);
        }
        if installation_public_key == pairing_public_key {
            return Err(LearnBindingError::PairingKeyAsInstallation);
        }
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        let key = (host_public_key.to_owned(), pairing_public_key.to_owned());
        if let Some(existing) = policy.known_bindings.get(&key) {
            return if existing == installation_public_key {
                Ok(())
            } else {
                Err(LearnBindingError::ConflictingBinding)
            };
        }
        policy
            .known_bindings
            .insert(key.clone(), installation_public_key.to_owned());
        if let Some(pending) = policy.pending_revokes.get_mut(&key) {
            if pending.installation_public_key.is_none() {
                pending.installation_public_key = Some(installation_public_key.to_owned());
            }
        }
        Ok(())
    }

    pub(super) fn clear_durable_host_bindings(&self) {
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.host_public_key = None;
        policy.durable_bindings.clear();
    }

    pub(super) fn verified_durable_bindings_snapshot(
        &self,
    ) -> Option<(String, BTreeMap<String, String>)> {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        let host_public_key = policy.host_public_key.as_ref()?.clone();
        let bindings = policy
            .durable_bindings
            .iter()
            .filter(|((host, pairing), installation)| {
                host == &host_public_key
                    && *installation != &host_public_key
                    && !policy
                        .pending_revokes
                        .contains_key(&(host.clone(), pairing.clone()))
                    && !policy
                        .durable_revoked_keys
                        .contains(&(host.clone(), pairing.clone()))
            })
            .map(|((_, pairing), installation)| (pairing.clone(), installation.clone()))
            .collect();
        Some((host_public_key, bindings))
    }

    #[cfg(test)]
    pub(super) fn durable_bindings_for_host(
        &self,
        host_public_key: &str,
    ) -> BTreeMap<String, String> {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy
            .durable_bindings
            .iter()
            .filter(|((host, pairing), _)| {
                host == host_public_key
                    && !policy
                        .pending_revokes
                        .contains_key(&(host.clone(), pairing.clone()))
            })
            .map(|((_, pairing), installation)| (pairing.clone(), installation.clone()))
            .collect()
    }

    #[allow(dead_code)]
    pub(super) fn check_installation_admission(
        &self,
        host_public_key: &str,
        installation_public_key: &str,
        trust: &Trust,
    ) -> InstallationAdmissionCheck {
        let base = trust.check_installation_admission(host_public_key, installation_public_key);
        if base != InstallationAdmissionCheck::Allowed {
            return base;
        }
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        if policy.durable_blocked_installations.contains(&(
            host_public_key.to_owned(),
            installation_public_key.to_owned(),
        )) {
            return InstallationAdmissionCheck::Blocked;
        }
        if policy.pending_revokes.values().any(|pending| {
            pending.host_public_key == host_public_key
                && pending.installation_public_key.as_deref() == Some(installation_public_key)
        }) {
            return InstallationAdmissionCheck::Blocked;
        }
        InstallationAdmissionCheck::Allowed
    }

    pub(super) fn register_pending_revoke(
        &self,
        host_generation: u64,
        host_public_key: String,
        pairing_public_key: String,
        fingerprint: String,
        installation_public_key: Option<String>,
    ) -> u64 {
        let revision = self.issued.fetch_add(1, Ordering::Relaxed) + 1;
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.host_generation = policy.host_generation.max(host_generation);
        policy.latest_restrictive_revision = policy.latest_restrictive_revision.max(revision);
        let key = (host_public_key.clone(), pairing_public_key.clone());
        let resolved_inst = installation_public_key
            .or_else(|| {
                policy
                    .pending_revokes
                    .get(&key)
                    .and_then(|p| p.installation_public_key.clone())
            })
            .or_else(|| policy.known_bindings.get(&key).cloned())
            .or_else(|| policy.durable_bindings.get(&key).cloned());
        policy.pending_revokes.insert(
            key.clone(),
            PendingRevoke {
                host_public_key,
                pairing_public_key,
                fingerprint,
                installation_public_key: resolved_inst,
                restrictive_revision: revision,
            },
        );
        policy.durable_bindings.remove(&key);
        revision
    }

    fn enqueue_save(
        self: &Arc<Self>,
        req: SaveRequest,
        restrictive: bool,
    ) -> tokio::task::JoinHandle<SaveJobResult> {
        let revision = self.issued.fetch_add(1, Ordering::Relaxed) + 1;
        if restrictive {
            let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            policy.latest_restrictive_revision = policy.latest_restrictive_revision.max(revision);
        }
        self.in_flight_writes.fetch_add(1, Ordering::AcqRel);
        let guard = InFlightWriteGuard {
            counter: self.in_flight_writes.clone(),
            notify: self.idle_notify.clone(),
        };
        let writes = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            writes.persist_request(revision, req)
        })
    }

    fn persist_request(&self, revision: u64, req: SaveRequest) -> SaveJobResult {
        #[cfg(test)]
        if req.allow_test_gate {
            let gate = self
                .test_save_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(gate) = gate {
                // Allow async tests to hold a blocking trust save before acquiring `saved`.
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.block_on(gate.wait());
                } else {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("test gate runtime");
                    rt.block_on(gate.wait());
                }
            }
        }
        let mut saved = self
            .saved
            .lock()
            .map_err(|_| PersistError::Io("Trust writer failed"))?;
        let mut snapshot = req.trust;
        let mut included_revokes: Vec<(String, Option<String>, bool, u64)> = Vec::new();
        let mut stripped_revoked_keys: Vec<String> = Vec::new();
        let mut coverage = RevokeCoverage::default();
        let mut revocations_unreadable = false;
        let mut binding_outcome = None;
        let is_binding_only = !req.is_reset && req.binding_change.is_some();
        let mut target_revoke_applied_here = false;
        {
            let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            if req.host_generation < policy.host_generation {
                return Ok((
                    SaveReceipt::skipped(req.host_generation, saved.commit_revision),
                    coverage,
                    None,
                ));
            }
            if req
                .binding_liveness
                .as_ref()
                .is_some_and(|liveness| !liveness.is_live())
            {
                return Err(PersistError::Binding(LearnBindingError::Cancelled));
            }
            let same_host_durable = saved.has_durable_state
                && saved.host_public_key.is_some()
                && saved.host_public_key == req.host_public_key
                && req.host_generation >= saved.host_generation;
            if !req.is_reset
                && !is_binding_only
                && (revision <= saved.public_issue_revision
                    || revision < policy.latest_restrictive_revision)
            {
                if let (Some(target_key), Some(host_pub)) = (
                    req.target_revoke_key.as_deref(),
                    req.host_public_key.as_deref(),
                ) {
                    let key = (host_pub.to_owned(), target_key.to_owned());
                    if same_host_durable
                        && policy.durable_revoked_keys.contains(&key)
                        && !policy.pending_revokes.contains_key(&key)
                    {
                        if let Some(ref latest) = saved.last_durable_trust {
                            if !latest.devices.iter().any(|d| d.public_key == target_key) {
                                if let FieldState::Valid(ref rev) =
                                    latest.parse_revocations(host_pub)
                                {
                                    if rev.revoked_keys.contains(target_key) {
                                        coverage.installation_blocked = policy
                                            .durable_revoke_installations
                                            .get(&key)
                                            .is_some_and(|inst| {
                                                rev.blocked_installations.contains(inst)
                                            });
                                        let mut durable_revoked_keys = BTreeSet::new();
                                        durable_revoked_keys.insert(target_key.to_owned());
                                        return Ok((
                                            SaveReceipt {
                                                host_generation: req.host_generation,
                                                revision: saved.commit_revision,
                                                wrote_disk: true,
                                                private_match_changed: false,
                                                durable_revoked_keys,
                                                updated_revocations: Some(
                                                    saved.revocations.clone(),
                                                ),
                                                updated_bindings: Some(
                                                    saved.installation_bindings.clone(),
                                                ),
                                                updated_extra: Some(saved.extra.clone()),
                                            },
                                            coverage,
                                            None,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
                return Ok((
                    SaveReceipt::skipped(req.host_generation, saved.commit_revision),
                    coverage,
                    None,
                ));
            }
            if !req.is_reset {
                if is_binding_only {
                    // Pure private binding writes never overwrite newer public devices/PIN state
                    // and never advance `public_issue_revision` to supersede a queued public save:
                    // always rebase onto the current durable Trust snapshot and revalidate.
                    if same_host_durable {
                        if let Some(ref latest) = saved.last_durable_trust {
                            snapshot = latest.clone();
                        }
                    }
                } else if same_host_durable {
                    // Merge the latest committed private state for the same actual host across
                    // concurrent saves or pre-reset generation bumps so committed revocations,
                    // sibling bindings, and #1867 fields are never erased.
                    snapshot.revocations = saved.revocations.clone();
                    snapshot.installation_bindings = saved.installation_bindings.clone();
                    snapshot.extra = saved.extra.clone();
                }
                if let Some(host_pub) = req.host_public_key.as_deref() {
                    snapshot.devices.retain(|device| {
                        let revoked = policy
                            .durable_revoked_keys
                            .contains(&(host_pub.to_owned(), device.public_key.clone()));
                        if revoked {
                            stripped_revoked_keys.push(device.public_key.clone());
                        }
                        !revoked
                    });
                    if let Some((ref pairing_key, ref inst_key)) = req.binding_change {
                        let key = (host_pub.to_owned(), pairing_key.clone());
                        if policy.pending_revokes.contains_key(&key)
                            || policy.durable_revoked_keys.contains(&key)
                        {
                            return Err(PersistError::Binding(LearnBindingError::KeyRevoked));
                        }
                        match snapshot.learn_installation_binding(host_pub, pairing_key, inst_key) {
                            Ok(LearnOutcome::AlreadyBound) => {
                                binding_outcome = Some(LearnOutcome::AlreadyBound);
                                let has_pending = policy
                                    .pending_revokes
                                    .values()
                                    .any(|pending| pending.host_public_key == host_pub);
                                if !has_pending {
                                    policy.durable_bindings.insert(key, inst_key.clone());
                                    return Ok((
                                        SaveReceipt::skipped(
                                            req.host_generation,
                                            saved.commit_revision,
                                        ),
                                        coverage,
                                        binding_outcome,
                                    ));
                                }
                            }
                            Ok(LearnOutcome::Inserted) => {
                                binding_outcome = Some(LearnOutcome::Inserted);
                            }
                            Err(err) => {
                                return Err(PersistError::Binding(err));
                            }
                        }
                    }
                    let pending_for_host: Vec<PendingRevoke> = policy
                        .pending_revokes
                        .values()
                        .filter(|pending| pending.host_public_key == host_pub)
                        .cloned()
                        .collect();
                    if !pending_for_host.is_empty() {
                        // If in-memory revocations were unreadable, require a genuinely readable
                        // existing file on disk before accepting a retry; never treat a missing
                        // or damaged file as repaired empty history.
                        if matches!(
                            snapshot.parse_revocations(host_pub),
                            FieldState::Unreadable(_)
                        ) {
                            if let Ok(disk_trust) = Trust::load_strict_existing(&req.root) {
                                if !matches!(
                                    disk_trust.parse_revocations(host_pub),
                                    FieldState::Unreadable(_)
                                ) {
                                    let disk_bindings_readable = !matches!(
                                        disk_trust.parse_installation_bindings(host_pub),
                                        FieldState::Unreadable(_)
                                    );
                                    snapshot.revocations = disk_trust.revocations;
                                    if matches!(
                                        snapshot.parse_installation_bindings(host_pub),
                                        FieldState::Unreadable(_)
                                    ) && disk_bindings_readable
                                    {
                                        snapshot.installation_bindings =
                                            disk_trust.installation_bindings;
                                    }
                                }
                            }
                        }
                        match snapshot.parse_revocations(host_pub) {
                            FieldState::Unreadable(reason) => {
                                revocations_unreadable = true;
                                if req.require_revocations_writable {
                                    return Err(PersistError::Io(reason));
                                }
                            }
                            FieldState::Absent | FieldState::Valid(_) => {
                                for pending in pending_for_host {
                                    let mutation = snapshot
                                        .apply_revoke_key(
                                            host_pub,
                                            &pending.pairing_public_key,
                                            pending.installation_public_key.as_deref(),
                                        )
                                        .map_err(PersistError::Io)?;
                                    if req.target_revoke_key.as_deref()
                                        == Some(pending.pairing_public_key.as_str())
                                    {
                                        target_revoke_applied_here = true;
                                        coverage.installation_blocked =
                                            mutation.installation_blocked;
                                    }
                                    included_revokes.push((
                                        pending.pairing_public_key,
                                        mutation
                                            .blocked_installation
                                            .or(pending.installation_public_key),
                                        mutation.installation_blocked,
                                        pending.restrictive_revision,
                                    ));
                                }
                            }
                        }
                    }
                    if !target_revoke_applied_here {
                        if let Some(target_key) = req.target_revoke_key.as_deref() {
                            let key = (host_pub.to_owned(), target_key.to_owned());
                            if policy.durable_revoked_keys.contains(&key)
                                && !policy.pending_revokes.contains_key(&key)
                                && !snapshot.devices.iter().any(|d| d.public_key == target_key)
                            {
                                if let FieldState::Valid(ref rev) =
                                    snapshot.parse_revocations(host_pub)
                                {
                                    if rev.revoked_keys.contains(target_key) {
                                        coverage.installation_blocked = policy
                                            .durable_revoke_installations
                                            .get(&key)
                                            .is_some_and(|inst| {
                                                rev.blocked_installations.contains(inst)
                                            });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        #[cfg(test)]
        if self.fail_next_save.swap(false, Ordering::AcqRel) {
            return Err(PersistError::Io("Simulated trust save failure"));
        }
        snapshot.save(&req.root).map_err(PersistError::Io)?;
        if !is_binding_only {
            saved.public_issue_revision = saved.public_issue_revision.max(revision);
        }
        saved.commit_revision = saved.commit_revision.saturating_add(1);
        let commit_revision = saved.commit_revision;
        saved.host_generation = req.host_generation;
        saved.host_public_key = req.host_public_key.clone();
        saved.has_durable_state = true;
        saved.last_durable_trust = Some(snapshot.clone());
        saved.revocations = snapshot.revocations.clone();
        saved.installation_bindings = snapshot.installation_bindings.clone();
        saved.extra = snapshot.extra.clone();

        let mut durable_revoked_keys: BTreeSet<String> =
            stripped_revoked_keys.into_iter().collect();
        let mut private_match_changed = req.is_reset;
        {
            let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            if req.host_generation >= policy.host_generation {
                policy.host_generation = policy.host_generation.max(req.host_generation);
                if req.is_reset {
                    policy.pending_revokes.clear();
                    policy.durable_revoked_keys.clear();
                    policy.durable_blocked_installations.clear();
                    policy.durable_revoke_installations.clear();
                    policy.known_bindings.clear();
                    policy.durable_bindings.clear();
                } else if let Some(host_pub) = req.host_public_key.as_deref() {
                    let prev_durable_bindings: BTreeMap<String, String> = policy
                        .durable_bindings
                        .iter()
                        .filter(|((host, _), _)| host == host_pub)
                        .map(|((_, pairing), inst)| (pairing.clone(), inst.clone()))
                        .collect();
                    let prev_durable_revoked: BTreeSet<String> = policy
                        .durable_revoked_keys
                        .iter()
                        .filter(|(host, _)| host == host_pub)
                        .map(|(_, pairing)| pairing.clone())
                        .collect();
                    for (pairing_key, included_inst, blocked_durably, rev) in included_revokes {
                        let key = (host_pub.to_owned(), pairing_key.clone());
                        policy.durable_revoked_keys.insert(key.clone());
                        if let Some(ref inst) = included_inst {
                            policy
                                .durable_blocked_installations
                                .insert((host_pub.to_owned(), inst.clone()));
                            if blocked_durably {
                                policy
                                    .durable_revoke_installations
                                    .insert(key.clone(), inst.clone());
                            }
                        }
                        let satisfied = policy.pending_revokes.get(&key).is_some_and(|current| {
                            current.restrictive_revision <= rev
                                && (current.installation_public_key.is_none()
                                    || current.installation_public_key == included_inst)
                        });
                        if satisfied {
                            policy.pending_revokes.remove(&key);
                        }
                        policy.durable_bindings.remove(&key);
                        policy.known_bindings.remove(&key);
                        durable_revoked_keys.insert(pairing_key);
                    }
                    if let FieldState::Valid(ref rev) = snapshot.parse_revocations(host_pub) {
                        for k in &rev.revoked_keys {
                            policy
                                .durable_revoked_keys
                                .insert((host_pub.to_owned(), k.clone()));
                        }
                        for inst in &rev.blocked_installations {
                            policy
                                .durable_blocked_installations
                                .insert((host_pub.to_owned(), inst.clone()));
                        }
                    }
                    if let Some((ref pairing_key, ref inst_key)) = req.binding_change {
                        let key = (host_pub.to_owned(), pairing_key.clone());
                        if !revocations_unreadable
                            && !policy.pending_revokes.contains_key(&key)
                            && !policy.durable_revoked_keys.contains(&key)
                            && snapshot
                                .devices
                                .iter()
                                .any(|d| d.public_key == *pairing_key)
                        {
                            policy.durable_bindings.insert(key, inst_key.clone());
                        }
                    }
                    if let FieldState::Valid(bindings) =
                        snapshot.parse_installation_bindings(host_pub)
                    {
                        policy
                            .durable_bindings
                            .retain(|(host, _), _| host != host_pub);
                        for (pairing_key, installation_key) in bindings.bindings {
                            let key = (host_pub.to_owned(), pairing_key.clone());
                            if policy.durable_revoked_keys.contains(&key) {
                                policy
                                    .durable_blocked_installations
                                    .insert((host_pub.to_owned(), installation_key));
                            } else if !policy.pending_revokes.contains_key(&key)
                                && !snapshot.is_key_revoked(host_pub, &pairing_key)
                                && snapshot.devices.iter().any(|d| d.public_key == pairing_key)
                            {
                                policy.durable_bindings.insert(key, installation_key);
                            }
                        }
                    }
                    let next_durable_bindings: BTreeMap<String, String> = policy
                        .durable_bindings
                        .iter()
                        .filter(|((host, _), _)| host == host_pub)
                        .map(|((_, pairing), inst)| (pairing.clone(), inst.clone()))
                        .collect();
                    let next_durable_revoked: BTreeSet<String> = policy
                        .durable_revoked_keys
                        .iter()
                        .filter(|(host, _)| host == host_pub)
                        .map(|(_, pairing)| pairing.clone())
                        .collect();
                    private_match_changed = prev_durable_bindings != next_durable_bindings
                        || prev_durable_revoked != next_durable_revoked;
                }
            }
        }
        let receipt = SaveReceipt {
            host_generation: req.host_generation,
            revision: commit_revision,
            wrote_disk: true,
            private_match_changed,
            durable_revoked_keys,
            updated_revocations: Some(snapshot.revocations),
            updated_bindings: Some(snapshot.installation_bindings),
            updated_extra: Some(snapshot.extra),
        };
        let _ = self.receipt_tx.send(receipt.clone());
        Ok((receipt, coverage, binding_outcome))
    }

    fn job_for_machine(
        self: &Arc<Self>,
        machine: &Machine,
        trust: Trust,
        root: PathBuf,
        restrictive: bool,
    ) -> tokio::task::JoinHandle<Result<(SaveReceipt, RevokeCoverage), &'static str>> {
        let handle = self.enqueue_save(
            SaveRequest {
                host_generation: machine.identity_generation,
                host_public_key: machine.host_public_key(),
                trust,
                root,
                is_reset: false,
                require_revocations_writable: false,
                target_revoke_key: None,
                binding_change: None,
                binding_liveness: None,
                #[cfg(test)]
                allow_test_gate: true,
            },
            restrictive,
        );
        tokio::spawn(async move {
            let (receipt, coverage, _) = handle
                .await
                .map_err(|_| "Trust writer failed")?
                .map_err(|err| err.message())?;
            Ok((receipt, coverage))
        })
    }

    #[cfg(test)]
    fn persist(&self, generation: u64, trust: &Trust, root: &Path) -> Result<(), &'static str> {
        let (host_generation, host_public_key) = {
            let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            (policy.host_generation, policy.host_public_key.clone())
        };
        let _ = self
            .persist_request(
                generation,
                SaveRequest {
                    host_generation,
                    host_public_key,
                    trust: trust.clone(),
                    root: root.to_path_buf(),
                    is_reset: false,
                    require_revocations_writable: false,
                    target_revoke_key: None,
                    binding_change: None,
                    binding_liveness: None,
                    allow_test_gate: false,
                },
            )
            .map_err(|err| err.message())?;
        Ok(())
    }

    #[cfg(test)]
    pub async fn save(self: &Arc<Self>, trust: Trust, root: PathBuf) -> Result<(), &'static str> {
        let (host_generation, host_public_key) = {
            let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            (policy.host_generation, policy.host_public_key.clone())
        };
        let _ = self
            .enqueue_save(
                SaveRequest {
                    host_generation,
                    host_public_key,
                    trust,
                    root,
                    is_reset: false,
                    require_revocations_writable: false,
                    target_revoke_key: None,
                    binding_change: None,
                    binding_liveness: None,
                    allow_test_gate: true,
                },
                false,
            )
            .await
            .map_err(|_| "Trust writer failed")?
            .map_err(|err| err.message())?;
        Ok(())
    }

    pub async fn save_for_machine(
        self: &Arc<Self>,
        machine: &Machine,
        trust: Trust,
        root: PathBuf,
    ) -> Result<SaveReceipt, &'static str> {
        let (receipt, _) = self
            .job_for_machine(machine, trust, root, false)
            .await
            .map_err(|_| "Trust writer failed")??;
        Ok(receipt)
    }

    pub async fn save_reset(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: Option<String>,
        trust: Trust,
        root: PathBuf,
    ) -> Result<SaveReceipt, &'static str> {
        let (receipt, _, _) = self
            .enqueue_save(
                SaveRequest {
                    host_generation,
                    host_public_key,
                    trust,
                    root,
                    is_reset: true,
                    require_revocations_writable: false,
                    target_revoke_key: None,
                    binding_change: None,
                    binding_liveness: None,
                    #[cfg(test)]
                    allow_test_gate: false,
                },
                true,
            )
            .await
            .map_err(|_| "Trust writer failed")?
            .map_err(|err| err.message())?;
        Ok(receipt)
    }

    pub async fn commit_pending_revoke(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: String,
        pairing_public_key: String,
        trust: Trust,
        root: PathBuf,
    ) -> Result<(SaveReceipt, RevokeCoverage), &'static str> {
        let (receipt, coverage, _) = self
            .enqueue_save(
                SaveRequest {
                    host_generation,
                    host_public_key: Some(host_public_key),
                    trust,
                    root,
                    is_reset: false,
                    require_revocations_writable: true,
                    target_revoke_key: Some(pairing_public_key),
                    binding_change: None,
                    binding_liveness: None,
                    #[cfg(test)]
                    allow_test_gate: false,
                },
                true,
            )
            .await
            .map_err(|_| "Trust writer failed")?
            .map_err(|err| err.message())?;
        if !receipt.wrote_disk {
            return Err("Revocation was superseded before reaching disk");
        }
        Ok((receipt, coverage))
    }

    #[cfg(test)]
    pub async fn learn_installation_binding(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: String,
        pairing_public_key: String,
        installation_public_key: String,
        trust: Trust,
        root: PathBuf,
    ) -> Result<(LearnOutcome, Option<SaveReceipt>), LearnBindingError> {
        self.learn_installation_binding_with_liveness(
            host_generation,
            host_public_key,
            pairing_public_key,
            installation_public_key,
            trust,
            root,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn learn_installation_binding_with_liveness(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: String,
        pairing_public_key: String,
        installation_public_key: String,
        trust: Trust,
        root: PathBuf,
        liveness: Option<ProofLiveness>,
    ) -> Result<(LearnOutcome, Option<SaveReceipt>), LearnBindingError> {
        if self.is_key_restricted(&host_public_key, &pairing_public_key) {
            return Err(LearnBindingError::KeyRevoked);
        }
        // Validate keys and record in-memory evidence BEFORE awaiting disk so a concurrent Revoke
        // still blocks this verified installation even if the binding write fails or bindings on
        // disk are unreadable.
        if remote::decode_key(&host_public_key).is_err()
            || remote::decode_key(&pairing_public_key).is_err()
            || remote::decode_key(&installation_public_key).is_err()
        {
            return Err(LearnBindingError::InvalidKey("Invalid public key"));
        }
        if !trust
            .devices
            .iter()
            .any(|device| device.public_key == pairing_public_key)
        {
            return Err(LearnBindingError::DeviceNotTrusted);
        }
        self.record_in_memory_binding(
            &host_public_key,
            &pairing_public_key,
            &installation_public_key,
        )?;
        if liveness
            .as_ref()
            .is_some_and(|liveness| !liveness.is_live())
        {
            return Err(LearnBindingError::Cancelled);
        }
        let (receipt, _, outcome) = self
            .enqueue_save(
                SaveRequest {
                    host_generation,
                    host_public_key: Some(host_public_key.clone()),
                    trust,
                    root,
                    is_reset: false,
                    require_revocations_writable: false,
                    target_revoke_key: None,
                    binding_change: Some((
                        pairing_public_key.clone(),
                        installation_public_key.clone(),
                    )),
                    binding_liveness: liveness,
                    #[cfg(test)]
                    allow_test_gate: true,
                },
                false,
            )
            .await
            .map_err(|_| LearnBindingError::Unreadable("Trust writer failed"))?
            .map_err(|err| match err {
                PersistError::Binding(err) => err,
                PersistError::Io(reason) => LearnBindingError::Unreadable(reason),
            })?;
        if receipt.durable_revoked_keys.contains(&pairing_public_key)
            || self.is_key_restricted(&host_public_key, &pairing_public_key)
        {
            return Err(LearnBindingError::KeyRevoked);
        }
        match outcome {
            Some(LearnOutcome::AlreadyBound) => Ok((
                LearnOutcome::AlreadyBound,
                receipt.wrote_disk.then_some(receipt),
            )),
            Some(LearnOutcome::Inserted) if receipt.wrote_disk => {
                Ok((LearnOutcome::Inserted, Some(receipt)))
            }
            _ => Err(LearnBindingError::KeyRevoked),
        }
    }

    pub(super) fn reconcile_receipt(
        &self,
        receipt: &SaveReceipt,
        machine: &mut Machine,
    ) -> ReconcileOutcome {
        if !receipt.wrote_disk || receipt.host_generation != machine.identity_generation {
            return ReconcileOutcome::default();
        }
        let mut changed = false;
        let mut private_match_changed = false;
        if !receipt.durable_revoked_keys.is_empty() {
            let before = machine.trust.devices.len();
            machine
                .trust
                .devices
                .retain(|d| !receipt.durable_revoked_keys.contains(&d.public_key));
            if machine.trust.devices.len() != before {
                changed = true;
                private_match_changed = true;
            }
        }
        if receipt.revision >= machine.trust_reconciled_revision {
            machine.trust_reconciled_revision = receipt.revision;
            if receipt.private_match_changed {
                private_match_changed = true;
            }
            if let Some(ref revocations) = receipt.updated_revocations {
                if machine.trust.revocations != *revocations {
                    machine.trust.revocations = revocations.clone();
                    changed = true;
                    private_match_changed = true;
                }
            }
            if let Some(ref bindings) = receipt.updated_bindings {
                if machine.trust.installation_bindings != *bindings {
                    machine.trust.installation_bindings = bindings.clone();
                    changed = true;
                    private_match_changed = true;
                }
            }
            if let Some(ref extra) = receipt.updated_extra {
                if machine.trust.extra != *extra {
                    machine.trust.extra = extra.clone();
                    changed = true;
                }
            }
        }
        if let Some(host_pub) = machine.host_public_key() {
            if let FieldState::Valid(rev) = machine.trust.parse_revocations(&host_pub) {
                let before = machine.trust.devices.len();
                machine
                    .trust
                    .devices
                    .retain(|d| !rev.revoked_keys.contains(&d.public_key));
                if machine.trust.devices.len() != before {
                    changed = true;
                    private_match_changed = true;
                }
            }
        }
        ReconcileOutcome {
            changed,
            private_match_changed,
        }
    }

    pub async fn invalidate_pending(
        self: &Arc<Self>,
        machine: &Machine,
        mut trust: Trust,
        root: PathBuf,
        scope: PendingScope,
    ) -> Result<(Vec<String>, SaveReceipt), &'static str> {
        let removed: Vec<_> = self
            .unconfirmed
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, pending)| {
                !pending.confirmed
                    && match scope {
                        PendingScope::All => true,
                        PendingScope::Pin => pending.by_pin,
                        PendingScope::Link => !pending.by_pin,
                    }
            })
            .map(|(public_key, _)| public_key.clone())
            .collect();
        if removed.is_empty() {
            // Drain already-queued dirty writes (such as a fifth failed PIN or a queued rollback)
            // WITHOUT raising `latest_restrictive_revision` and WITHOUT rewriting remote-trust.json
            // on untouched never-hosted, idle, or recovery profiles.
            loop {
                let notified = self.idle_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.in_flight_writes.load(Ordering::Acquire) == 0 {
                    break;
                }
                notified.await;
            }
            let writes = self.clone();
            let host_generation = machine.identity_generation;
            let revision = self.issued.load(Ordering::Relaxed);
            tokio::task::spawn_blocking(move || {
                let _guard = writes.saved.lock();
            })
            .await
            .map_err(|_| "Trust writer failed")?;
            return Ok((Vec::new(), SaveReceipt::skipped(host_generation, revision)));
        }
        trust
            .devices
            .retain(|device| !removed.contains(&device.public_key));
        // Order any older rollback or metadata snapshots behind this restrictive invalidation.
        let (receipt, _) = self
            .job_for_machine(machine, trust, root, true)
            .await
            .map_err(|_| "Trust writer failed")??;
        self.unconfirmed
            .lock()
            .unwrap()
            .retain(|public_key, _| !removed.contains(public_key));
        Ok((removed, receipt))
    }

    pub async fn next(&self) -> Completion {
        self.rx
            .lock()
            .await
            .recv()
            .await
            .expect("trust writer owns sender")
    }

    pub async fn next_receipt(&self) -> SaveReceipt {
        self.receipt_rx
            .lock()
            .await
            .recv()
            .await
            .expect("trust writer owns receipt sender")
    }

    pub fn complete(
        self: &Arc<Self>,
        completion: Completion,
        routes: Option<&mut Channels>,
        machine: &mut Machine,
        pairing_window: &PairingWindow,
        root: &Path,
        events: &crate::events::EventChannel,
    ) {
        self.complete_in_pools(
            completion,
            routes,
            None,
            machine,
            pairing_window,
            root,
            events,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn complete_in_pools(
        self: &Arc<Self>,
        mut completion: Completion,
        relay_routes: Option<&mut Channels>,
        direct_routes: Option<&mut Channels>,
        machine: &mut Machine,
        pairing_window: &PairingWindow,
        root: &Path,
        events: &crate::events::EventChannel,
    ) -> ReconcileOutcome {
        let outcome = completion
            .receipt
            .as_ref()
            .map(|receipt| self.reconcile_receipt(receipt, machine))
            .unwrap_or_default();
        let Completion {
            channel, instance, ..
        } = completion;
        let host_pub = machine.host_public_key();
        let present = match &completion.result {
            Ok(AuthorizedStep::Open { public_key, .. }) => {
                let not_restricted = host_pub
                    .as_deref()
                    .is_none_or(|hp| !self.is_key_restricted(hp, public_key));
                let not_revoked = host_pub
                    .as_deref()
                    .is_none_or(|hp| !machine.trust.is_key_revoked(hp, public_key));
                not_restricted
                    && not_revoked
                    && machine
                        .trust
                        .devices
                        .iter()
                        .any(|d| d.public_key == *public_key)
            }
            _ => true,
        };
        let mut current = completion.host_generation == machine.identity_generation
            && completion
                .pairing_generation
                .is_none_or(|generation| generation == machine.pairing_generation)
            && completion
                .pin_generation
                .is_none_or(|generation| generation == machine.pin_generation)
            && completion
                .link_generation
                .is_none_or(|generation| generation == machine.link_generation);
        if let Some((device, Some(token))) = &completion.paired {
            let mut unconfirmed = self.unconfirmed.lock().unwrap();
            let pending = unconfirmed
                .get_mut(&device.public_key)
                .filter(|p| p.instance == *token);
            current &= pending.is_some();
            let mut rollback = false;
            let mut finished = false;
            if let Some(pending) = pending {
                pending.confirmed |= current && completion.saved && present;
                pending.count -= 1;
                finished = pending.count == 0;
                rollback = finished && !pending.confirmed;
            }
            if finished {
                unconfirmed.remove(&device.public_key);
            }
            if rollback {
                machine
                    .trust
                    .devices
                    .retain(|d| d.public_key != device.public_key);
                let job =
                    self.job_for_machine(machine, machine.trust.clone(), root.to_path_buf(), true);
                tokio::spawn(async move {
                    let _ = job.await;
                });
            }
        }
        if !completion.saved {
            log::warn!("remote channel {channel}: could not save trust");
        }
        if !completion.saved || !present || !current {
            if let Some(window_generation) = completion.window_generation {
                pairing_window.abort_commit(window_generation);
            }
            completion.result = Err(Reject::BadHandshake);
        } else if let Some((device, _)) = &completion.paired {
            let consumed_window = completion.window_generation.is_some();
            if let Some(window_generation) = completion.window_generation {
                pairing_window.consume_success(window_generation);
            }
            events.emit(
                "remote/paired",
                &serde_json::json!({
                    "name": device.name,
                    "fingerprint": device.fingerprint,
                    "consumed_window": consumed_window,
                }),
            );
        }
        let owner = relay_routes
            .filter(|r| {
                r.entries
                    .get(&channel)
                    .is_some_and(|entry| entry.instance == instance)
            })
            .or_else(|| {
                direct_routes.filter(|r| {
                    r.entries
                        .get(&channel)
                        .is_some_and(|entry| entry.instance == instance)
                })
            });
        let Some(routes) = owner else {
            return outcome;
        };
        let linger = routes.linger.clone();
        let decision = match completion.result {
            Ok(AuthorizedStep::Open {
                transport,
                context,
                reply,
                fingerprint,
                public_key,
            }) => {
                let linger_token = linger.token(&fingerprint);
                Decision::Open {
                    transport,
                    context,
                    reply,
                    name: machine
                        .trust
                        .devices
                        .iter()
                        .find(|device| device.public_key == public_key)
                        .map(|device| device.name.clone())
                        .unwrap_or_default(),
                    fingerprint,
                    linger_token,
                }
            }
            Ok(AuthorizedStep::Reply(response)) => Decision::Reply(response),
            Err(reason) => {
                log::info!(
                    "remote channel {channel}: handshake rejected ({})",
                    reason.reason()
                );
                Decision::Reject(reason)
            }
        };
        let _ = completion.reply.send(decision);
        outcome
    }
}
impl Drop for Channels {
    fn drop(&mut self) {
        for (channel, entry) in &self.entries {
            entry.abort.abort();
            log::info!(
                "remote channel {channel} closed (route closed), device {}",
                entry.fingerprint.as_deref().unwrap_or("unpaired")
            );
        }
    }
}
impl Channels {
    pub fn new(
        writes: Arc<TrustWrites>,
        companion: Arc<std::sync::OnceLock<Arc<dyn crate::companion::core::Core>>>,
        linger: Arc<crate::companion::LingerStore>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(64);
        Self {
            entries: HashMap::new(),
            tx,
            rx,
            writes,
            companion,
            linger,
            initialize_slots: Arc::new(Semaphore::new(MAX_CHANNELS)),
            initialize_timeout: crate::companion::INITIALIZE_TIMEOUT,
            endpoint_provider: Arc::new(|| (None, None)),
            route_usage_recorder: None,
            next_direct_id: 1,
            features: crate::companion::FEATURES.to_vec(),
        }
    }
    pub fn set_endpoint_provider(&mut self, provider: DirectEndpointProvider) {
        self.endpoint_provider = provider;
    }
    pub fn set_route_usage_recorder(&mut self, recorder: Option<RouteUsageRecorder>) {
        self.route_usage_recorder = recorder;
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn clear(&mut self) {
        for (channel, entry) in self.entries.drain() {
            entry.abort.abort();
            log::info!(
                "remote channel {channel} closed (route cleared), device {}",
                entry.fingerprint.as_deref().unwrap_or("unpaired")
            );
        }
    }
    fn next_direct_channel_id(&mut self) -> u32 {
        loop {
            let id = self.next_direct_id;
            self.next_direct_id = self.next_direct_id.wrapping_add(1);
            if self.next_direct_id == 0 {
                self.next_direct_id = 1;
            }
            if id != 0 && !self.entries.contains_key(&id) {
                return id;
            }
        }
    }
    fn base_welcome(&self, machine: &Machine) -> companion::Welcome {
        companion::Welcome {
            version: companion::VERSION,
            name: machine
                .status
                .host_name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| machine.host.hostname.clone()),
            runner_version: machine.host.runner_version.clone(),
            platform: machine.host.platform.clone(),
            features: self.features.iter().map(|name| (*name).into()).collect(),
            lan: None,
            tailscale: None,
        }
    }
    #[cfg(test)]
    pub(super) fn set_initialize_timeout(&mut self, timeout: Duration) {
        self.initialize_timeout = timeout;
    }
    pub fn open(&mut self, id: u32, machine: &Machine) -> Result<(), Reject> {
        if id == 0 || self.entries.contains_key(&id) {
            return Err(Reject::BadHandshake);
        }
        if self.entries.len() == MAX_CHANNELS {
            return Err(Reject::Busy);
        }
        let (input, rx) = mpsc::unbounded_channel();
        let (closing, closing_rx) = oneshot::channel();
        let budget = Arc::new(Semaphore::new(companion::MAX_MESSAGE_SIZE));
        let tx = self.tx.clone();
        let instance = self.writes.issued.fetch_add(1, Ordering::Relaxed) + 1;
        let deadline = Instant::now() + Duration::from_secs(30);
        let welcome = self.base_welcome(machine);
        let endpoint_provider = self.endpoint_provider.clone();
        let companion = self.companion.clone();
        let linger = self.linger.clone();
        let initialize_slots = self.initialize_slots.clone();
        let initialize_timeout = self.initialize_timeout;
        let sink = ChannelSink::Relay {
            channel: id,
            instance,
            tx: tx.clone(),
        };
        let task = tokio::spawn(async move {
            let result = AssertUnwindSafe(serve(
                id,
                instance,
                rx,
                closing_rx,
                &tx,
                sink,
                deadline,
                initialize_timeout,
                welcome,
                endpoint_provider,
                companion,
                linger,
                initialize_slots,
                None,
            ))
            .catch_unwind()
            .await;
            let reason = match result {
                Ok(Ok(())) => "closed",
                Ok(Err(reason)) => reason,
                Err(_) => "task failed",
            };
            let _ = tx
                .send(Event::Finished {
                    channel: id,
                    instance,
                    reason,
                })
                .await;
        });
        self.entries.insert(
            id,
            Entry {
                instance,
                route: RouteKind::Relay,
                input: Some(input),
                closing: Some(closing),
                alive: CancelOnDrop(CancellationToken::new()),
                budget,
                abort: task.abort_handle(),
                pair: None,
                fingerprint: None,
                public_key: None,
                ready: false,
                deadline,
            },
        );
        Ok(())
    }

    pub fn open_direct(&mut self, accepted: AcceptedDirect, machine: &Machine) {
        if self.entries.len() >= MAX_CHANNELS {
            let AcceptedDirect {
                stream,
                open_guard,
                handshake_guard,
                ..
            } = accepted;
            tokio::spawn(async move {
                let _guards = (open_guard, handshake_guard);
                super::direct_listener::reject_busy(stream).await;
            });
            return;
        }
        let id = self.next_direct_channel_id();
        let AcceptedDirect {
            stream,
            route,
            deadline,
            binding_cancel: _,
            open_guard,
            handshake_guard,
        } = accepted;
        let (input, rx) = mpsc::unbounded_channel();
        let (closing, closing_rx) = oneshot::channel();
        let budget = Arc::new(Semaphore::new(companion::MAX_MESSAGE_SIZE));
        let tx = self.tx.clone();
        let instance = self.writes.issued.fetch_add(1, Ordering::Relaxed) + 1;
        let welcome = self.base_welcome(machine);
        let endpoint_provider = self.endpoint_provider.clone();
        let companion = self.companion.clone();
        let linger = self.linger.clone();
        let initialize_slots = self.initialize_slots.clone();
        let initialize_timeout = self.initialize_timeout;
        // Move the sole `input` sender into the direct reader task so peer Close/EOF/error
        // closes `rx` and ends `serve` immediately instead of stranding an idle connection.
        let feed_input = input;
        let feed_budget = budget.clone();
        let task = tokio::spawn(async move {
            let _open_guard = open_guard;
            let (writer_tx, writer_rx) = mpsc::channel::<Message>(64);
            let (reader_task, writer_task) =
                super::direct_listener::pump_direct_ws(stream, writer_rx, move |frame| {
                    let Ok(permit) = feed_budget
                        .clone()
                        .try_acquire_many_owned((frame.len() + 64) as u32)
                    else {
                        return false;
                    };
                    feed_input
                        .send(QueuedFrame {
                            frame,
                            _permit: permit,
                        })
                        .is_ok()
                })
                .await;
            struct AbortPair(AbortHandle, AbortHandle);
            impl Drop for AbortPair {
                fn drop(&mut self) {
                    self.0.abort();
                    self.1.abort();
                }
            }
            let _io_guard = AbortPair(reader_task.abort_handle(), writer_task.abort_handle());
            let sink = ChannelSink::Direct { tx: writer_tx };
            let result = AssertUnwindSafe(serve(
                id,
                instance,
                rx,
                closing_rx,
                &tx,
                sink,
                deadline,
                initialize_timeout,
                welcome,
                endpoint_provider,
                companion,
                linger,
                initialize_slots,
                Some(handshake_guard),
            ))
            .catch_unwind()
            .await;
            // `sink` was dropped inside `serve`, closing `writer_rx` so the writer
            // can flush any final Reject/Closing frame and WebSocket Close cleanly.
            reader_task.abort();
            let _ = tokio::time::timeout(Duration::from_millis(600), writer_task).await;
            let reason = match result {
                Ok(Ok(())) => "closed",
                Ok(Err(reason)) => reason,
                Err(_) => "task failed",
            };
            let _ = tx
                .send(Event::Finished {
                    channel: id,
                    instance,
                    reason,
                })
                .await;
        });
        self.entries.insert(
            id,
            Entry {
                instance,
                route,
                input: None,
                closing: Some(closing),
                alive: CancelOnDrop(CancellationToken::new()),
                budget,
                abort: task.abort_handle(),
                pair: None,
                fingerprint: None,
                public_key: None,
                ready: false,
                deadline,
            },
        );
    }
    pub fn route_of(&self, id: u32) -> Option<RouteKind> {
        self.entries.get(&id).map(|entry| entry.route)
    }
    pub fn has_any_route(&self, routes: &[RouteKind]) -> bool {
        self.entries
            .values()
            .any(|entry| routes.contains(&entry.route))
    }
    pub fn begin_closing(
        &mut self,
        reason: companion::ClosingReason,
    ) -> std::collections::HashSet<u32> {
        self.begin_closing_routes(&RouteKind::ALL, reason)
    }
    pub fn begin_closing_routes(
        &mut self,
        routes: &[RouteKind],
        reason: companion::ClosingReason,
    ) -> std::collections::HashSet<u32> {
        let mut pending = std::collections::HashSet::new();
        for (&id, entry) in &mut self.entries {
            if routes.contains(&entry.route) {
                entry.alive.0.cancel();
                if let Some(tx) = entry.closing.take() {
                    if tx.send(reason.clone()).is_ok() {
                        pending.insert(id);
                    }
                }
            }
        }
        pending
    }
    pub fn clear_routes(&mut self, routes: &[RouteKind]) {
        let ids: Vec<u32> = self
            .entries
            .iter()
            .filter(|(_, entry)| routes.contains(&entry.route))
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            self.closed(id);
        }
    }
    pub fn closed(&mut self, id: u32) {
        if let Some(entry) = self.entries.remove(&id) {
            entry.abort.abort();
            log::info!(
                "remote channel {id} closed, device {}",
                entry.fingerprint.as_deref().unwrap_or("unpaired")
            );
        }
    }
    pub fn feed(&mut self, id: u32, frame: &[u8]) -> bool {
        let Some(entry) = self.entries.get(&id) else {
            return true;
        };
        let Ok(permit) = entry
            .budget
            .clone()
            .try_acquire_many_owned((frame.len() + 64) as u32)
        else {
            self.closed(id);
            return false;
        };
        let Some(input) = &entry.input else {
            return true;
        };
        if input
            .send(QueuedFrame {
                frame: frame.to_vec(),
                _permit: permit,
            })
            .is_err()
        {
            self.closed(id);
            return false;
        }
        true
    }
    pub async fn next(&mut self) -> Event {
        self.rx
            .recv()
            .await
            .expect("channel event sender is owned by receiver")
    }

    #[cfg(test)]
    pub fn sync(&self, machine: &mut Machine) {
        sync_devices(machine, Some(self), None);
    }

    pub fn active_route_for_key(&self, public_key: &str) -> Option<RouteKind> {
        self.entries
            .values()
            .find(|entry| entry.ready && entry.public_key.as_deref() == Some(public_key))
            .map(|entry| entry.route)
    }

    pub fn companion_core(&self) -> Option<Arc<dyn crate::companion::core::Core>> {
        self.companion.get().cloned()
    }

    pub fn revoke_key(&mut self, public_key: &str) -> Vec<Message> {
        let ids: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.public_key.as_deref() == Some(public_key))
            .map(|(id, e)| (*id, e.route))
            .collect();
        ids.into_iter()
            .filter_map(|(id, route)| {
                self.closed(id);
                (route == RouteKind::Relay).then(|| close_message(id))
            })
            .collect()
    }

    pub fn revoke(&mut self, fingerprint: &str) -> Vec<Message> {
        let ids: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.fingerprint.as_deref() == Some(fingerprint))
            .map(|(id, e)| (*id, e.route))
            .collect();
        ids.into_iter()
            .filter_map(|(id, route)| {
                self.closed(id);
                (route == RouteKind::Relay).then(|| close_message(id))
            })
            .collect()
    }

    pub fn handle(
        &mut self,
        event: Event,
        machine: &mut Machine,
        pairing_window: &PairingWindow,
        root: &Path,
        clock: &Clock,
        events: &crate::events::EventChannel,
    ) -> Option<Message> {
        match event {
            Event::Authenticated {
                channel,
                instance,
                kind,
            } => {
                let entry = self
                    .entries
                    .get_mut(&channel)
                    .filter(|entry| entry.instance == instance && !entry.ready)?;
                let route = entry.route;
                let fingerprint = entry.fingerprint.as_ref()?;
                let public_key = entry.public_key.as_ref()?;
                if let Some(host_pub) = machine.host_public_key() {
                    if self.writes.is_key_restricted(&host_pub, public_key)
                        || machine.trust.is_key_revoked(&host_pub, public_key)
                    {
                        self.closed(channel);
                        return (route == RouteKind::Relay).then(|| close_message(channel));
                    }
                }
                let device = machine
                    .trust
                    .devices
                    .iter_mut()
                    .find(|device| &device.public_key == public_key)?;
                entry.ready = true;
                device.last_seen_at = clock.now();
                device.kind = kind;
                if let Some(recorder) = &self.route_usage_recorder {
                    (recorder)(route);
                }
                if let Ok(permit) = self.writes.slots.clone().try_acquire_owned() {
                    let job = self.writes.job_for_machine(
                        machine,
                        machine.trust.clone(),
                        root.to_path_buf(),
                        false,
                    );
                    tokio::spawn(async move {
                        let _permit = permit;
                        if !matches!(job.await, Ok(Ok(_))) {
                            log::warn!("remote channel: could not save last seen");
                        }
                    });
                }
                log::info!(
                    "remote channel {channel} opened ({}), device {fingerprint}",
                    route.as_str()
                );
                None
            }
            Event::Send {
                channel,
                instance,
                frame,
            } => self
                .entries
                .get(&channel)
                .filter(|entry| entry.instance == instance)
                .map(|_| ChannelSink::encode_relay(channel, &frame)),
            Event::Finished {
                channel,
                instance,
                reason,
            } => {
                if self.entries.get(&channel)?.instance != instance {
                    return None;
                }
                let entry = self.entries.remove(&channel)?;
                log::info!(
                    "remote channel {channel} closed ({reason}), device {}",
                    entry.fingerprint.as_deref().unwrap_or("unpaired")
                );
                (entry.route == RouteKind::Relay).then(|| close_message(channel))
            }
            Event::InstallationProof {
                channel,
                instance,
                context,
                proof,
                cancel,
                deadline,
                reply,
            } => {
                let Some(entry) = self
                    .entries
                    .get(&channel)
                    .filter(|entry| entry.instance == instance && entry.ready)
                else {
                    let _ = reply.send(Err((
                        companion::ErrorCode::Failed,
                        "Installation proof is no longer valid for this channel.",
                    )));
                    return None;
                };
                let liveness = ProofLiveness {
                    channel: entry.alive.0.clone(),
                    request: cancel,
                    deadline,
                };
                let Some(pairing_key) = entry.public_key.clone() else {
                    let _ = reply.send(Err((
                        companion::ErrorCode::Failed,
                        "Installation proof requires an authenticated pairing key.",
                    )));
                    return None;
                };
                let Some(host_key) = machine
                    .identity
                    .as_ref()
                    .and_then(|identity| identity.host_key().ok())
                else {
                    let _ = reply.send(Err((
                        companion::ErrorCode::Failed,
                        "Host identity is unavailable.",
                    )));
                    return None;
                };
                let host_pub = remote::encode_key(&host_key.public);
                if host_key.public.as_slice() != context.host_public_key
                    || remote::encode_key(&context.client_pairing_public_key) != pairing_key
                {
                    let _ = reply.send(Err((
                        companion::ErrorCode::BadRequest,
                        "Installation proof context does not match this channel.",
                    )));
                    return None;
                }
                if self.writes.is_key_restricted(&host_pub, &pairing_key)
                    || machine.trust.is_key_revoked(&host_pub, &pairing_key)
                    || !machine
                        .trust
                        .devices
                        .iter()
                        .any(|d| d.public_key == pairing_key)
                {
                    let _ = reply.send(Err((
                        companion::ErrorCode::Failed,
                        "Paired device is no longer trusted.",
                    )));
                    return None;
                }
                let verified = match channel::verify_installation_proof(
                    NoiseKeys {
                        private: &host_key.private,
                        fixed_ephemeral: None,
                    },
                    &context,
                    &proof,
                ) {
                    Ok(verified) => verified,
                    Err(_) => {
                        let _ = reply.send(Err((
                            companion::ErrorCode::BadRequest,
                            "Installation proof verification failed.",
                        )));
                        return None;
                    }
                };
                let installation_pub = remote::encode_key(verified.installation_public_key());
                let reply_bytes = *verified.reply();
                // Record verified, non-conflicting evidence synchronously before yielding or
                // checking writer slot capacity so an immediate same-turn Revoke or saturated
                // writer still preserves the verified installation block.
                if let Err(err) =
                    self.writes
                        .record_in_memory_binding(&host_pub, &pairing_key, &installation_pub)
                {
                    let msg = match err {
                        LearnBindingError::ConflictingBinding => {
                            "Installation proof conflicts with an earlier binding."
                        }
                        _ => "Could not record installation identity.",
                    };
                    let _ = reply.send(Err((companion::ErrorCode::Failed, msg)));
                    return None;
                }
                if !liveness.is_live() {
                    let _ = reply.send(Err((
                        companion::ErrorCode::Failed,
                        "Installation proof was cancelled.",
                    )));
                    return None;
                }
                let Ok(permit) = self.writes.slots.clone().try_acquire_owned() else {
                    let _ = reply.send(Err((
                        companion::ErrorCode::Failed,
                        "Host trust writer is busy.",
                    )));
                    return None;
                };
                let writes = self.writes.clone();
                let host_generation = machine.identity_generation;
                let trust_snapshot = machine.trust.clone();
                let save_root = root.to_path_buf();
                tokio::spawn(async move {
                    let _permit = permit;
                    let outcome = writes
                        .learn_installation_binding_with_liveness(
                            host_generation,
                            host_pub,
                            pairing_key,
                            installation_pub,
                            trust_snapshot,
                            save_root,
                            Some(liveness),
                        )
                        .await;
                    match outcome {
                        Ok((LearnOutcome::Inserted | LearnOutcome::AlreadyBound, _)) => {
                            let _ = reply.send(Ok(reply_bytes));
                        }
                        Err(_) => {
                            let _ = reply.send(Err((
                                companion::ErrorCode::Failed,
                                "Could not record installation identity.",
                            )));
                        }
                    }
                });
                None
            }
            Event::Handshake {
                channel,
                instance,
                frame,
                reply,
            } => {
                let entry = self
                    .entries
                    .get_mut(&channel)
                    .filter(|entry| entry.instance == instance)?;
                let previous = machine.trust.clone();
                let mut paired: Option<PairedMeta> = None;
                let mut unconfirmed = self.writes.unconfirmed.lock().unwrap();
                let result = authorize(
                    entry,
                    &frame,
                    machine,
                    pairing_window,
                    clock,
                    &mut paired,
                    &unconfirmed,
                    &self.writes,
                );
                let mut pairing = None;
                if let Ok(AuthorizedStep::Open {
                    fingerprint,
                    public_key,
                    ..
                }) = &result
                {
                    entry.fingerprint = Some(fingerprint.clone());
                    entry.public_key = Some(public_key.clone());
                    if let Some(meta) = paired {
                        let token = if !previous.devices.iter().any(|d| d.public_key == *public_key)
                        {
                            unconfirmed.insert(
                                public_key.clone(),
                                PendingDevice {
                                    instance,
                                    count: 1,
                                    confirmed: false,
                                    by_pin: meta.by_pin,
                                },
                            );
                            Some(instance)
                        } else {
                            unconfirmed.get_mut(public_key).map(|pending| {
                                pending.count += 1;
                                pending.instance
                            })
                        };
                        let device = machine
                            .trust
                            .devices
                            .iter()
                            .find(|d| d.public_key == *public_key)
                            .unwrap();
                        pairing = Some((device.clone(), token));
                    }
                }
                drop(unconfirmed);
                let needs_save = paired.is_some()
                    || machine.trust.devices != previous.devices
                    || machine.trust.failed_pins != previous.failed_pins
                    || machine.trust.pin_locked != previous.pin_locked;
                let mut completion = Completion {
                    channel,
                    instance,
                    reply,
                    result,
                    saved: !needs_save,
                    receipt: None,
                    paired: pairing,
                    host_generation: machine.identity_generation,
                    pairing_generation: paired.map(|_| machine.pairing_generation),
                    pin_generation: paired
                        .filter(|meta| meta.by_pin)
                        .map(|_| machine.pin_generation),
                    link_generation: paired
                        .filter(|meta| !meta.by_pin)
                        .map(|_| machine.link_generation),
                    window_generation: paired.and_then(|meta| meta.window_generation),
                    _permit: None,
                };
                if needs_save {
                    if let Ok(permit) = self.writes.slots.clone().try_acquire_owned() {
                        completion._permit = Some(permit);
                        let job = self.writes.job_for_machine(
                            machine,
                            machine.trust.clone(),
                            root.to_path_buf(),
                            false,
                        );
                        let tx = self.writes.tx.clone();
                        tokio::spawn(async move {
                            match job.await {
                                Ok(Ok((receipt, _))) => {
                                    completion.saved = receipt.wrote_disk;
                                    completion.receipt = Some(receipt);
                                }
                                _ => {
                                    completion.saved = false;
                                }
                            }
                            let _ = tx.send(completion).await;
                        });
                        return None;
                    }
                }
                self.writes.clone().complete(
                    completion,
                    Some(self),
                    machine,
                    pairing_window,
                    root,
                    events,
                );
                None
            }
        }
    }
}

#[derive(Clone, Copy)]
struct PairedMeta {
    by_pin: bool,
    window_generation: Option<u64>,
}

fn random_cpace_scalar() -> [u8; 32] {
    let mut scalar: [u8; 32] = rand::random();
    scalar[31] &= 15;
    while scalar == [0; 32] {
        scalar = rand::random();
        scalar[31] &= 15;
    }
    scalar
}

enum AuthorizedStep {
    Reply(Vec<u8>),
    Open {
        transport: Box<Transport>,
        context: HandshakeContext,
        reply: Option<Vec<u8>>,
        fingerprint: String,
        public_key: String,
    },
}

impl std::fmt::Debug for AuthorizedStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reply(_) => f.write_str("AuthorizedStep::Reply([redacted])"),
            Self::Open { .. } => f.write_str("AuthorizedStep::Open([redacted])"),
        }
    }
}

type Authorized = Result<AuthorizedStep, Reject>;
#[allow(clippy::too_many_arguments)]
fn authorize(
    entry: &mut Entry,
    frame: &[u8],
    machine: &mut Machine,
    pairing_window: &PairingWindow,
    clock: &Clock,
    paired: &mut Option<PairedMeta>,
    unconfirmed: &HashMap<String, PendingDevice>,
    writes: &TrustWrites,
) -> Authorized {
    if Instant::now() >= entry.deadline {
        return Err(Reject::BadHandshake);
    }
    match entry.pair.take() {
        Some(ActivePair::Pin {
            pair,
            pairing_generation,
            pin_generation,
        }) => {
            if pairing_generation != machine.pairing_generation
                || pin_generation != machine.pin_generation
            {
                return Err(Reject::BadHandshake);
            }
            if machine.trust.pin_locked {
                return Err(Reject::PinLocked);
            }
            match pair.finish_with_context(frame) {
                Ok((transport, device, context)) => {
                    let host_pub = machine.host_public_key().ok_or(Reject::BadHandshake)?;
                    let encoded = remote::encode_key(&device.public_key);
                    if writes.is_key_restricted(&host_pub, &encoded) {
                        return Err(Reject::BadHandshake);
                    }
                    machine
                        .trust
                        .record_paired_pin_for_host(
                            Some(&host_pub),
                            &device.public_key,
                            device.name,
                            clock.now(),
                        )
                        .map_err(|_| Reject::BadHandshake)?;
                    *paired = Some(PairedMeta {
                        by_pin: true,
                        window_generation: None,
                    });
                    Ok(AuthorizedStep::Open {
                        transport: Box::new(transport),
                        context,
                        reply: None,
                        fingerprint: remote::fingerprint(&device.public_key),
                        public_key: encoded,
                    })
                }
                Err(Reject::WrongPin) => {
                    machine.trust.record_failed_pin();
                    Err(if machine.trust.pin_locked {
                        Reject::PinLocked
                    } else {
                        Reject::WrongPin
                    })
                }
                Err(reason) => Err(reason),
            }
        }
        Some(ActivePair::Link {
            pair,
            pairing_generation,
            link_generation,
            window_generation: win_gen,
        }) => {
            match pairing_window.check_finish(win_gen) {
                FinishGate::Allow => {}
                FinishGate::Replaced => return Err(Reject::WrongPin),
                FinishGate::Closed => return Err(Reject::NoPin),
            }
            if pairing_generation != machine.pairing_generation
                || link_generation != machine.link_generation
            {
                return Err(Reject::BadHandshake);
            }
            match pair.finish_with_context(frame) {
                Ok((transport, device, context)) => {
                    let host_pub = machine.host_public_key().ok_or(Reject::BadHandshake)?;
                    let encoded = remote::encode_key(&device.public_key);
                    if writes.is_key_restricted(&host_pub, &encoded) {
                        return Err(Reject::BadHandshake);
                    }
                    pairing_window.begin_commit(win_gen)?;
                    if machine
                        .trust
                        .record_paired_for_host(
                            Some(&host_pub),
                            &device.public_key,
                            device.name,
                            clock.now(),
                        )
                        .is_err()
                    {
                        pairing_window.abort_commit(win_gen);
                        return Err(Reject::BadHandshake);
                    }
                    *paired = Some(PairedMeta {
                        by_pin: false,
                        window_generation: Some(win_gen),
                    });
                    Ok(AuthorizedStep::Open {
                        transport: Box::new(transport),
                        context,
                        reply: None,
                        fingerprint: remote::fingerprint(&device.public_key),
                        public_key: encoded,
                    })
                }
                Err(Reject::WrongPin) => {
                    pairing_window.record_failure(win_gen);
                    Err(Reject::WrongPin)
                }
                Err(reason) => Err(reason),
            }
        }
        None => match frame.first() {
            // 0.21-compatible PIN opener (0x03): relay only; direct listeners refuse
            // before touching host identity, trust, Noise, or CPace.
            Some(3) => {
                if entry.route != RouteKind::Relay {
                    return Err(Reject::BadHandshake);
                }
                let identity = machine.identity.as_ref().ok_or(Reject::NoPin)?;
                let pin = identity.pin.as_ref().ok_or(Reject::NoPin)?;
                if machine.trust.pin_locked {
                    return Err(Reject::PinLocked);
                }
                let key = identity.host_key().map_err(|_| Reject::BadHandshake)?;
                let keys = NoiseKeys {
                    private: &key.private,
                    fixed_ephemeral: None,
                };
                let (pair, reply) = HostPair::start(keys, &pin.0, frame, random_cpace_scalar())?;
                entry.pair = Some(ActivePair::Pin {
                    pair,
                    pairing_generation: machine.pairing_generation,
                    pin_generation: machine.pin_generation,
                });
                Ok(AuthorizedStep::Reply(reply))
            }
            // One-time link/QR opener (0x08): allowed on every route while a pairing window
            // is open, independent of PIN configuration or PIN lock state.
            Some(8) => {
                let (secret, win_gen) = pairing_window.secret_if_open().ok_or(Reject::NoPin)?;
                let identity = machine.identity.as_ref().ok_or(Reject::NoPin)?;
                let key = identity.host_key().map_err(|_| Reject::BadHandshake)?;
                let keys = NoiseKeys {
                    private: &key.private,
                    fixed_ephemeral: None,
                };
                let (pair, reply) =
                    HostPair::start_link(keys, &secret.0, frame, random_cpace_scalar())?;
                entry.pair = Some(ActivePair::Link {
                    pair,
                    pairing_generation: machine.pairing_generation,
                    link_generation: machine.link_generation,
                    window_generation: win_gen,
                });
                Ok(AuthorizedStep::Reply(reply))
            }
            Some(1) => {
                let identity = machine.identity.as_ref().ok_or(Reject::NoPin)?;
                let key = identity.host_key().map_err(|_| Reject::BadHandshake)?;
                let host_pub = remote::encode_key(&key.public);
                let keys = NoiseKeys {
                    private: &key.private,
                    fixed_ephemeral: None,
                };
                let (transport, accept, public, context) =
                    channel::connect_with_context(keys, frame, |client_key| {
                        let encoded = remote::encode_key(client_key);
                        !writes.is_key_restricted(&host_pub, &encoded)
                            && !machine.trust.is_key_revoked(&host_pub, &encoded)
                            && machine.trust.devices.iter().any(|d| {
                                d.public_key == encoded
                                    && unconfirmed.get(&d.public_key).is_none_or(|p| p.confirmed)
                            })
                    })?;
                let encoded = remote::encode_key(&public);
                let fingerprint = remote::fingerprint(&public);
                Ok(AuthorizedStep::Open {
                    transport: Box::new(transport),
                    context,
                    reply: Some(accept),
                    fingerprint,
                    public_key: encoded,
                })
            }
            _ => Err(Reject::BadHandshake),
        },
    }
}

pub(super) fn close_message(channel: u32) -> Message {
    Message::Text(
        serde_json::to_string(&Control::CloseChannel { channel })
            .unwrap()
            .into(),
    )
}

pub(super) fn sync_devices(
    machine: &mut Machine,
    relay: Option<&Channels>,
    direct: Option<&Channels>,
) {
    for device in &mut machine.trust.devices {
        let route = direct
            .and_then(|pool| pool.active_route_for_key(&device.public_key))
            .or_else(|| relay.and_then(|pool| pool.active_route_for_key(&device.public_key)));
        device.connected = route.is_some();
        device.connected_route = route;
    }
}

pub(super) fn transition(
    channels: &mut Option<Channels>,
    linger: &crate::companion::LingerStore,
    machine: &mut Machine,
    effects: &[super::machine::Effect],
    revoke: Option<&str>,
) -> Vec<Message> {
    transition_with_key(
        channels,
        linger,
        machine,
        effects,
        revoke.map(|fp| (fp, None)),
    )
}

pub(super) fn transition_with_key(
    channels: &mut Option<Channels>,
    linger: &crate::companion::LingerStore,
    machine: &mut Machine,
    effects: &[super::machine::Effect],
    revoke: Option<(&str, Option<&str>)>,
) -> Vec<Message> {
    let remote_off = machine.shutting_down
        || (matches!(
            machine.status.state,
            remote::RemoteState::Off
                | remote::RemoteState::Paused
                | remote::RemoteState::Stopped { .. }
        ) && matches!(machine.status.lan, remote::LanListenerStatus::Off)
            && matches!(
                machine.status.tailscale,
                remote::TailscaleListenerStatus::Off
            ));
    if remote_off {
        linger.drop_all();
    }
    if let Some((fingerprint, _)) = revoke {
        linger.revoke_device(fingerprint);
    }
    if effects.iter().any(|effect| {
        matches!(
            effect,
            super::machine::Effect::Close | super::machine::Effect::Connect
        )
    }) {
        *channels = None;
    }
    let frames = match (channels.as_mut(), revoke) {
        (Some(routes), Some((_, Some(public_key)))) => routes.revoke_key(public_key),
        (Some(routes), Some((fingerprint, None))) => routes.revoke(fingerprint),
        _ => Vec::new(),
    };
    sync_devices(machine, channels.as_ref(), None);
    frames
}

fn proof_error_message(
    id: u64,
    code: companion::ErrorCode,
    message: &'static str,
) -> companion::HostMessage {
    companion::HostMessage::Error(companion::ErrorMessage {
        id: Some(id),
        code,
        message: message.into(),
        versions: None,
        version_gate: None,
        worktree_error: None,
    })
}

#[allow(clippy::too_many_arguments)]
async fn serve(
    id: u32,
    instance: u64,
    mut input: mpsc::UnboundedReceiver<QueuedFrame>,
    mut closing_rx: oneshot::Receiver<companion::ClosingReason>,
    tx: &mpsc::Sender<Event>,
    sink: ChannelSink,
    deadline: Instant,
    initialize_timeout: Duration,
    mut welcome: companion::Welcome,
    endpoint_provider: DirectEndpointProvider,
    core: Arc<std::sync::OnceLock<Arc<dyn crate::companion::core::Core>>>,
    linger: Arc<crate::companion::LingerStore>,
    initialize_slots: Arc<Semaphore>,
    mut handshake_guard: Option<HandshakeGuard>,
) -> Result<(), &'static str> {
    let handshake = async {
        loop {
            let frame = input.recv().await.ok_or("route closed")?.frame;
            let (reply, rx) = oneshot::channel();
            tx.send(Event::Handshake {
                channel: id,
                instance,
                frame,
                reply,
            })
            .await
            .map_err(|_| "route closed")?;
            match rx.await.map_err(|_| "route closed")? {
                Decision::Reply(frame) => sink.send(frame).await?,
                Decision::Open {
                    transport,
                    context,
                    reply,
                    name,
                    fingerprint,
                    linger_token,
                } => {
                    if let Some(frame) = reply {
                        sink.send(frame).await?;
                    }
                    return Ok::<_, &'static str>(Some((
                        *transport,
                        context,
                        name,
                        fingerprint,
                        linger_token,
                    )));
                }
                Decision::Reject(reason) => {
                    sink.send(reason.frame()).await?;
                    return Ok(None);
                }
            }
        }
    };
    let transport = tokio::select! {
        biased;
        _ = &mut closing_rx => return Ok(()),
        result = tokio::time::timeout_at(deadline, handshake) => match result {
            Ok(result) => result?,
            Err(_) => {
                sink.send(Reject::BadHandshake.frame()).await?;
                return Err("handshake deadline");
            }
        },
    };
    let Some((transport, handshake_context, name, fingerprint, linger_token)) = transport else {
        return Ok(());
    };
    let mut records = Records::new(transport);
    let mut hello = false;
    let mut adapter = None;
    let mut pending = VecDeque::new();
    let mut queued = 0;
    let mut ending = false;
    let mut closing_closed = false;
    let mut proof_attempted = false;
    let mut pending_proof: Option<(
        u64,
        oneshot::Receiver<InstallationProofReply>,
        CancelOnDrop,
        Instant,
    )> = None;
    let supports_installation_proof = welcome
        .features
        .iter()
        .any(|feature| feature == companion::INSTALLATION_PROOF_FEATURE);
    loop {
        if let Some(adapter) = &mut adapter {
            crate::companion::Adapter::in_flight(adapter, records.queued_bytes());
        }
        if !records.sending() {
            let message = if let Some(message) = pending.pop_front() {
                queued -= Vec::<u8>::len(&message);
                Some(message)
            } else if !ending {
                if let Some(adapter) = &mut adapter {
                    crate::companion::Adapter::next_paced(
                        adapter,
                        records.send_credit() > 0,
                        records.output_paced(Instant::now().into_std()),
                        records.in_flight_cost(),
                    )
                    .await?
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(message) = message {
                records.queue(message).map_err(|_| "message too large")?;
            }
        }
        if let Some(frame) = records
            .next_frame_at(Instant::now().into_std())
            .map_err(|_| "invalid record")?
        {
            sink.send(frame).await?;
            continue;
        }
        if ending && !records.sending() && pending.is_empty() {
            return Ok(());
        }
        let proof_deadline = pending_proof.as_ref().map(|(_, _, _, d)| *d);
        let incoming = tokio::select! {
            biased;
            reason = &mut closing_rx, if !ending && !closing_closed => {
                pending_proof = None;
                match reason {
                    Ok(reason) => {
                        if hello && adapter.is_some() {
                            adapter = None;
                            pending.clear();
                            queued = 0;
                            let bytes = serde_json::to_vec(&companion::HostMessage::Closing(
                                companion::Closing { reason },
                            ))
                            .map_err(|_| "companion encoding failed")?;
                            queued += bytes.len();
                            pending.push_back(bytes);
                            ending = true;
                            continue;
                        }
                        return Ok(());
                    }
                    Err(_) => {
                        closing_closed = true;
                        continue;
                    }
                }
            }
            proof_done = async {
                match pending_proof.as_mut() {
                    Some((_, rx, _, _)) => rx.await,
                    None => std::future::pending().await,
                }
            }, if !ending && pending_proof.is_some() => {
                let (req_id, _, _cancel_guard, _) = pending_proof.take().unwrap();
                let message = match proof_done {
                    Ok(Ok(reply_bytes)) => {
                        match serde_json::to_value(companion::InstallationProofResult {
                            reply: companion::ProofBytes(reply_bytes),
                        }) {
                            Ok(result) => companion::HostMessage::Result(companion::ResultMessage {
                                id: req_id,
                                result,
                            }),
                            Err(_) => proof_error_message(
                                req_id,
                                companion::ErrorCode::Failed,
                                "Installation proof reply encoding failed.",
                            ),
                        }
                    }
                    Ok(Err((code, msg))) => proof_error_message(req_id, code, msg),
                    Err(_) => proof_error_message(
                        req_id,
                        companion::ErrorCode::Failed,
                        "Installation proof could not be processed.",
                    ),
                };
                if let Some(adapter) = &mut adapter {
                    // Optional proof replies must never close an active session if the output
                    // queue is momentarily saturated.
                    let _ = adapter.push(message);
                }
                None
            }
            _ = async {
                match proof_deadline {
                    Some(proof_deadline) => tokio::time::sleep_until(proof_deadline).await,
                    None => std::future::pending().await,
                }
            }, if !ending && proof_deadline.is_some() => {
                let (req_id, _, _cancel_guard, _) = pending_proof.take().unwrap();
                if let Some(adapter) = &mut adapter {
                    let _ = adapter.push(proof_error_message(
                        req_id,
                        companion::ErrorCode::Failed,
                        "Installation proof timed out.",
                    ));
                }
                None
            }
            _ = tokio::time::sleep_until(deadline), if !hello => return Err("hello deadline"),
            frame = input.recv() => Some(frame.ok_or("route closed")?.frame),
            changed = async {
                match &mut adapter { Some(adapter) => crate::companion::Adapter::changed(adapter).await, None => std::future::pending().await }
            }, if !ending => { changed?; None }
        };
        let Some(frame) = incoming else {
            continue;
        };
        if let Some(bytes) = records.receive(&frame).map_err(|_| "invalid record")? {
            if ending {
                records.handled();
                continue;
            }
            let response = if !hello {
                let companion::ClientMessage::Hello(greeting) =
                    companion::ClientMessage::decode(&bytes).map_err(|_| "hello required")?
                else {
                    return Err("hello required");
                };
                hello = true;
                match (companion::VersionRange { min: 1, max: 1 }).negotiate(&greeting.versions) {
                    Ok(_) => {
                        let _ = handshake_guard.take();
                        tx.send(Event::Authenticated {
                            channel: id,
                            instance,
                            kind: remote::DeviceKind::from_client(&greeting.client),
                        })
                        .await
                        .map_err(|_| "route closed")?;
                        let core = core.get().ok_or("core unavailable")?;
                        let permit = initialize_slots
                            .clone()
                            .try_acquire_owned()
                            .map_err(|_| "core unavailable")?;
                        let mut serving = if welcome
                            .features
                            .iter()
                            .any(|feature| feature == companion::TERMINAL_RESUME_FEATURE)
                        {
                            crate::companion::Adapter::with_linger(
                                core.clone(),
                                instance,
                                name.clone(),
                                linger.clone(),
                                fingerprint.clone(),
                                linger_token,
                            )
                        } else {
                            crate::companion::Adapter::new(core.clone(), instance, name.clone())
                        }
                        .map_err(|_| "core unavailable")?;
                        serving.set_initialize_timeout(initialize_timeout);
                        let initialized = tokio::select! {
                            biased;
                            _ = &mut closing_rx => return Ok(()),
                            result = serving.initialize_with_permit(Some(permit)) => result,
                        };
                        initialized?;
                        adapter = Some(serving);
                        let (lan, tailscale) = (endpoint_provider)();
                        welcome.lan = lan;
                        welcome.tailscale = tailscale;
                        Some(companion::HostMessage::Welcome(welcome.clone()))
                    }
                    Err(error) => {
                        ending = true;
                        Some(companion::HostMessage::Error(*error))
                    }
                }
            } else {
                match companion::ClientMessage::decode(&bytes) {
                    Err(error) => Some(companion::HostMessage::Error(*error)),
                    Ok(companion::ClientMessage::Hello(_)) => return Err("unexpected hello"),
                    Ok(companion::ClientMessage::InstallationProof(req)) => {
                        if !supports_installation_proof {
                            Some(proof_error_message(
                                req.id,
                                companion::ErrorCode::UnknownRequest,
                                "Unknown request.",
                            ))
                        } else if proof_attempted {
                            Some(proof_error_message(
                                req.id,
                                companion::ErrorCode::Failed,
                                "Installation proof has already been processed on this channel.",
                            ))
                        } else {
                            proof_attempted = true;
                            let (reply_tx, reply_rx) = oneshot::channel();
                            let proof_cancel = CancellationToken::new();
                            let proof_deadline_std =
                                std::time::Instant::now() + HOST_INSTALLATION_PROOF_DEADLINE;
                            let proof_deadline = Instant::now() + HOST_INSTALLATION_PROOF_DEADLINE;
                            match tx.try_send(Event::InstallationProof {
                                channel: id,
                                instance,
                                context: handshake_context.clone(),
                                proof: req.proof.0,
                                cancel: proof_cancel.clone(),
                                deadline: proof_deadline_std,
                                reply: reply_tx,
                            }) {
                                Ok(()) => {
                                    pending_proof = Some((
                                        req.id,
                                        reply_rx,
                                        CancelOnDrop(proof_cancel),
                                        proof_deadline,
                                    ));
                                    None
                                }
                                Err(_) => Some(proof_error_message(
                                    req.id,
                                    companion::ErrorCode::Failed,
                                    "Installation proof is temporarily unavailable.",
                                )),
                            }
                        }
                    }
                    Ok(message) => {
                        adapter
                            .as_mut()
                            .ok_or("hello required")?
                            .request(message)
                            .await?;
                        None
                    }
                }
            };
            if let Some(response) = response {
                if hello && !matches!(response, companion::HostMessage::Welcome(_)) {
                    if let Some(adapter) = &mut adapter {
                        adapter.push(response)?;
                        records.handled();
                        continue;
                    }
                }
                let bytes =
                    serde_json::to_vec(&response).map_err(|_| "companion encoding failed")?;
                queued += bytes.len();
                if queued + records.queued_bytes() > companion::MAX_MESSAGE_SIZE {
                    return Err("reply queue full");
                }
                pending.push_back(bytes);
            }
            records.handled();
        }
    }
}

#[cfg(test)]
mod tests;
