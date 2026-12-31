use super::{
    direct_listener::{AcceptedDirect, DirectSocketMeta, HandshakeGuard},
    machine::Machine,
    pairing_window::{FinishGate, PairingWindow},
    tailscale::{
        ScopeComparison, TailscaleIdentityUnavailable, TailscaleOwnerScope, TailscaleProvider,
        VerifiedLocalTailscale, VerifiedPeerNode,
    },
    trust::{
        FieldState, InstallationAdmissionCheck, LearnBindingError, LearnOutcome,
        MagicDnsCommitError, RollbackReconcileOutcome, SaveFencedError, TailscaleNodeId,
        TailscaleOwnerGrant, Trust,
    },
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

pub(super) struct VerifiedTailscaleHandshake {
    pub local: VerifiedLocalTailscale,
    pub peer: VerifiedPeerNode,
    pub binding_generation: u64,
}

impl VerifiedTailscaleHandshake {
    pub fn peer_node_id(&self) -> TailscaleNodeId {
        TailscaleNodeId {
            control_authority: self.local.scope.control_authority.clone(),
            tailnet_stable_id: self.local.scope.tailnet_stable_id.clone(),
            node_id: self.peer.stable_node_id.clone(),
        }
    }

    pub fn prologue(&self, operation: channel::TailscalePairOp) -> channel::TailscalePairPrologue {
        channel::TailscalePairPrologue {
            operation,
            tailnet_stable_id: self.local.scope.tailnet_stable_id.clone(),
            host_node_id: self.local.scope.self_node_id.clone(),
            client_node_id: self.peer.stable_node_id.clone(),
            owner_user_id: self.local.scope.owner_user_id,
        }
    }
}

pub(super) enum TailscaleHostDecision {
    PreviewReply(Vec<u8>),
    Reply(Vec<u8>),
    AwaitPreHelloProof {
        transport: Box<Transport>,
        context: HandshakeContext,
        device: channel::Identity,
        verified: Box<VerifiedTailscaleHandshake>,
        expected_revision: channel::TailscalePolicyRevision,
        binding_generation: u64,
    },
    RejectEncrypted {
        transport: Box<Transport>,
        reason: channel::TailscaleRejectReason,
    },
    RejectPlain(Reject),
    RejectTailscale(channel::TailscaleRejectReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PreHelloCommitError {
    /// Proven before `remote-trust.json` replacement: no device was written.
    ProvenNoWrite(channel::TailscaleRejectReason),
    /// Outcome is uncertain (a durable write may already have completed, or timeout/cancel/drop
    /// raced with commit). Host must close without sending a pre-commit refusal.
    Uncertain,
}

pub(super) type PreHelloProofResult = Result<
    (
        [u8; channel::INSTALLATION_PROOF_REPLY_LEN],
        String,
        String,
        crate::companion::LingerToken,
    ),
    PreHelloCommitError,
>;

#[derive(Clone, Default)]
pub(super) struct TailscaleChannelFeedback {
    pub confirmed_owner_change: bool,
    pub observed_local: Option<VerifiedLocalTailscale>,
    pub probe_failed: Option<TailscaleIdentityUnavailable>,
}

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
    TailscaleHandshake {
        channel: u32,
        instance: u64,
        frame: Vec<u8>,
        verified: Box<VerifiedTailscaleHandshake>,
        reply: oneshot::Sender<TailscaleHostDecision>,
    },
    TailscaleConfirmFinish {
        channel: u32,
        instance: u64,
        frame: Vec<u8>,
        reply: oneshot::Sender<TailscaleHostDecision>,
    },
    TailscalePreHelloProof {
        channel: u32,
        instance: u64,
        context: HandshakeContext,
        device: channel::Identity,
        proof: [u8; channel::INSTALLATION_PROOF_REQUEST_LEN],
        refreshed: Box<VerifiedTailscaleHandshake>,
        expected_revision: channel::TailscalePolicyRevision,
        binding_generation: u64,
        cancel: CancellationToken,
        deadline: std::time::Instant,
        reply: oneshot::Sender<PreHelloProofResult>,
    },
    TailscalePreHelloProofDone {
        channel: u32,
        instance: u64,
        result: Result<
            (
                SaveReceipt,
                [u8; channel::INSTALLATION_PROOF_REPLY_LEN],
                remote::PairedDevice,
            ),
            PreHelloCommitError,
        >,
        reply: oneshot::Sender<PreHelloProofResult>,
    },
    TailscaleConfirmedOwnerChange {
        channel: u32,
        instance: u64,
    },
    TailscaleLocalIdentityObserved {
        channel: u32,
        instance: u64,
        local: Box<VerifiedLocalTailscale>,
    },
    TailscaleLocalProbeFailed {
        channel: u32,
        instance: u64,
        err: TailscaleIdentityUnavailable,
    },
    TailscaleLocalTunnelUnavailable {
        channel: u32,
        instance: u64,
        local: Box<VerifiedLocalTailscale>,
        err: TailscaleIdentityUnavailable,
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
    Tailscale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PairingMethod {
    Pin,
    Link,
    MagicDns,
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
    TailscaleConfirm {
        host: channel::TailscaleConfirmHost,
        verified: Box<VerifiedTailscaleHandshake>,
        expected_revision: channel::TailscalePolicyRevision,
        binding_generation: u64,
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
    socket_meta: Option<DirectSocketMeta>,
    binding_cancel: Option<CancellationToken>,
    input: Option<mpsc::UnboundedSender<QueuedFrame>>,
    closing: Option<oneshot::Sender<companion::ClosingReason>>,
    alive: CancelOnDrop,
    budget: Arc<Semaphore>,
    abort: AbortHandle,
    pair: Option<ActivePair>,
    is_magicdns_pending: bool,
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
    tailscale_provider: Option<Arc<dyn TailscaleProvider>>,
    tailscale_feedback: VecDeque<TailscaleChannelFeedback>,
    next_direct_id: u32,
    pub(super) features: Vec<&'static str>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PendingRevoke {
    pub host_public_key: String,
    pub pairing_public_key: String,
    pub fingerprint: String,
    pub installation_public_key: Option<String>,
    pub tailscale_nodes: Vec<TailscaleNodeId>,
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
            .field("tailscale_nodes_count", &self.tailscale_nodes.len())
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
    pub tailscale_admission_changed: bool,
    pub committed_device: Option<remote::PairedDevice>,
    pub durable_revoked_keys: BTreeSet<String>,
    pub updated_revocations: Option<Option<serde_json::Value>>,
    pub updated_bindings: Option<Option<serde_json::Value>>,
    pub updated_extra: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ReconcileOutcome {
    pub changed: bool,
    pub private_match_changed: bool,
    pub tailscale_admission_changed: bool,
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
            .field(
                "tailscale_admission_changed",
                &self.tailscale_admission_changed,
            )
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
            tailscale_admission_changed: false,
            committed_device: None,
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
    /// Public `PairedDevice` rows durably added by `ConfirmAdmission` for the current host
    /// identity. Delayed public snapshots (`last_seen`, PIN/link, revoke of another key) merge
    /// non-revoked entries from here so an acknowledged MagicDNS pairing is never erased on disk.
    magicdns_added_devices: BTreeMap<String, remote::PairedDevice>,
    revocations: Option<serde_json::Value>,
    installation_bindings: Option<serde_json::Value>,
    extra: BTreeMap<String, serde_json::Value>,
}

struct TrustPolicyState {
    host_generation: u64,
    host_public_key: Option<String>,
    latest_restrictive_revision: u64,
    tailscale_policy_generation: u64,
    pending_grant_clear: Option<u64>,
    pending_grant_clear_failed: bool,
    durable_tailscale_grant: Option<TailscaleOwnerGrant>,
    tailscale_history_unreadable: bool,
    tailscale_reconciliation_pending: bool,
    pending_revokes: HashMap<(String, String), PendingRevoke>,
    durable_revoked_keys: HashSet<(String, String)>,
    durable_blocked_installations: HashSet<(String, String)>,
    durable_revoke_installations: HashMap<(String, String), String>,
    durable_blocked_nodes: HashSet<(String, TailscaleNodeId)>,
    durable_revoke_nodes: HashMap<(String, String), Vec<TailscaleNodeId>>,
    known_bindings: HashMap<(String, String), String>,
    durable_bindings: HashMap<(String, String), String>,
    known_nodes: HashMap<(String, String), Vec<TailscaleNodeId>>,
    durable_nodes: HashMap<(String, String), Vec<TailscaleNodeId>>,
}

impl Default for TrustPolicyState {
    fn default() -> Self {
        Self {
            host_generation: 0,
            host_public_key: None,
            latest_restrictive_revision: 0,
            tailscale_policy_generation: 1,
            pending_grant_clear: None,
            pending_grant_clear_failed: false,
            durable_tailscale_grant: None,
            tailscale_history_unreadable: false,
            tailscale_reconciliation_pending: false,
            pending_revokes: HashMap::new(),
            durable_revoked_keys: HashSet::new(),
            durable_blocked_installations: HashSet::new(),
            durable_revoke_installations: HashMap::new(),
            durable_blocked_nodes: HashSet::new(),
            durable_revoke_nodes: HashMap::new(),
            known_bindings: HashMap::new(),
            durable_bindings: HashMap::new(),
            known_nodes: HashMap::new(),
            durable_nodes: HashMap::new(),
        }
    }
}

#[derive(Debug)]
enum PersistError {
    Io(&'static str),
    Binding(LearnBindingError),
    MagicDns(channel::TailscaleRejectReason),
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
            Self::MagicDns(reason) => reason.as_str(),
        }
    }
}

enum TailscaleSaveOp {
    SetGrant {
        grant: Option<TailscaleOwnerGrant>,
        expected_policy_generation: u64,
    },
    LearnNode {
        pairing_public_key: String,
        node: TailscaleNodeId,
        liveness: Option<ProofLiveness>,
        expected_binding_generation: u64,
    },
    ConfirmAdmission {
        pairing_public_key: Vec<u8>,
        device_name: String,
        now: chrono::DateTime<chrono::Utc>,
        installation_public_key: String,
        peer_node: TailscaleNodeId,
        expected_grant_scope: TailscaleOwnerScope,
        expected_policy_generation: u64,
        expected_binding_generation: u64,
        liveness: ProofLiveness,
    },
    ReconcileRollback,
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
    tailscale_op: Option<TailscaleSaveOp>,
    #[cfg(test)]
    allow_test_gate: bool,
}

pub(super) struct TrustWrites {
    boot_epoch: String,
    tailscale_binding_gen: Mutex<Arc<AtomicU64>>,
    tailscale_listeners_verified: Mutex<Arc<std::sync::atomic::AtomicBool>>,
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
    test_before_persist_gate: Mutex<Option<Arc<super::TestGate>>>,
    #[cfg(test)]
    after_magicdns_commit_gate: Mutex<Option<Arc<super::TestGate>>>,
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
    method: PairingMethod,
}
fn random_hex_token() -> String {
    let bytes: [u8; 16] = rand::random();
    let mut out = String::with_capacity(32);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
impl Default for TrustWrites {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel(16);
        let (receipt_tx, receipt_rx) = mpsc::unbounded_channel();
        Self {
            boot_epoch: random_hex_token(),
            tailscale_binding_gen: Mutex::new(Arc::new(AtomicU64::new(0))),
            tailscale_listeners_verified: Mutex::new(Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            ))),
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
            test_before_persist_gate: Mutex::new(None),
            #[cfg(test)]
            after_magicdns_commit_gate: Mutex::new(None),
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
    pub(super) fn set_test_before_persist_gate(&self, gate: Option<Arc<super::TestGate>>) {
        *self
            .test_before_persist_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = gate;
    }

    #[cfg(test)]
    pub(super) fn set_after_magicdns_commit_gate(&self, gate: Option<Arc<super::TestGate>>) {
        *self
            .after_magicdns_commit_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = gate;
    }

    #[cfg(test)]
    fn take_after_magicdns_commit_gate(&self) -> Option<Arc<super::TestGate>> {
        self.after_magicdns_commit_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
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
                method: if by_pin {
                    PairingMethod::Pin
                } else {
                    PairingMethod::Link
                },
            },
        );
    }

    pub(super) fn set_tailscale_binding_generation(&self, binding_gen: Arc<AtomicU64>) {
        *self
            .tailscale_binding_gen
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = binding_gen;
    }

    pub(super) fn current_tailscale_binding_generation(&self) -> u64 {
        self.tailscale_binding_gen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .load(Ordering::Acquire)
    }

    pub(super) fn set_tailscale_listeners_verified(
        &self,
        verified: Arc<std::sync::atomic::AtomicBool>,
    ) {
        *self
            .tailscale_listeners_verified
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = verified;
    }

    pub(super) fn all_tailscale_listeners_verified(&self) -> bool {
        self.tailscale_listeners_verified
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .load(Ordering::Acquire)
    }

    pub(super) fn sync_tailscale_policy_generation(&self, generation: u64) {
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.tailscale_policy_generation = policy.tailscale_policy_generation.max(generation);
    }

    pub(super) fn tailscale_policy_revision(&self) -> channel::TailscalePolicyRevision {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        channel::TailscalePolicyRevision {
            boot_epoch: self.boot_epoch.clone(),
            generation: policy.tailscale_policy_generation,
        }
    }

    pub(super) fn tailscale_grant(&self) -> Option<TailscaleOwnerGrant> {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        if policy.pending_grant_clear.is_some() || policy.tailscale_history_unreadable {
            return None;
        }
        policy.durable_tailscale_grant.clone()
    }

    pub(super) fn has_pending_grant_clear(&self) -> bool {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.pending_grant_clear.is_some()
    }

    pub(super) fn has_failed_grant_clear(&self) -> bool {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.pending_grant_clear.is_some() && policy.pending_grant_clear_failed
    }

    pub(super) fn mark_grant_clear_failed(&self, host_generation: u64) {
        let should_notify = {
            let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            if host_generation >= policy.host_generation && policy.pending_grant_clear.is_some() {
                let changed = !policy.pending_grant_clear_failed;
                policy.pending_grant_clear_failed = true;
                changed
            } else {
                false
            }
        };
        if should_notify {
            let commit_revision = self
                .saved
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .commit_revision;
            let mut receipt = SaveReceipt::skipped(host_generation, commit_revision);
            receipt.tailscale_admission_changed = true;
            let _ = self.receipt_tx.send(receipt);
        }
    }

    pub(super) fn tailscale_history_unreadable(&self) -> bool {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.tailscale_history_unreadable
    }

    pub(super) fn tailscale_reconciliation_pending(&self) -> bool {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.tailscale_reconciliation_pending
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
            saved.magicdns_added_devices.clear();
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
            policy
                .durable_blocked_nodes
                .retain(|(host, _)| host == host_public_key);
            policy
                .durable_revoke_nodes
                .retain(|(host, _), _| host == host_public_key);
            policy
                .known_nodes
                .retain(|(host, _), _| host == host_public_key);
            policy
                .durable_nodes
                .retain(|(host, _), _| host == host_public_key);
            policy.durable_tailscale_grant = None;
            policy.pending_grant_clear = None;
            policy.pending_grant_clear_failed = false;
            policy.tailscale_history_unreadable = false;
            policy.tailscale_reconciliation_pending = false;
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
        saved.magicdns_added_devices.clear();
        saved.revocations = None;
        saved.installation_bindings = None;
        saved.extra.clear();
        policy.host_generation = policy.host_generation.max(new_host_generation);
        policy.host_public_key = Some(new_host_public_key.to_owned());
        policy.latest_restrictive_revision = policy.latest_restrictive_revision.max(revision);
        policy.tailscale_policy_generation = policy.tailscale_policy_generation.saturating_add(1);
        policy.pending_grant_clear = None;
        policy.pending_grant_clear_failed = false;
        policy.durable_tailscale_grant = None;
        policy.tailscale_history_unreadable = false;
        policy.tailscale_reconciliation_pending = false;
        policy.pending_revokes.clear();
        policy.durable_revoked_keys.clear();
        policy.durable_blocked_installations.clear();
        policy.durable_revoke_installations.clear();
        policy.durable_blocked_nodes.clear();
        policy.durable_revoke_nodes.clear();
        policy.known_bindings.clear();
        policy.durable_bindings.clear();
        policy.known_nodes.clear();
        policy.durable_nodes.clear();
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
            policy
                .durable_blocked_nodes
                .retain(|(host, _)| host == host_public_key);
            policy
                .durable_revoke_nodes
                .retain(|(host, _), _| host == host_public_key);
            policy
                .known_nodes
                .retain(|(host, _), _| host == host_public_key);
            policy
                .durable_nodes
                .retain(|(host, _), _| host == host_public_key);
            policy.durable_tailscale_grant = None;
            policy.pending_grant_clear = None;
            policy.pending_grant_clear_failed = false;
            policy.tailscale_history_unreadable = false;
            policy.tailscale_reconciliation_pending = false;
            policy.host_public_key = Some(host_public_key.to_owned());
        }
        // Rebuild durable restrictions from the authoritative on-disk snapshot under `saved` lock.
        policy
            .durable_revoked_keys
            .retain(|(host, _)| host != host_public_key);
        policy
            .durable_blocked_installations
            .retain(|(host, _)| host != host_public_key);
        policy
            .durable_blocked_nodes
            .retain(|(host, _)| host != host_public_key);
        let parsed_revocations = trust.parse_revocations(host_public_key);
        let parsed_bindings = trust.parse_installation_bindings(host_public_key);
        let parsed_ts = trust.parse_tailscale_admission(host_public_key);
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
        saved.magicdns_added_devices.clear();
        saved.revocations = trust.revocations.clone();
        saved.installation_bindings = trust.installation_bindings.clone();
        saved.extra = trust.extra.clone();

        policy.tailscale_history_unreadable = matches!(parsed_ts, FieldState::Unreadable(_))
            || matches!(parsed_revocations, FieldState::Unreadable(_))
            || matches!(parsed_bindings, FieldState::Unreadable(_));
        policy.tailscale_reconciliation_pending = false;
        policy
            .durable_nodes
            .retain(|(host, _), _| host != host_public_key);
        match &parsed_ts {
            FieldState::Valid(ts) => {
                if policy.pending_grant_clear.is_some() {
                    if ts.owner_grant.is_none() {
                        policy.pending_grant_clear = None;
                        policy.pending_grant_clear_failed = false;
                    } else {
                        // A prior in-memory clear never reached disk; keep admission restricted
                        // and visibly retryable until startup or the user clears it on disk.
                        policy.pending_grant_clear_failed = true;
                    }
                    policy.durable_tailscale_grant = None;
                } else {
                    policy.durable_tailscale_grant = ts.owner_grant.clone();
                }
                for node in &ts.blocked_nodes {
                    policy
                        .durable_blocked_nodes
                        .insert((host_public_key.to_owned(), node.clone()));
                }
                for (pairing_key, nodes) in &ts.node_bindings {
                    let key = (host_public_key.to_owned(), pairing_key.clone());
                    let revoked_on_disk = policy.durable_revoked_keys.contains(&key);
                    if revoked_on_disk || policy.pending_revokes.contains_key(&key) {
                        if revoked_on_disk {
                            // #1867 -> #1924 -> #1867 rollback left a revoked key's nodes in
                            // `node_bindings`; block them immediately in memory and flag durable
                            // reconciliation before accepting any name pairing.
                            policy.tailscale_reconciliation_pending = true;
                            for node in nodes {
                                policy
                                    .durable_blocked_nodes
                                    .insert((host_public_key.to_owned(), node.clone()));
                            }
                        }
                        if let Some(pending) = policy.pending_revokes.get_mut(&key) {
                            for node in nodes {
                                if !pending.tailscale_nodes.contains(node) {
                                    pending.tailscale_nodes.push(node.clone());
                                }
                            }
                        }
                    } else {
                        policy.durable_nodes.insert(key.clone(), nodes.clone());
                        let known = policy.known_nodes.entry(key).or_default();
                        for node in nodes {
                            if !known.contains(node) {
                                known.push(node.clone());
                            }
                        }
                    }
                }
            }
            FieldState::Absent => {
                policy.durable_tailscale_grant = None;
                policy.pending_grant_clear = None;
                policy.pending_grant_clear_failed = false;
            }
            FieldState::Unreadable(_) => {
                policy.durable_tailscale_grant = None;
                if policy.pending_grant_clear.is_some() {
                    policy.pending_grant_clear_failed = true;
                }
            }
        }

        // Remove any pending revokes already durably satisfied on disk; keep unsaved ones restricted.
        policy
            .pending_revokes
            .retain(|(host, pairing_key), pending| {
                if host != host_public_key {
                    return false;
                }
                let absent_from_devices =
                    !trust.devices.iter().any(|d| d.public_key == *pairing_key);
                let inst_durable_on_disk = matches!(
                    &parsed_revocations,
                    FieldState::Valid(rev)
                        if rev.revoked_keys.contains(pairing_key)
                            && pending
                                .installation_public_key
                                .as_ref()
                                .is_none_or(|inst| rev.blocked_installations.contains(inst))
                );
                let nodes_durable_on_disk = pending.tailscale_nodes.is_empty()
                    || match &parsed_ts {
                        FieldState::Valid(ts) => pending
                            .tailscale_nodes
                            .iter()
                            .all(|node| ts.blocked_nodes.contains(node)),
                        FieldState::Unreadable(_) => true,
                        FieldState::Absent => false,
                    };
                !(absent_from_devices && inst_durable_on_disk && nodes_durable_on_disk)
            });

        // Rebuild durable bindings from disk while preserving in-memory known_bindings across
        // actor restarts, and reconcile any recovered bindings for already-revoked keys into
        // blocked installations.
        policy
            .durable_bindings
            .retain(|(host, _), _| host != host_public_key);
        if let FieldState::Valid(bindings) = parsed_bindings {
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

    pub(super) fn known_nodes(
        &self,
        host_public_key: &str,
        pairing_public_key: &str,
    ) -> Vec<TailscaleNodeId> {
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        let key = (host_public_key.to_owned(), pairing_public_key.to_owned());
        let mut nodes = BTreeSet::new();
        if let Some(pending) = policy.pending_revokes.get(&key) {
            for node in &pending.tailscale_nodes {
                nodes.insert(node.clone());
            }
        }
        if let Some(known) = policy.known_nodes.get(&key) {
            for node in known {
                nodes.insert(node.clone());
            }
        }
        if let Some(durable) = policy.durable_nodes.get(&key) {
            for node in durable {
                nodes.insert(node.clone());
            }
        }
        nodes.into_iter().collect()
    }

    pub(super) fn record_in_memory_node(
        &self,
        host_public_key: &str,
        pairing_public_key: &str,
        node: TailscaleNodeId,
    ) -> Result<(), LearnBindingError> {
        if !node.is_valid() {
            return Err(LearnBindingError::InvalidKey("Invalid Tailscale node ID"));
        }
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        let key = (host_public_key.to_owned(), pairing_public_key.to_owned());
        let known = policy.known_nodes.entry(key.clone()).or_default();
        if !known.contains(&node) {
            known.push(node.clone());
            known.sort();
            known.dedup();
        }
        if let Some(pending) = policy.pending_revokes.get_mut(&key) {
            if !pending.tailscale_nodes.contains(&node) {
                pending.tailscale_nodes.push(node);
                pending.tailscale_nodes.sort();
                pending.tailscale_nodes.dedup();
            }
        }
        Ok(())
    }

    pub(super) fn clear_durable_host_bindings(&self) {
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.host_public_key = None;
        policy.durable_bindings.clear();
        policy.durable_nodes.clear();
        policy.durable_tailscale_grant = None;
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

    pub(super) fn check_tailscale_node_admission(
        &self,
        host_public_key: &str,
        node: &TailscaleNodeId,
        trust: &Trust,
    ) -> InstallationAdmissionCheck {
        let base = trust.check_tailscale_node_admission(host_public_key, node);
        if base != InstallationAdmissionCheck::Allowed {
            return base;
        }
        let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        if policy.tailscale_history_unreadable {
            return InstallationAdmissionCheck::Unavailable;
        }
        if policy
            .durable_blocked_nodes
            .contains(&(host_public_key.to_owned(), node.clone()))
        {
            return InstallationAdmissionCheck::Blocked;
        }
        if policy.pending_revokes.values().any(|pending| {
            pending.host_public_key == host_public_key && pending.tailscale_nodes.contains(node)
        }) {
            return InstallationAdmissionCheck::Blocked;
        }
        InstallationAdmissionCheck::Allowed
    }

    #[cfg(test)]
    pub(super) fn register_pending_revoke(
        &self,
        host_generation: u64,
        host_public_key: String,
        pairing_public_key: String,
        fingerprint: String,
        installation_public_key: Option<String>,
    ) -> u64 {
        self.register_pending_revoke_with_nodes(
            host_generation,
            host_public_key,
            pairing_public_key,
            fingerprint,
            installation_public_key,
            &[],
        )
    }

    pub(super) fn register_pending_revoke_with_nodes(
        &self,
        host_generation: u64,
        host_public_key: String,
        pairing_public_key: String,
        fingerprint: String,
        installation_public_key: Option<String>,
        extra_nodes: &[TailscaleNodeId],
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
        let mut resolved_nodes = BTreeSet::new();
        for node in extra_nodes {
            if node.is_valid() {
                resolved_nodes.insert(node.clone());
            }
        }
        if let Some(prev) = policy.pending_revokes.get(&key) {
            for node in &prev.tailscale_nodes {
                resolved_nodes.insert(node.clone());
            }
        }
        if let Some(known) = policy.known_nodes.get(&key) {
            for node in known {
                resolved_nodes.insert(node.clone());
            }
        }
        if let Some(durable) = policy.durable_nodes.get(&key) {
            for node in durable {
                resolved_nodes.insert(node.clone());
            }
        }
        policy.pending_revokes.insert(
            key.clone(),
            PendingRevoke {
                host_public_key,
                pairing_public_key,
                fingerprint,
                installation_public_key: resolved_inst,
                tailscale_nodes: resolved_nodes.into_iter().collect(),
                restrictive_revision: revision,
            },
        );
        policy.durable_bindings.remove(&key);
        policy.durable_nodes.remove(&key);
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
        type IncludedRevoke = (
            String,
            Option<String>,
            bool,
            Vec<TailscaleNodeId>,
            bool,
            u64,
        );
        let mut included_revokes: Vec<IncludedRevoke> = Vec::new();
        let mut stripped_revoked_keys: Vec<String> = Vec::new();
        let mut coverage = RevokeCoverage::default();
        let mut revocations_unreadable = false;
        let mut binding_outcome = None;
        let mut committed_device: Option<remote::PairedDevice> = None;
        let mut learned_node: Option<(String, TailscaleNodeId)> = None;
        let mut cleared_grant_rev: Option<u64> = None;
        struct ConfirmFenceInfo {
            host_generation: u64,
            host_pub: String,
            pairing_pub: String,
            installation_pub: String,
            peer_node: TailscaleNodeId,
            expected_grant_scope: TailscaleOwnerScope,
            expected_policy_generation: u64,
            expected_binding_generation: u64,
            liveness: ProofLiveness,
        }
        let mut confirm_fence: Option<ConfirmFenceInfo> = None;
        let is_binding_only = !req.is_reset && req.binding_change.is_some();
        let is_tailscale_op = !req.is_reset && req.tailscale_op.is_some();
        let is_private_rebase = is_binding_only || is_tailscale_op;
        {
            let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            if req.host_generation < policy.host_generation {
                if matches!(
                    req.tailscale_op,
                    Some(TailscaleSaveOp::ConfirmAdmission { .. })
                ) {
                    return Err(PersistError::MagicDns(
                        channel::TailscaleRejectReason::PolicyChanged,
                    ));
                }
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
                            if let FieldState::Valid(ref rev) = latest.parse_revocations(host_pub) {
                                if rev.revoked_keys.contains(target_key) {
                                    coverage.installation_blocked =
                                        policy.durable_revoke_installations.get(&key).is_some_and(
                                            |inst| rev.blocked_installations.contains(inst),
                                        );
                                    coverage.tailscale_node_blocked =
                                        match latest.parse_tailscale_admission(host_pub) {
                                            FieldState::Valid(ref ts) => policy
                                                .durable_revoke_nodes
                                                .get(&key)
                                                .is_some_and(|nodes| {
                                                    !nodes.is_empty()
                                                        && nodes.iter().all(|node| {
                                                            ts.blocked_nodes.contains(node)
                                                        })
                                                }),
                                            _ => false,
                                        };
                                    let mut durable_revoked_keys = BTreeSet::new();
                                    durable_revoked_keys.insert(target_key.to_owned());
                                    return Ok((
                                        SaveReceipt {
                                            host_generation: req.host_generation,
                                            revision: saved.commit_revision,
                                            wrote_disk: true,
                                            private_match_changed: false,
                                            tailscale_admission_changed: false,
                                            committed_device: None,
                                            durable_revoked_keys,
                                            updated_revocations: Some(saved.revocations.clone()),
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
            if !req.is_reset
                && !is_private_rebase
                && (revision <= saved.public_issue_revision
                    || revision < policy.latest_restrictive_revision)
            {
                return Ok((
                    SaveReceipt::skipped(req.host_generation, saved.commit_revision),
                    coverage,
                    None,
                ));
            }
            if !req.is_reset {
                if is_private_rebase {
                    // Private/Tailscale writes rebase onto the current durable Trust snapshot so
                    // they never clobber newer public devices/PIN state and always observe the
                    // latest committed `extra`, `revocations`, and `installation_bindings`.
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
                    // Preserve public `PairedDevice` rows durably added by `ConfirmAdmission` so
                    // an earlier-snapshotted `last_seen`, PIN/link, or unrelated revoke save never
                    // erases the newly confirmed device on disk while keeping its newer PIN/link
                    // state and never restoring any revoked key.
                    if let Some(host_pub) = req.host_public_key.as_deref() {
                        for (pub_key, added) in &saved.magicdns_added_devices {
                            let pair_key = (host_pub.to_owned(), pub_key.clone());
                            let revoked = req.target_revoke_key.as_deref()
                                == Some(pub_key.as_str())
                                || policy.pending_revokes.contains_key(&pair_key)
                                || policy.durable_revoked_keys.contains(&pair_key);
                            if !revoked
                                && !snapshot.devices.iter().any(|d| d.public_key == *pub_key)
                            {
                                snapshot.devices.push(added.clone());
                            }
                        }
                    }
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
                    if let Some(pending_clear_rev) = policy.pending_grant_clear {
                        if !matches!(
                            req.tailscale_op,
                            Some(TailscaleSaveOp::SetGrant { grant: None, .. })
                        ) {
                            let _ = snapshot.set_tailscale_owner_grant(host_pub, None);
                            cleared_grant_rev = Some(pending_clear_rev);
                        }
                    }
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
                                let has_pending = policy.pending_grant_clear.is_some()
                                    || policy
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
                    if let Some(ts_op) = req.tailscale_op {
                        match ts_op {
                            TailscaleSaveOp::SetGrant {
                                grant,
                                expected_policy_generation,
                            } => {
                                if grant.is_some() {
                                    if policy.tailscale_policy_generation
                                        != expected_policy_generation
                                        || policy.pending_grant_clear.is_some()
                                    {
                                        return Err(PersistError::Io(
                                            "Tailscale settings changed before saving; try again",
                                        ));
                                    }
                                    if policy.tailscale_history_unreadable
                                        || policy.tailscale_reconciliation_pending
                                    {
                                        return Err(PersistError::Io(
                                            "Tailscale admission history must be recovered before enabling name pairing",
                                        ));
                                    }
                                } else {
                                    cleared_grant_rev = Some(revision);
                                }
                                let changed = snapshot
                                    .set_tailscale_owner_grant(host_pub, grant)
                                    .map_err(PersistError::Io)?;
                                if !changed
                                    && !policy
                                        .pending_revokes
                                        .values()
                                        .any(|pending| pending.host_public_key == host_pub)
                                {
                                    let cleared = cleared_grant_rev.is_some_and(|clear_rev| {
                                        if policy
                                            .pending_grant_clear
                                            .is_some_and(|pending| pending <= clear_rev)
                                        {
                                            policy.pending_grant_clear = None;
                                            policy.pending_grant_clear_failed = false;
                                            true
                                        } else {
                                            false
                                        }
                                    });
                                    if policy.pending_grant_clear.is_none() {
                                        let mut skipped = SaveReceipt::skipped(
                                            req.host_generation,
                                            saved.commit_revision,
                                        );
                                        skipped.tailscale_admission_changed = cleared;
                                        return Ok((skipped, coverage, None));
                                    }
                                }
                            }
                            TailscaleSaveOp::LearnNode {
                                pairing_public_key,
                                node,
                                liveness,
                                expected_binding_generation,
                            } => {
                                if liveness.as_ref().is_some_and(|live| !live.is_live()) {
                                    return Err(PersistError::Binding(
                                        LearnBindingError::Cancelled,
                                    ));
                                }
                                if expected_binding_generation
                                    != self.current_tailscale_binding_generation()
                                {
                                    return Err(PersistError::Binding(
                                        LearnBindingError::Cancelled,
                                    ));
                                }
                                let key = (host_pub.to_owned(), pairing_public_key.clone());
                                if policy.pending_revokes.contains_key(&key)
                                    || policy.durable_revoked_keys.contains(&key)
                                {
                                    return Err(PersistError::Binding(
                                        LearnBindingError::KeyRevoked,
                                    ));
                                }
                                match snapshot.learn_tailscale_node_binding(
                                    host_pub,
                                    &pairing_public_key,
                                    node.clone(),
                                ) {
                                    Ok(LearnOutcome::AlreadyBound) => {
                                        binding_outcome = Some(LearnOutcome::AlreadyBound);
                                        let has_pending = policy.pending_grant_clear.is_some()
                                            || policy
                                                .pending_revokes
                                                .values()
                                                .any(|pending| pending.host_public_key == host_pub);
                                        if !has_pending {
                                            let durable =
                                                policy.durable_nodes.entry(key).or_default();
                                            if !durable.contains(&node) {
                                                durable.push(node);
                                                durable.sort();
                                                durable.dedup();
                                            }
                                            return Ok((
                                                SaveReceipt::skipped(
                                                    req.host_generation,
                                                    saved.commit_revision,
                                                ),
                                                coverage,
                                                binding_outcome,
                                            ));
                                        }
                                        learned_node = Some((pairing_public_key, node));
                                    }
                                    Ok(LearnOutcome::Inserted) => {
                                        binding_outcome = Some(LearnOutcome::Inserted);
                                        learned_node = Some((pairing_public_key, node));
                                    }
                                    Err(err) => {
                                        return Err(PersistError::Binding(err));
                                    }
                                }
                            }
                            TailscaleSaveOp::ConfirmAdmission {
                                pairing_public_key,
                                device_name,
                                now,
                                installation_public_key,
                                peer_node,
                                expected_grant_scope,
                                expected_policy_generation,
                                expected_binding_generation,
                                liveness,
                            } => {
                                if !liveness.is_live() {
                                    return Err(PersistError::MagicDns(
                                        channel::TailscaleRejectReason::PolicyChanged,
                                    ));
                                }
                                if expected_binding_generation
                                    != self.current_tailscale_binding_generation()
                                {
                                    return Err(PersistError::MagicDns(
                                        channel::TailscaleRejectReason::PolicyChanged,
                                    ));
                                }
                                if policy.pending_grant_clear.is_some()
                                    || policy.durable_tailscale_grant.is_none()
                                    || policy.tailscale_history_unreadable
                                    || policy.tailscale_reconciliation_pending
                                {
                                    return Err(PersistError::MagicDns(
                                        channel::TailscaleRejectReason::Disabled,
                                    ));
                                }
                                let encoded_pairing = remote::encode_key(&pairing_public_key);
                                let pair_key = (host_pub.to_owned(), encoded_pairing.clone());
                                if policy.pending_revokes.contains_key(&pair_key)
                                    || policy.durable_revoked_keys.contains(&pair_key)
                                {
                                    return Err(PersistError::MagicDns(
                                        channel::TailscaleRejectReason::Revoked,
                                    ));
                                }
                                if policy.durable_blocked_installations.contains(&(
                                    host_pub.to_owned(),
                                    installation_public_key.clone(),
                                )) || policy.pending_revokes.values().any(|pending| {
                                    pending.host_public_key == host_pub
                                        && pending.installation_public_key.as_deref()
                                            == Some(installation_public_key.as_str())
                                }) {
                                    return Err(PersistError::MagicDns(
                                        channel::TailscaleRejectReason::Revoked,
                                    ));
                                }
                                if policy
                                    .durable_blocked_nodes
                                    .contains(&(host_pub.to_owned(), peer_node.clone()))
                                    || policy.pending_revokes.values().any(|pending| {
                                        pending.host_public_key == host_pub
                                            && pending.tailscale_nodes.contains(&peer_node)
                                    })
                                {
                                    return Err(PersistError::MagicDns(
                                        channel::TailscaleRejectReason::Revoked,
                                    ));
                                }
                                if policy.tailscale_policy_generation != expected_policy_generation
                                {
                                    return Err(PersistError::MagicDns(
                                        channel::TailscaleRejectReason::PolicyChanged,
                                    ));
                                }
                                snapshot
                                    .record_magicdns_confirmed_pairing(
                                        host_pub,
                                        &pairing_public_key,
                                        device_name,
                                        now,
                                        &installation_public_key,
                                        &peer_node,
                                        &expected_grant_scope,
                                    )
                                    .map_err(|err| {
                                        PersistError::MagicDns(match err {
                                            MagicDnsCommitError::Disabled
                                            | MagicDnsCommitError::Unreadable(_) => {
                                                channel::TailscaleRejectReason::Disabled
                                            }
                                            MagicDnsCommitError::Revoked => {
                                                channel::TailscaleRejectReason::Revoked
                                            }
                                            MagicDnsCommitError::PolicyChanged => {
                                                channel::TailscaleRejectReason::PolicyChanged
                                            }
                                            MagicDnsCommitError::BadHandshake => {
                                                channel::TailscaleRejectReason::BadHandshake
                                            }
                                        })
                                    })?;
                                committed_device = snapshot
                                    .devices
                                    .iter()
                                    .find(|d| d.public_key == encoded_pairing)
                                    .cloned();
                                confirm_fence = Some(ConfirmFenceInfo {
                                    host_generation: req.host_generation,
                                    host_pub: host_pub.to_owned(),
                                    pairing_pub: encoded_pairing.clone(),
                                    installation_pub: installation_public_key,
                                    peer_node: peer_node.clone(),
                                    expected_grant_scope,
                                    expected_policy_generation,
                                    expected_binding_generation,
                                    liveness,
                                });
                                learned_node = Some((encoded_pairing, peer_node));
                            }
                            TailscaleSaveOp::ReconcileRollback => {
                                match snapshot.reconcile_tailscale_rollback(host_pub) {
                                    RollbackReconcileOutcome::Updated => {}
                                    RollbackReconcileOutcome::NoChange => {
                                        policy.tailscale_reconciliation_pending = false;
                                        return Ok((
                                            SaveReceipt::skipped(
                                                req.host_generation,
                                                saved.commit_revision,
                                            ),
                                            coverage,
                                            None,
                                        ));
                                    }
                                    RollbackReconcileOutcome::Unreadable(reason) => {
                                        policy.tailscale_history_unreadable = true;
                                        return Err(PersistError::Io(reason));
                                    }
                                }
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
                                        .apply_revoke_key_with_nodes(
                                            host_pub,
                                            &pending.pairing_public_key,
                                            pending.installation_public_key.as_deref(),
                                            &pending.tailscale_nodes,
                                        )
                                        .map_err(PersistError::Io)?;
                                    if req.target_revoke_key.as_deref()
                                        == Some(pending.pairing_public_key.as_str())
                                    {
                                        coverage.installation_blocked =
                                            mutation.installation_blocked;
                                        coverage.tailscale_node_blocked =
                                            mutation.tailscale_node_blocked;
                                    }
                                    included_revokes.push((
                                        pending.pairing_public_key,
                                        mutation
                                            .blocked_installation
                                            .or(pending.installation_public_key),
                                        mutation.installation_blocked,
                                        if mutation.blocked_nodes.is_empty() {
                                            pending.tailscale_nodes
                                        } else {
                                            mutation.blocked_nodes
                                        },
                                        mutation.tailscale_node_blocked,
                                        pending.restrictive_revision,
                                    ));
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
        snapshot
            .save_fenced(&req.root, || {
                #[cfg(test)]
                if req.allow_test_gate {
                    let gate = self
                        .test_before_persist_gate
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some(gate) = gate {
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
                let policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(ref fence) = confirm_fence {
                    if fence.host_generation < policy.host_generation
                        || !fence.liveness.is_live()
                        || fence.expected_binding_generation
                            != self.current_tailscale_binding_generation()
                    {
                        return Err(channel::TailscaleRejectReason::PolicyChanged);
                    }
                    if !self.all_tailscale_listeners_verified() {
                        return Err(channel::TailscaleRejectReason::Unavailable);
                    }
                    if policy.pending_grant_clear.is_some()
                        || policy.tailscale_history_unreadable
                        || policy.tailscale_reconciliation_pending
                        || policy
                            .durable_tailscale_grant
                            .as_ref()
                            .is_none_or(|g| g.scope() != fence.expected_grant_scope)
                    {
                        return Err(channel::TailscaleRejectReason::Disabled);
                    }
                    let pair_key = (fence.host_pub.clone(), fence.pairing_pub.clone());
                    if policy.pending_revokes.contains_key(&pair_key)
                        || policy.durable_revoked_keys.contains(&pair_key)
                    {
                        return Err(channel::TailscaleRejectReason::Revoked);
                    }
                    if policy
                        .durable_blocked_installations
                        .contains(&(fence.host_pub.clone(), fence.installation_pub.clone()))
                        || policy.pending_revokes.values().any(|pending| {
                            pending.host_public_key == fence.host_pub
                                && pending.installation_public_key.as_deref()
                                    == Some(fence.installation_pub.as_str())
                        })
                    {
                        return Err(channel::TailscaleRejectReason::Revoked);
                    }
                    if policy
                        .durable_blocked_nodes
                        .contains(&(fence.host_pub.clone(), fence.peer_node.clone()))
                        || policy.pending_revokes.values().any(|pending| {
                            pending.host_public_key == fence.host_pub
                                && pending.tailscale_nodes.contains(&fence.peer_node)
                        })
                    {
                        return Err(channel::TailscaleRejectReason::Revoked);
                    }
                    if policy.tailscale_policy_generation != fence.expected_policy_generation {
                        return Err(channel::TailscaleRejectReason::PolicyChanged);
                    }
                }
                Ok(policy)
            })
            .map_err(|err| match err {
                SaveFencedError::Io(reason) => PersistError::Io(reason),
                SaveFencedError::Aborted(reason) => PersistError::MagicDns(reason),
            })?;
        if !is_private_rebase {
            saved.public_issue_revision = saved.public_issue_revision.max(revision);
        }
        saved.commit_revision = saved.commit_revision.saturating_add(1);
        let commit_revision = saved.commit_revision;
        if req.is_reset || saved.host_public_key != req.host_public_key {
            saved.magicdns_added_devices.clear();
        }
        if let Some(ref dev) = committed_device {
            saved
                .magicdns_added_devices
                .insert(dev.public_key.clone(), dev.clone());
        }
        for dev in &snapshot.devices {
            if let Some(existing) = saved.magicdns_added_devices.get_mut(&dev.public_key) {
                *existing = dev.clone();
            }
        }
        for revoked_key in &stripped_revoked_keys {
            saved.magicdns_added_devices.remove(revoked_key);
        }
        for (revoked_key, ..) in &included_revokes {
            saved.magicdns_added_devices.remove(revoked_key);
        }
        saved.host_generation = req.host_generation;
        saved.host_public_key = req.host_public_key.clone();
        saved.has_durable_state = true;
        saved.last_durable_trust = Some(snapshot.clone());
        saved.revocations = snapshot.revocations.clone();
        saved.installation_bindings = snapshot.installation_bindings.clone();
        saved.extra = snapshot.extra.clone();

        let mut durable_revoked_keys: BTreeSet<String> =
            stripped_revoked_keys.into_iter().collect();
        let mut private_match_changed = req.is_reset || committed_device.is_some();
        let mut tailscale_admission_changed = req.is_reset;
        {
            let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            if req.host_generation >= policy.host_generation {
                policy.host_generation = policy.host_generation.max(req.host_generation);
                if req.is_reset {
                    policy.pending_revokes.clear();
                    policy.durable_revoked_keys.clear();
                    policy.durable_blocked_installations.clear();
                    policy.durable_revoke_installations.clear();
                    policy.durable_blocked_nodes.clear();
                    policy.durable_revoke_nodes.clear();
                    policy.known_bindings.clear();
                    policy.durable_bindings.clear();
                    policy.known_nodes.clear();
                    policy.durable_nodes.clear();
                    policy.durable_tailscale_grant = None;
                    policy.pending_grant_clear = None;
                    policy.pending_grant_clear_failed = false;
                    policy.tailscale_history_unreadable = false;
                    policy.tailscale_reconciliation_pending = false;
                } else if let Some(host_pub) = req.host_public_key.as_deref() {
                    let prev_grant = policy.durable_tailscale_grant.clone();
                    let prev_unreadable = policy.tailscale_history_unreadable;
                    let prev_pending_clear = policy.pending_grant_clear.is_some();
                    let prev_clear_failed = policy.pending_grant_clear_failed;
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
                    for (
                        pairing_key,
                        included_inst,
                        blocked_durably,
                        included_nodes,
                        nodes_blocked_durably,
                        rev,
                    ) in included_revokes
                    {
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
                        if nodes_blocked_durably && !included_nodes.is_empty() {
                            for node in &included_nodes {
                                policy
                                    .durable_blocked_nodes
                                    .insert((host_pub.to_owned(), node.clone()));
                            }
                            policy
                                .durable_revoke_nodes
                                .insert(key.clone(), included_nodes.clone());
                        }
                        let ts_unreadable = matches!(
                            snapshot.parse_tailscale_admission(host_pub),
                            FieldState::Unreadable(_)
                        );
                        let satisfied = policy.pending_revokes.get(&key).is_some_and(|current| {
                            current.restrictive_revision <= rev
                                && (current.installation_public_key.is_none()
                                    || current.installation_public_key == included_inst)
                                && (ts_unreadable
                                    || current
                                        .tailscale_nodes
                                        .iter()
                                        .all(|node| included_nodes.contains(node)))
                        });
                        if satisfied {
                            policy.pending_revokes.remove(&key);
                        }
                        policy.durable_bindings.remove(&key);
                        policy.known_bindings.remove(&key);
                        policy.durable_nodes.remove(&key);
                        policy.known_nodes.remove(&key);
                        durable_revoked_keys.insert(pairing_key);
                    }
                    let parsed_rev = snapshot.parse_revocations(host_pub);
                    let parsed_bindings = snapshot.parse_installation_bindings(host_pub);
                    let parsed_ts = snapshot.parse_tailscale_admission(host_pub);
                    if let FieldState::Valid(ref rev) = parsed_rev {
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
                    if let Some((ref pairing_key, ref node)) = learned_node {
                        let key = (host_pub.to_owned(), pairing_key.clone());
                        if !revocations_unreadable
                            && !policy.pending_revokes.contains_key(&key)
                            && !policy.durable_revoked_keys.contains(&key)
                            && snapshot
                                .devices
                                .iter()
                                .any(|d| d.public_key == *pairing_key)
                        {
                            let entry = policy.durable_nodes.entry(key.clone()).or_default();
                            if !entry.contains(node) {
                                entry.push(node.clone());
                                entry.sort();
                                entry.dedup();
                            }
                            let known = policy.known_nodes.entry(key).or_default();
                            if !known.contains(node) {
                                known.push(node.clone());
                                known.sort();
                                known.dedup();
                            }
                        }
                    }
                    if let FieldState::Valid(bindings) = &parsed_bindings {
                        policy
                            .durable_bindings
                            .retain(|(host, _), _| host != host_pub);
                        for (pairing_key, installation_key) in &bindings.bindings {
                            let key = (host_pub.to_owned(), pairing_key.clone());
                            if policy.durable_revoked_keys.contains(&key) {
                                policy
                                    .durable_blocked_installations
                                    .insert((host_pub.to_owned(), installation_key.clone()));
                            } else if !policy.pending_revokes.contains_key(&key)
                                && !snapshot.is_key_revoked(host_pub, pairing_key)
                                && snapshot
                                    .devices
                                    .iter()
                                    .any(|d| d.public_key == *pairing_key)
                            {
                                policy
                                    .durable_bindings
                                    .insert(key, installation_key.clone());
                            }
                        }
                    }
                    policy.tailscale_history_unreadable =
                        matches!(parsed_ts, FieldState::Unreadable(_))
                            || matches!(parsed_rev, FieldState::Unreadable(_))
                            || matches!(parsed_bindings, FieldState::Unreadable(_));
                    policy.durable_nodes.retain(|(host, _), _| host != host_pub);
                    let mut still_needs_reconcile = false;
                    match &parsed_ts {
                        FieldState::Valid(ts) => {
                            if let Some(clear_rev) = cleared_grant_rev {
                                if policy
                                    .pending_grant_clear
                                    .is_some_and(|pending| pending <= clear_rev)
                                    && ts.owner_grant.is_none()
                                {
                                    policy.pending_grant_clear = None;
                                    policy.pending_grant_clear_failed = false;
                                }
                            }
                            policy.durable_tailscale_grant = if policy.pending_grant_clear.is_some()
                            {
                                None
                            } else {
                                ts.owner_grant.clone()
                            };
                            for node in &ts.blocked_nodes {
                                policy
                                    .durable_blocked_nodes
                                    .insert((host_pub.to_owned(), node.clone()));
                            }
                            for (pairing_key, nodes) in &ts.node_bindings {
                                let key = (host_pub.to_owned(), pairing_key.clone());
                                if policy.durable_revoked_keys.contains(&key) {
                                    still_needs_reconcile = true;
                                    for node in nodes {
                                        policy
                                            .durable_blocked_nodes
                                            .insert((host_pub.to_owned(), node.clone()));
                                    }
                                } else if !policy.pending_revokes.contains_key(&key)
                                    && !snapshot.is_key_revoked(host_pub, pairing_key)
                                    && snapshot
                                        .devices
                                        .iter()
                                        .any(|d| d.public_key == *pairing_key)
                                {
                                    policy.durable_nodes.insert(key, nodes.clone());
                                }
                            }
                        }
                        FieldState::Absent => {
                            if let Some(clear_rev) = cleared_grant_rev {
                                if policy
                                    .pending_grant_clear
                                    .is_some_and(|pending| pending <= clear_rev)
                                {
                                    policy.pending_grant_clear = None;
                                    policy.pending_grant_clear_failed = false;
                                }
                            }
                            policy.durable_tailscale_grant = None;
                        }
                        FieldState::Unreadable(_) => {
                            policy.durable_tailscale_grant = None;
                        }
                    }
                    policy.tailscale_reconciliation_pending = still_needs_reconcile;
                    tailscale_admission_changed = prev_grant != policy.durable_tailscale_grant
                        || prev_unreadable != policy.tailscale_history_unreadable
                        || prev_pending_clear != policy.pending_grant_clear.is_some()
                        || prev_clear_failed != policy.pending_grant_clear_failed;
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
                    private_match_changed |= prev_durable_bindings != next_durable_bindings
                        || prev_durable_revoked != next_durable_revoked;
                }
            }
        }
        let receipt = SaveReceipt {
            host_generation: req.host_generation,
            revision: commit_revision,
            wrote_disk: true,
            private_match_changed,
            tailscale_admission_changed,
            committed_device,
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
                tailscale_op: None,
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
                    tailscale_op: None,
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
                    tailscale_op: None,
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
                    tailscale_op: None,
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
                    tailscale_op: None,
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
                    tailscale_op: None,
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
                PersistError::MagicDns(_) => LearnBindingError::KeyRevoked,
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

    /// Applies a Tailscale grant clear immediately in memory before awaiting disk without
    /// advancing the shared public `latest_restrictive_revision` (so queued unrelated PIN/link
    /// public saves are never skipped while private grant clearing still applies to every save).
    pub(super) fn begin_tailscale_grant_clear(&self, expected_policy_generation: u64) -> u64 {
        let rev = self.issued.fetch_add(1, Ordering::Relaxed) + 1;
        let mut policy = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        policy.pending_grant_clear = Some(rev);
        policy.durable_tailscale_grant = None;
        policy.tailscale_policy_generation = policy
            .tailscale_policy_generation
            .max(expected_policy_generation);
        rev
    }

    #[allow(clippy::too_many_arguments)]
    async fn enqueue_tailscale_owner_grant(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: String,
        grant: Option<TailscaleOwnerGrant>,
        expected_policy_generation: u64,
        trust: Trust,
        root: PathBuf,
    ) -> Result<SaveReceipt, &'static str> {
        // Private Tailscale grant writes rebase onto `saved.last_durable_trust` and do not carry
        // newer public PIN/link/device snapshots, so pass `restrictive = false` and never advance
        // `latest_restrictive_revision`.
        let (receipt, _, _) = self
            .enqueue_save(
                SaveRequest {
                    host_generation,
                    host_public_key: Some(host_public_key),
                    trust,
                    root,
                    is_reset: false,
                    require_revocations_writable: false,
                    target_revoke_key: None,
                    binding_change: None,
                    binding_liveness: None,
                    tailscale_op: Some(TailscaleSaveOp::SetGrant {
                        grant,
                        expected_policy_generation,
                    }),
                    #[cfg(test)]
                    allow_test_gate: true,
                },
                false,
            )
            .await
            .map_err(|_| "Trust writer failed")?
            .map_err(|err| err.message())?;
        Ok(receipt)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn set_tailscale_owner_grant(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: String,
        grant: Option<TailscaleOwnerGrant>,
        expected_policy_generation: u64,
        trust: Trust,
        root: PathBuf,
    ) -> Result<SaveReceipt, &'static str> {
        if grant.is_none() {
            // Apply disable immediately in memory before awaiting disk so no racing admission can
            // slip through while the write is in flight or if the write fails.
            self.begin_tailscale_grant_clear(expected_policy_generation);
        }
        self.enqueue_tailscale_owner_grant(
            host_generation,
            host_public_key,
            grant,
            expected_policy_generation,
            trust,
            root,
        )
        .await
    }

    /// Persists an already-registered `begin_tailscale_grant_clear` without registering a second
    /// pending clear revision.
    pub async fn persist_tailscale_grant_clear(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: String,
        expected_policy_generation: u64,
        trust: Trust,
        root: PathBuf,
    ) -> Result<SaveReceipt, &'static str> {
        self.enqueue_tailscale_owner_grant(
            host_generation,
            host_public_key,
            None,
            expected_policy_generation,
            trust,
            root,
        )
        .await
    }

    pub async fn reconcile_tailscale_rollback(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: String,
        trust: Trust,
        root: PathBuf,
    ) -> Result<Option<SaveReceipt>, &'static str> {
        let (receipt, _, _) = self
            .enqueue_save(
                SaveRequest {
                    host_generation,
                    host_public_key: Some(host_public_key),
                    trust,
                    root,
                    is_reset: false,
                    require_revocations_writable: false,
                    target_revoke_key: None,
                    binding_change: None,
                    binding_liveness: None,
                    tailscale_op: Some(TailscaleSaveOp::ReconcileRollback),
                    #[cfg(test)]
                    allow_test_gate: false,
                },
                false,
            )
            .await
            .map_err(|_| "Trust writer failed")?
            .map_err(|err| err.message())?;
        Ok(receipt.wrote_disk.then_some(receipt))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn learn_tailscale_node_with_liveness(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: String,
        pairing_public_key: String,
        node: TailscaleNodeId,
        trust: Trust,
        root: PathBuf,
        liveness: Option<ProofLiveness>,
        expected_binding_generation: u64,
    ) -> Result<(LearnOutcome, Option<SaveReceipt>), LearnBindingError> {
        if self.is_key_restricted(&host_public_key, &pairing_public_key) {
            return Err(LearnBindingError::KeyRevoked);
        }
        if remote::decode_key(&host_public_key).is_err()
            || remote::decode_key(&pairing_public_key).is_err()
            || !node.is_valid()
        {
            return Err(LearnBindingError::InvalidKey(
                "Invalid key or Tailscale node",
            ));
        }
        if !trust
            .devices
            .iter()
            .any(|device| device.public_key == pairing_public_key)
        {
            return Err(LearnBindingError::DeviceNotTrusted);
        }
        // Record verified node evidence in memory BEFORE awaiting disk so a concurrent Revoke
        // still blocks this verified Tailscale node even if persistence is delayed or fails.
        self.record_in_memory_node(&host_public_key, &pairing_public_key, node.clone())?;
        if liveness.as_ref().is_some_and(|live| !live.is_live())
            || expected_binding_generation != self.current_tailscale_binding_generation()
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
                    binding_change: None,
                    binding_liveness: None,
                    tailscale_op: Some(TailscaleSaveOp::LearnNode {
                        pairing_public_key: pairing_public_key.clone(),
                        node,
                        liveness,
                        expected_binding_generation,
                    }),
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
                PersistError::MagicDns(_) => LearnBindingError::KeyRevoked,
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

    #[allow(clippy::too_many_arguments)]
    pub async fn commit_magicdns_admission(
        self: &Arc<Self>,
        host_generation: u64,
        host_public_key: String,
        pairing_public_key: Vec<u8>,
        device_name: String,
        now: chrono::DateTime<chrono::Utc>,
        installation_public_key: String,
        peer_node: TailscaleNodeId,
        expected_grant_scope: TailscaleOwnerScope,
        expected_policy_generation: u64,
        expected_binding_generation: u64,
        liveness: ProofLiveness,
        trust: Trust,
        root: PathBuf,
    ) -> Result<(SaveReceipt, remote::PairedDevice), PreHelloCommitError> {
        let (receipt, _, _) = self
            .enqueue_save(
                SaveRequest {
                    host_generation,
                    host_public_key: Some(host_public_key),
                    trust,
                    root,
                    is_reset: false,
                    require_revocations_writable: false,
                    target_revoke_key: None,
                    binding_change: None,
                    binding_liveness: None,
                    tailscale_op: Some(TailscaleSaveOp::ConfirmAdmission {
                        pairing_public_key,
                        device_name,
                        now,
                        installation_public_key,
                        peer_node,
                        expected_grant_scope,
                        expected_policy_generation,
                        expected_binding_generation,
                        liveness,
                    }),
                    #[cfg(test)]
                    allow_test_gate: true,
                },
                false,
            )
            .await
            .map_err(|_| PreHelloCommitError::Uncertain)?
            .map_err(|err| match err {
                PersistError::MagicDns(reason) => PreHelloCommitError::ProvenNoWrite(reason),
                PersistError::Io(_) | PersistError::Binding(_) => PreHelloCommitError::Uncertain,
            })?;
        if !receipt.wrote_disk {
            return Err(PreHelloCommitError::ProvenNoWrite(
                channel::TailscaleRejectReason::PolicyChanged,
            ));
        }
        let Some(device) = receipt.committed_device.clone() else {
            return Err(PreHelloCommitError::Uncertain);
        };
        Ok((receipt, device))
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
        let mut private_match_changed = receipt.private_match_changed;
        let tailscale_admission_changed = receipt.tailscale_admission_changed;
        if let Some(ref device) = receipt.committed_device {
            let not_revoked = !receipt.durable_revoked_keys.contains(&device.public_key)
                && machine.host_public_key().as_deref().is_none_or(|hp| {
                    !self.is_key_restricted(hp, &device.public_key)
                        && !machine.trust.is_key_revoked(hp, &device.public_key)
                });
            if not_revoked {
                if let Some(existing) = machine
                    .trust
                    .devices
                    .iter_mut()
                    .find(|d| d.public_key == device.public_key)
                {
                    existing.name = device.name.clone();
                    existing.last_seen_at = device.last_seen_at;
                } else {
                    machine.trust.devices.push(device.clone());
                }
                changed = true;
                private_match_changed = true;
            }
        }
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
            tailscale_admission_changed,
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
                        PendingScope::Pin => pending.method == PairingMethod::Pin,
                        PendingScope::Link => pending.method == PairingMethod::Link,
                        PendingScope::Tailscale => pending.method == PairingMethod::MagicDns,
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
            tailscale_provider: None,
            tailscale_feedback: VecDeque::new(),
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
    pub fn set_tailscale_provider(&mut self, provider: Arc<dyn TailscaleProvider>) {
        self.tailscale_provider = Some(provider);
    }
    pub fn take_tailscale_feedback(&mut self) -> Vec<TailscaleChannelFeedback> {
        self.tailscale_feedback.drain(..).collect()
    }
    pub fn cancel_pending_tailscale(&mut self) {
        let ids: Vec<u32> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.is_magicdns_pending
                    || matches!(entry.pair, Some(ActivePair::TailscaleConfirm { .. }))
            })
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            self.closed(id);
        }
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
                RouteKind::Relay,
                None,
                None,
                None,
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
                socket_meta: None,
                binding_cancel: None,
                input: Some(input),
                closing: Some(closing),
                alive: CancelOnDrop(CancellationToken::new()),
                budget,
                abort: task.abort_handle(),
                pair: None,
                is_magicdns_pending: false,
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
            socket_meta,
            deadline,
            binding_cancel,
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
        let serve_socket_meta = socket_meta.clone();
        let serve_binding_cancel = binding_cancel.clone();
        let serve_tailscale_provider = self.tailscale_provider.clone();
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
                route,
                Some(serve_socket_meta),
                Some(serve_binding_cancel),
                serve_tailscale_provider,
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
                socket_meta: Some(socket_meta),
                binding_cancel: Some(binding_cancel),
                input: None,
                closing: Some(closing),
                alive: CancelOnDrop(CancellationToken::new()),
                budget,
                abort: task.abort_handle(),
                pair: None,
                is_magicdns_pending: false,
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
                let fingerprint = entry.fingerprint.clone()?;
                let public_key = entry.public_key.clone()?;
                let bg_node_learn = (route == RouteKind::Tailscale)
                    .then(|| {
                        let meta = entry.socket_meta.clone()?;
                        if !meta.tunnel_verified {
                            return None;
                        }
                        let provider = self.tailscale_provider.clone()?;
                        let host_pub = machine.host_public_key()?;
                        Some((
                            meta,
                            provider,
                            host_pub,
                            entry.alive.0.clone(),
                            entry.binding_cancel.clone(),
                        ))
                    })
                    .flatten();
                if let Some(host_pub) = machine.host_public_key() {
                    if self.writes.is_key_restricted(&host_pub, &public_key)
                        || machine.trust.is_key_revoked(&host_pub, &public_key)
                    {
                        self.closed(channel);
                        return (route == RouteKind::Relay).then(|| close_message(channel));
                    }
                }
                let device = machine
                    .trust
                    .devices
                    .iter_mut()
                    .find(|device| device.public_key == public_key)?;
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
                // Learn verified Tailscale node asynchronously on authenticated direct Tailscale
                // connections without ever delaying Hello/Welcome or reconnects.
                if let Some((meta, provider, host_pub, alive_cancel, binding_cancel)) =
                    bg_node_learn
                {
                    let writes = self.writes.clone();
                    let host_generation = machine.identity_generation;
                    let trust_snapshot = machine.trust.clone();
                    let save_root = root.to_path_buf();
                    let learn_key = public_key.clone();
                    tokio::spawn(async move {
                        let req_cancel = CancellationToken::new();
                        let deadline = std::time::Instant::now() + Duration::from_secs(5);
                        let local_ip = meta.local_addr.ip();
                        let peer_ip = meta.peer_addr.ip();
                        let verified = tokio::select! {
                            biased;
                            _ = alive_cancel.cancelled() => return,
                            _ = async {
                                match &binding_cancel {
                                    Some(tok) => tok.cancelled().await,
                                    None => std::future::pending().await,
                                }
                            } => return,
                            res = tokio::time::timeout(Duration::from_secs(5), async {
                                let local = provider.probe_local_identity(&req_cancel).await.ok()?;
                                if !local.tailscale_ips.contains(&local_ip) || local.tailscale_ips.contains(&peer_ip) {
                                    return None;
                                }
                                let peer = provider
                                    .verify_peer_endpoint(&local, meta.local_addr, meta.peer_addr, &req_cancel)
                                    .await
                                    .ok()?;
                                Some(TailscaleNodeId {
                                    control_authority: local.scope.control_authority,
                                    tailnet_stable_id: local.scope.tailnet_stable_id,
                                    node_id: peer.stable_node_id,
                                })
                            }) => match res {
                                Ok(Some(node)) => node,
                                _ => return,
                            },
                        };
                        if alive_cancel.is_cancelled()
                            || binding_cancel
                                .as_ref()
                                .is_some_and(CancellationToken::is_cancelled)
                            || meta.binding_generation
                                != writes.current_tailscale_binding_generation()
                        {
                            return;
                        }
                        let liveness = ProofLiveness {
                            channel: alive_cancel,
                            request: binding_cancel.unwrap_or(req_cancel),
                            deadline,
                        };
                        let Ok(_permit) = writes.slots.clone().try_acquire_owned() else {
                            // Still record in-memory evidence synchronously so a concurrent revoke
                            // blocks this verified node even if writer slots are saturated.
                            let _ = writes.record_in_memory_node(&host_pub, &learn_key, verified);
                            return;
                        };
                        let _ = writes
                            .learn_tailscale_node_with_liveness(
                                host_generation,
                                host_pub,
                                learn_key,
                                verified,
                                trust_snapshot,
                                save_root,
                                Some(liveness),
                                meta.binding_generation,
                            )
                            .await;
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
                                    method: meta.method,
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
                        .filter(|meta| meta.method == PairingMethod::Pin)
                        .map(|_| machine.pin_generation),
                    link_generation: paired
                        .filter(|meta| meta.method == PairingMethod::Link)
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
            Event::TailscaleHandshake {
                channel,
                instance,
                frame,
                verified,
                reply,
            } => {
                let Some(entry) = self
                    .entries
                    .get_mut(&channel)
                    .filter(|entry| entry.instance == instance)
                else {
                    let _ = reply.send(TailscaleHostDecision::RejectPlain(Reject::BadHandshake));
                    return None;
                };
                let observed_local = verified.local.clone();
                let (decision, confirmed_owner_change) =
                    authorize_tailscale_open(entry, &frame, verified, machine, &self.writes);
                if confirmed_owner_change {
                    self.clear_grant_on_confirmed_owner_change(machine, root);
                    self.tailscale_feedback.push_back(TailscaleChannelFeedback {
                        confirmed_owner_change: true,
                        observed_local: Some(observed_local),
                        probe_failed: None,
                    });
                } else {
                    self.tailscale_feedback.push_back(TailscaleChannelFeedback {
                        confirmed_owner_change: false,
                        observed_local: Some(observed_local),
                        probe_failed: None,
                    });
                }
                let _ = reply.send(decision);
                None
            }
            Event::TailscaleConfirmFinish {
                channel,
                instance,
                frame,
                reply,
            } => {
                let Some(entry) = self
                    .entries
                    .get_mut(&channel)
                    .filter(|entry| entry.instance == instance)
                else {
                    let _ = reply.send(TailscaleHostDecision::RejectPlain(Reject::BadHandshake));
                    return None;
                };
                let decision = authorize_tailscale_finish(entry, &frame, machine, &self.writes);
                let _ = reply.send(decision);
                None
            }
            Event::TailscalePreHelloProof {
                channel,
                instance,
                context,
                device,
                proof,
                refreshed,
                expected_revision,
                binding_generation,
                cancel,
                deadline,
                reply,
            } => {
                let Some(entry) = self
                    .entries
                    .get(&channel)
                    .filter(|entry| entry.instance == instance && !entry.ready)
                else {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::PolicyChanged,
                    )));
                    return None;
                };
                if Instant::now() >= entry.deadline || machine.sleeping || machine.shutting_down {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::PolicyChanged,
                    )));
                    return None;
                }
                let liveness = ProofLiveness {
                    channel: entry.alive.0.clone(),
                    request: cancel,
                    deadline,
                };
                if !liveness.is_live() {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::PolicyChanged,
                    )));
                    return None;
                }
                if binding_generation != self.writes.current_tailscale_binding_generation() {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::PolicyChanged,
                    )));
                    return None;
                }
                if !self.writes.all_tailscale_listeners_verified() {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::Unavailable,
                    )));
                    return None;
                }
                let Some(host_key) = machine
                    .identity
                    .as_ref()
                    .and_then(|identity| identity.host_key().ok())
                else {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::Disabled,
                    )));
                    return None;
                };
                let host_pub = remote::encode_key(&host_key.public);
                let pairing_pub = remote::encode_key(&device.public_key);
                if host_key.public.as_slice() != context.host_public_key
                    || device.public_key != context.client_pairing_public_key
                    || context.operation != channel::HandshakeOperation::MagicDnsConfirm
                {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::BadHandshake,
                    )));
                    return None;
                }
                if self.writes.tailscale_history_unreadable()
                    || self.writes.tailscale_reconciliation_pending()
                {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::Disabled,
                    )));
                    return None;
                }
                let Some(grant) = self.writes.tailscale_grant() else {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::Disabled,
                    )));
                    return None;
                };
                match refreshed.local.scope.compare_to_grant(&grant.scope()) {
                    ScopeComparison::Matches => {}
                    ScopeComparison::ConfirmedChange => {
                        if let Some(entry) = self
                            .entries
                            .get_mut(&channel)
                            .filter(|entry| entry.instance == instance)
                        {
                            entry.is_magicdns_pending = false;
                            entry.pair = None;
                        }
                        self.clear_grant_on_confirmed_owner_change(machine, root);
                        self.tailscale_feedback.push_back(TailscaleChannelFeedback {
                            confirmed_owner_change: true,
                            observed_local: Some(refreshed.local.clone()),
                            probe_failed: None,
                        });
                        let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                            channel::TailscaleRejectReason::Disabled,
                        )));
                        return None;
                    }
                }
                let peer_node = refreshed.peer_node_id();
                if self.writes.is_key_restricted(&host_pub, &pairing_pub)
                    || machine.trust.is_key_revoked(&host_pub, &pairing_pub)
                {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::Revoked,
                    )));
                    return None;
                }
                match self.writes.check_tailscale_node_admission(
                    &host_pub,
                    &peer_node,
                    &machine.trust,
                ) {
                    InstallationAdmissionCheck::Allowed => {}
                    InstallationAdmissionCheck::Blocked => {
                        let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                            channel::TailscaleRejectReason::Revoked,
                        )));
                        return None;
                    }
                    InstallationAdmissionCheck::Unavailable => {
                        let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                            channel::TailscaleRejectReason::Disabled,
                        )));
                        return None;
                    }
                }
                if expected_revision != self.writes.tailscale_policy_revision() {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::PolicyChanged,
                    )));
                    return None;
                }
                let verified_proof = match channel::verify_installation_proof(
                    NoiseKeys {
                        private: &host_key.private,
                        fixed_ephemeral: None,
                    },
                    &context,
                    &proof,
                ) {
                    Ok(v) => v,
                    Err(_) => {
                        let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                            channel::TailscaleRejectReason::BadHandshake,
                        )));
                        return None;
                    }
                };
                let installation_pub = remote::encode_key(verified_proof.installation_public_key());
                let proof_reply_bytes = *verified_proof.reply();
                match self.writes.check_installation_admission(
                    &host_pub,
                    &installation_pub,
                    &machine.trust,
                ) {
                    InstallationAdmissionCheck::Allowed => {}
                    InstallationAdmissionCheck::Blocked => {
                        let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                            channel::TailscaleRejectReason::Revoked,
                        )));
                        return None;
                    }
                    InstallationAdmissionCheck::Unavailable => {
                        let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                            channel::TailscaleRejectReason::Disabled,
                        )));
                        return None;
                    }
                }
                let Ok(permit) = self.writes.slots.clone().try_acquire_owned() else {
                    let _ = reply.send(Err(PreHelloCommitError::ProvenNoWrite(
                        channel::TailscaleRejectReason::BadHandshake,
                    )));
                    return None;
                };
                let writes = self.writes.clone();
                let tx = self.tx.clone();
                let host_generation = machine.identity_generation;
                let expected_policy_generation = expected_revision.generation;
                let expected_grant_scope = grant.scope();
                let trust_snapshot = machine.trust.clone();
                let save_root = root.to_path_buf();
                let now = clock.now();
                tokio::spawn(async move {
                    let _permit = permit;
                    let result = writes
                        .commit_magicdns_admission(
                            host_generation,
                            host_pub,
                            device.public_key,
                            device.name,
                            now,
                            installation_pub,
                            peer_node,
                            expected_grant_scope,
                            expected_policy_generation,
                            binding_generation,
                            liveness,
                            trust_snapshot,
                            save_root,
                        )
                        .await
                        .map(|(receipt, committed_device)| {
                            (receipt, proof_reply_bytes, committed_device)
                        });
                    #[cfg(test)]
                    if result.is_ok() {
                        if let Some(gate) = writes.take_after_magicdns_commit_gate() {
                            gate.wait().await;
                        }
                    }
                    let _ = tx
                        .send(Event::TailscalePreHelloProofDone {
                            channel,
                            instance,
                            result,
                            reply,
                        })
                        .await;
                });
                None
            }
            Event::TailscalePreHelloProofDone {
                channel,
                instance,
                result,
                reply,
            } => {
                match result {
                    Ok((receipt, proof_reply_bytes, device)) => {
                        let _ = self.writes.reconcile_receipt(&receipt, machine);
                        let host_pub = machine.host_public_key();
                        let still_valid = host_pub.as_deref().is_none_or(|hp| {
                            !self.writes.is_key_restricted(hp, &device.public_key)
                                && !machine.trust.is_key_revoked(hp, &device.public_key)
                        }) && machine
                            .trust
                            .devices
                            .iter()
                            .any(|d| d.public_key == device.public_key);
                        let entry = self
                            .entries
                            .get_mut(&channel)
                            .filter(|entry| entry.instance == instance && !entry.ready)?;
                        entry.is_magicdns_pending = false;
                        if !still_valid {
                            // Row was already durably committed; never send a retry-permitting
                            // pre-commit refusal after commit.
                            let _ = reply.send(Err(PreHelloCommitError::Uncertain));
                            return None;
                        }
                        entry.fingerprint = Some(device.fingerprint.clone());
                        entry.public_key = Some(device.public_key.clone());
                        events.emit(
                            "remote/paired",
                            &serde_json::json!({
                                "name": device.name,
                                "fingerprint": device.fingerprint,
                                "consumed_window": false,
                            }),
                        );
                        let linger_token = self.linger.token(&device.fingerprint);
                        let _ = reply.send(Ok((
                            proof_reply_bytes,
                            device.name,
                            device.fingerprint,
                            linger_token,
                        )));
                    }
                    Err(err) => {
                        if let Some(entry) = self
                            .entries
                            .get_mut(&channel)
                            .filter(|entry| entry.instance == instance)
                        {
                            entry.is_magicdns_pending = false;
                        }
                        let _ = reply.send(Err(err));
                    }
                }
                None
            }
            Event::TailscaleConfirmedOwnerChange { channel, instance } => {
                if let Some(entry) = self
                    .entries
                    .get_mut(&channel)
                    .filter(|entry| entry.instance == instance)
                {
                    entry.is_magicdns_pending = false;
                    entry.pair = None;
                    self.clear_grant_on_confirmed_owner_change(machine, root);
                    self.tailscale_feedback.push_back(TailscaleChannelFeedback {
                        confirmed_owner_change: true,
                        observed_local: None,
                        probe_failed: None,
                    });
                }
                None
            }
            Event::TailscaleLocalIdentityObserved {
                channel,
                instance,
                local,
            } => {
                if let Some(entry) = self
                    .entries
                    .get_mut(&channel)
                    .filter(|entry| entry.instance == instance)
                {
                    // This terminal no-write event is sent before `serve` flushes its pre-commit
                    // refusal; clear pending state on this entry first so cancelling other pending
                    // MagicDNS entries cannot abort this channel's own writer before flush.
                    entry.is_magicdns_pending = false;
                    entry.pair = None;
                    let changed = self.writes.tailscale_grant().is_some_and(|grant| {
                        local.scope.compare_to_grant(&grant.scope())
                            == ScopeComparison::ConfirmedChange
                    });
                    if changed {
                        self.clear_grant_on_confirmed_owner_change(machine, root);
                    }
                    self.tailscale_feedback.push_back(TailscaleChannelFeedback {
                        confirmed_owner_change: changed,
                        observed_local: Some(*local),
                        probe_failed: None,
                    });
                }
                None
            }
            Event::TailscaleLocalProbeFailed {
                channel,
                instance,
                err,
            } => {
                if let Some(entry) = self
                    .entries
                    .get_mut(&channel)
                    .filter(|entry| entry.instance == instance)
                {
                    entry.is_magicdns_pending = false;
                    entry.pair = None;
                    let next_gen = machine.advance_tailscale_policy_generation();
                    self.writes.sync_tailscale_policy_generation(next_gen);
                    self.cancel_pending_tailscale();
                    self.tailscale_feedback.push_back(TailscaleChannelFeedback {
                        confirmed_owner_change: false,
                        observed_local: None,
                        probe_failed: Some(err),
                    });
                }
                None
            }
            Event::TailscaleLocalTunnelUnavailable {
                channel,
                instance,
                local,
                err,
            } => {
                if let Some(entry) = self
                    .entries
                    .get_mut(&channel)
                    .filter(|entry| entry.instance == instance)
                {
                    // Mark this exact matching entry no longer pending before cancelling other
                    // pending MagicDNS entries so a multithreaded actor-first schedule never aborts
                    // this connection's writer before its encrypted pre-commit denial flushes.
                    entry.is_magicdns_pending = false;
                    entry.pair = None;
                    let changed = self.writes.tailscale_grant().is_some_and(|grant| {
                        local.scope.compare_to_grant(&grant.scope())
                            == ScopeComparison::ConfirmedChange
                    });
                    if changed {
                        self.clear_grant_on_confirmed_owner_change(machine, root);
                    } else {
                        let next_gen = machine.advance_tailscale_policy_generation();
                        self.writes.sync_tailscale_policy_generation(next_gen);
                        self.cancel_pending_tailscale();
                    }
                    self.tailscale_feedback.push_back(TailscaleChannelFeedback {
                        confirmed_owner_change: changed,
                        observed_local: changed.then_some(*local),
                        probe_failed: Some(err),
                    });
                }
                None
            }
        }
    }

    fn clear_grant_on_confirmed_owner_change(&mut self, machine: &mut Machine, root: &Path) {
        let next_gen = machine.advance_tailscale_policy_generation();
        self.writes.begin_tailscale_grant_clear(next_gen);
        self.cancel_pending_tailscale();
        let Some(host_pub) = machine.host_public_key() else {
            self.writes
                .mark_grant_clear_failed(machine.identity_generation);
            return;
        };
        let writes = self.writes.clone();
        let host_generation = machine.identity_generation;
        let trust = machine.trust.clone();
        let save_root = root.to_path_buf();
        tokio::spawn(async move {
            if let Err(err) = writes
                .persist_tailscale_grant_clear(
                    host_generation,
                    host_pub,
                    next_gen,
                    trust,
                    save_root,
                )
                .await
            {
                log::warn!(
                    "remote: could not persist Tailscale owner-change grant clear ({err}); keeping name pairing stopped until cleared"
                );
                writes.mark_grant_clear_failed(host_generation);
            }
        });
    }
}

#[derive(Clone, Copy)]
struct PairedMeta {
    method: PairingMethod,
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
                        method: PairingMethod::Pin,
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
                        method: PairingMethod::Link,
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
        Some(ActivePair::TailscaleConfirm { .. }) => Err(Reject::BadHandshake),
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

fn host_display_name(machine: &Machine) -> String {
    machine
        .status
        .host_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| {
            if machine.host.hostname.trim().is_empty() {
                "Runner".into()
            } else {
                machine.host.hostname.clone()
            }
        })
}

fn authorize_tailscale_open(
    entry: &mut Entry,
    frame: &[u8],
    verified: Box<VerifiedTailscaleHandshake>,
    machine: &Machine,
    writes: &TrustWrites,
) -> (TailscaleHostDecision, bool) {
    if Instant::now() >= entry.deadline
        || entry.route != RouteKind::Tailscale
        || !entry
            .socket_meta
            .as_ref()
            .is_some_and(|meta| meta.tunnel_verified)
        || machine.sleeping
        || machine.shutting_down
        || machine.in_recovery
    {
        return (
            TailscaleHostDecision::RejectPlain(Reject::BadHandshake),
            false,
        );
    }
    if verified.binding_generation != writes.current_tailscale_binding_generation() {
        return (
            TailscaleHostDecision::RejectTailscale(channel::TailscaleRejectReason::PolicyChanged),
            false,
        );
    }
    let Some(host_key) = machine
        .identity
        .as_ref()
        .and_then(|identity| identity.host_key().ok())
    else {
        return (
            TailscaleHostDecision::RejectTailscale(channel::TailscaleRejectReason::Disabled),
            false,
        );
    };
    let host_pub = remote::encode_key(&host_key.public);
    if writes.tailscale_history_unreadable() || writes.tailscale_reconciliation_pending() {
        return (
            TailscaleHostDecision::RejectTailscale(channel::TailscaleRejectReason::Disabled),
            false,
        );
    }
    let Some(grant) = writes.tailscale_grant() else {
        return (
            TailscaleHostDecision::RejectTailscale(channel::TailscaleRejectReason::Disabled),
            false,
        );
    };
    match verified.local.scope.compare_to_grant(&grant.scope()) {
        ScopeComparison::Matches => {}
        ScopeComparison::ConfirmedChange => {
            return (
                TailscaleHostDecision::RejectTailscale(channel::TailscaleRejectReason::Disabled),
                true,
            );
        }
    }
    if !writes.all_tailscale_listeners_verified() {
        return (
            TailscaleHostDecision::RejectTailscale(channel::TailscaleRejectReason::Unavailable),
            false,
        );
    }
    let peer_node = verified.peer_node_id();
    match writes.check_tailscale_node_admission(&host_pub, &peer_node, &machine.trust) {
        InstallationAdmissionCheck::Allowed => {}
        InstallationAdmissionCheck::Blocked => {
            return (
                TailscaleHostDecision::RejectTailscale(channel::TailscaleRejectReason::Revoked),
                false,
            );
        }
        InstallationAdmissionCheck::Unavailable => {
            return (
                TailscaleHostDecision::RejectTailscale(channel::TailscaleRejectReason::Disabled),
                false,
            );
        }
    }
    let Ok(open) = channel::parse_tailscale_pair_open(frame) else {
        return (
            TailscaleHostDecision::RejectPlain(Reject::BadHandshake),
            false,
        );
    };
    let op = match open {
        channel::TailscalePairOpen::Preview { .. } => channel::TailscalePairOp::Preview,
        channel::TailscalePairOpen::Confirm { .. } => channel::TailscalePairOp::Confirm,
    };
    let prologue = verified.prologue(op);
    let current_revision = writes.tailscale_policy_revision();
    let keys = NoiseKeys {
        private: &host_key.private,
        fixed_ephemeral: None,
    };
    let host_name = host_display_name(machine);
    match op {
        channel::TailscalePairOp::Preview => {
            let payload = channel::TailscalePreviewPayload {
                host_name,
                platform: machine.host.platform.clone(),
                runner_version: machine.host.runner_version.clone(),
                policy_revision: current_revision,
            };
            match channel::host_tailscale_preview(keys, &prologue, frame, &payload) {
                Ok(reply) => (TailscaleHostDecision::PreviewReply(reply), false),
                Err(_) => (
                    TailscaleHostDecision::RejectPlain(Reject::BadHandshake),
                    false,
                ),
            }
        }
        channel::TailscalePairOp::Confirm => {
            match channel::TailscaleConfirmHost::start(
                keys,
                &prologue,
                frame,
                &host_name,
                &current_revision,
            ) {
                Ok((confirm_host, reply)) => {
                    let binding_generation = verified.binding_generation;
                    entry.is_magicdns_pending = true;
                    entry.pair = Some(ActivePair::TailscaleConfirm {
                        host: confirm_host,
                        verified,
                        expected_revision: current_revision,
                        binding_generation,
                    });
                    (TailscaleHostDecision::Reply(reply), false)
                }
                Err(channel::TailscaleConfirmError::PolicyChanged) => (
                    TailscaleHostDecision::RejectTailscale(
                        channel::TailscaleRejectReason::PolicyChanged,
                    ),
                    false,
                ),
                Err(
                    channel::TailscaleConfirmError::BadHandshake
                    | channel::TailscaleConfirmError::HostKeyMismatch,
                ) => (
                    TailscaleHostDecision::RejectPlain(Reject::BadHandshake),
                    false,
                ),
            }
        }
    }
}

fn authorize_tailscale_finish(
    entry: &mut Entry,
    frame: &[u8],
    machine: &Machine,
    writes: &TrustWrites,
) -> TailscaleHostDecision {
    let Some(ActivePair::TailscaleConfirm {
        host,
        verified,
        expected_revision,
        binding_generation,
    }) = entry.pair.take()
    else {
        entry.is_magicdns_pending = false;
        return TailscaleHostDecision::RejectPlain(Reject::BadHandshake);
    };
    // Finish the Noise XX handshake FIRST so any typed post-message-3 denial travels encrypted
    // inside `Records` instead of leaking a plaintext typed frame to a client already expecting
    // encrypted pre-Hello records.
    let (transport, device, context) = match host.finish(frame) {
        Ok(done) => done,
        Err(_) => {
            entry.is_magicdns_pending = false;
            return TailscaleHostDecision::RejectPlain(Reject::BadHandshake);
        }
    };
    if Instant::now() >= entry.deadline
        || machine.sleeping
        || machine.shutting_down
        || binding_generation != writes.current_tailscale_binding_generation()
        || expected_revision != writes.tailscale_policy_revision()
    {
        entry.is_magicdns_pending = false;
        return TailscaleHostDecision::RejectEncrypted {
            transport: Box::new(transport),
            reason: channel::TailscaleRejectReason::PolicyChanged,
        };
    }
    if !writes.all_tailscale_listeners_verified() {
        entry.is_magicdns_pending = false;
        return TailscaleHostDecision::RejectEncrypted {
            transport: Box::new(transport),
            reason: channel::TailscaleRejectReason::Unavailable,
        };
    }
    let Some(host_pub) = machine.host_public_key() else {
        entry.is_magicdns_pending = false;
        return TailscaleHostDecision::RejectEncrypted {
            transport: Box::new(transport),
            reason: channel::TailscaleRejectReason::Disabled,
        };
    };
    if writes.tailscale_grant().is_none()
        || writes.tailscale_history_unreadable()
        || writes.tailscale_reconciliation_pending()
    {
        entry.is_magicdns_pending = false;
        return TailscaleHostDecision::RejectEncrypted {
            transport: Box::new(transport),
            reason: channel::TailscaleRejectReason::Disabled,
        };
    }
    let peer_node = verified.peer_node_id();
    match writes.check_tailscale_node_admission(&host_pub, &peer_node, &machine.trust) {
        InstallationAdmissionCheck::Allowed => {}
        InstallationAdmissionCheck::Blocked => {
            entry.is_magicdns_pending = false;
            return TailscaleHostDecision::RejectEncrypted {
                transport: Box::new(transport),
                reason: channel::TailscaleRejectReason::Revoked,
            };
        }
        InstallationAdmissionCheck::Unavailable => {
            entry.is_magicdns_pending = false;
            return TailscaleHostDecision::RejectEncrypted {
                transport: Box::new(transport),
                reason: channel::TailscaleRejectReason::Disabled,
            };
        }
    }
    let encoded = remote::encode_key(&device.public_key);
    if writes.is_key_restricted(&host_pub, &encoded)
        || machine.trust.is_key_revoked(&host_pub, &encoded)
    {
        entry.is_magicdns_pending = false;
        return TailscaleHostDecision::RejectEncrypted {
            transport: Box::new(transport),
            reason: channel::TailscaleRejectReason::Revoked,
        };
    }
    // Hold the connection pending before `Hello` until the mandatory pre-Hello
    // installation proof is verified and durably committed.
    TailscaleHostDecision::AwaitPreHelloProof {
        transport: Box::new(transport),
        context,
        device,
        verified,
        expected_revision,
        binding_generation,
    }
}

enum VerifyTailscaleOutcome {
    Verified(VerifiedTailscaleHandshake),
    /// Local Tailscale identity succeeded, then local IP validation or peer verification failed.
    /// Still delivered to the actor so confirmed local owner changes clear any saved grant
    /// independently of peer verification success.
    LocalOnly(VerifiedLocalTailscale),
    /// Local Tailscale identity succeeded, then live tunnel verification for the actual local
    /// binding or any OS-present self IP failed. Carries `local` so confirmed owner changes still
    /// clear any saved grant while same-owner forwarding/tunnel loss updates host status without
    /// erasing a saved grant.
    TunnelUnavailable {
        local: VerifiedLocalTailscale,
        err: TailscaleIdentityUnavailable,
    },
    ProbeFailed(TailscaleIdentityUnavailable),
    Cancelled,
}

async fn verify_tailscale_connection(
    provider: &Arc<dyn TailscaleProvider>,
    meta: &DirectSocketMeta,
    deadline: Instant,
    binding_cancel: &Option<CancellationToken>,
) -> VerifyTailscaleOutcome {
    if !meta.tunnel_verified {
        return VerifyTailscaleOutcome::Cancelled;
    }
    let cancel = CancellationToken::new();
    let _cancel_guard = CancelOnDrop(cancel.clone());
    let local_ip = meta.local_addr.ip();
    let peer_ip = meta.peer_addr.ip();
    let probe = async {
        let local = match provider.probe_local_identity(&cancel).await {
            Ok(local) => local,
            Err(err) => return VerifyTailscaleOutcome::ProbeFailed(err),
        };
        if !local.tailscale_ips.contains(&local_ip) || local.tailscale_ips.contains(&peer_ip) {
            return VerifyTailscaleOutcome::LocalOnly(local);
        }
        // Fail closed when the accepted socket lacks verified interface name or index evidence.
        let (Some(expected_iface), Some(expected_if_index)) = (
            meta.tunnel_interface.clone(),
            meta.tunnel_if_index.filter(|&idx| idx > 0),
        ) else {
            return VerifyTailscaleOutcome::TunnelUnavailable {
                local,
                err: TailscaleIdentityUnavailable::TunnelProofUnavailable,
            };
        };
        // Recheck every OS-present self IP freshly ONCE through the provider, reusing the
        // single result for `local_ip` to verify BOTH interface name and interface index so an
        // unbound blocked family, a same-name/new-if_index interface recreation, or a
        // `NoMatchingInterface` on the actual socket never slips through at open or final proof.
        let check_provider = provider.clone();
        let check_ips = local.tailscale_ips.clone();
        let tunnel_check = tokio::task::spawn_blocking(move || {
            let mut results = Vec::with_capacity(check_ips.len());
            let mut seen_ips = HashSet::with_capacity(check_ips.len());
            let mut local_matches = false;
            let mut local_is_forwarding = false;
            for ip in check_ips {
                if !seen_ips.insert(ip) {
                    continue;
                }
                let res = check_provider.verify_tunnel_for_ip(ip);
                if ip == local_ip {
                    match &res {
                        Ok(binding) => {
                            local_matches = binding.interface == expected_iface
                                && binding.if_index == expected_if_index;
                        }
                        Err(super::tailscale::TunnelProofError::IpForwardingEnabled) => {
                            local_is_forwarding = true;
                        }
                        Err(_) => {}
                    }
                }
                results.push(res);
            }
            let all_check = super::tailscale::classify_host_tunnel_checks(&results);
            if !local_matches {
                return if local_is_forwarding {
                    match all_check {
                        Err(err) => Err(err),
                        Ok(()) => Err(TailscaleIdentityUnavailable::IpForwardingEnabled),
                    }
                } else {
                    Err(TailscaleIdentityUnavailable::TunnelProofUnavailable)
                };
            }
            all_check
        })
        .await
        .unwrap_or(Err(TailscaleIdentityUnavailable::TunnelProofUnavailable));
        if let Err(err) = tunnel_check {
            return VerifyTailscaleOutcome::TunnelUnavailable { local, err };
        }
        match provider
            .verify_peer_endpoint(&local, meta.local_addr, meta.peer_addr, &cancel)
            .await
        {
            Ok(peer) => VerifyTailscaleOutcome::Verified(VerifiedTailscaleHandshake {
                local,
                peer,
                binding_generation: meta.binding_generation,
            }),
            Err(_) => VerifyTailscaleOutcome::LocalOnly(local),
        }
    };
    tokio::select! {
        biased;
        _ = async {
            match binding_cancel {
                Some(tok) => tok.cancelled().await,
                None => std::future::pending().await,
            }
        } => VerifyTailscaleOutcome::Cancelled,
        res = tokio::time::timeout_at(deadline, probe) => match res {
            Ok(outcome) => outcome,
            Err(_) => VerifyTailscaleOutcome::Cancelled,
        },
    }
}

async fn flush_encrypted_record(
    records: &mut Records,
    sink: &ChannelSink,
    payload: Vec<u8>,
) -> Result<(), &'static str> {
    records.queue(payload).map_err(|_| "message too large")?;
    while let Some(frame) = records
        .next_frame_at(Instant::now().into_std())
        .map_err(|_| "invalid record")?
    {
        sink.send(frame).await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn serve(
    id: u32,
    instance: u64,
    route: RouteKind,
    socket_meta: Option<DirectSocketMeta>,
    binding_cancel: Option<CancellationToken>,
    tailscale_provider: Option<Arc<dyn TailscaleProvider>>,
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
    enum HandshakeReady {
        Closed,
        Open {
            records: Box<Records>,
            context: HandshakeContext,
            name: String,
            fingerprint: String,
            linger_token: crate::companion::LingerToken,
            proof_already_completed: bool,
        },
    }

    let in_encrypted_pre_hello = std::sync::atomic::AtomicBool::new(false);
    let binding_retired = async {
        match binding_cancel.as_ref() {
            Some(tok) => {
                tok.cancelled().await;
                if in_encrypted_pre_hello.load(Ordering::Acquire) {
                    // Inner pre-Hello handler observes `binding_cancel` and sends the encrypted
                    // `PolicyChanged` rejection before closing; wait rather than racing it.
                    std::future::pending::<()>().await;
                }
            }
            None => std::future::pending().await,
        }
    };
    let handshake = async {
        let first_frame = input.recv().await.ok_or("route closed")?.frame;
        if first_frame.first() == Some(&(channel::Kind::TailscalePair as u8)) {
            let Some(meta) = socket_meta
                .as_ref()
                .filter(|m| route == RouteKind::Tailscale && m.tunnel_verified)
            else {
                sink.send(Reject::BadHandshake.frame()).await?;
                return Ok::<_, &'static str>(HandshakeReady::Closed);
            };
            if channel::parse_tailscale_pair_open(&first_frame).is_err() {
                sink.send(Reject::BadHandshake.frame()).await?;
                return Ok(HandshakeReady::Closed);
            }
            let Some(provider) = tailscale_provider.as_ref() else {
                sink.send(Reject::BadHandshake.frame()).await?;
                return Ok(HandshakeReady::Closed);
            };
            let verified = match verify_tailscale_connection(
                provider,
                meta,
                deadline,
                &binding_cancel,
            )
            .await
            {
                VerifyTailscaleOutcome::Verified(verified) => verified,
                VerifyTailscaleOutcome::LocalOnly(local) => {
                    let _ = tx
                        .send(Event::TailscaleLocalIdentityObserved {
                            channel: id,
                            instance,
                            local: Box::new(local),
                        })
                        .await;
                    sink.send(Reject::BadHandshake.frame()).await?;
                    return Ok(HandshakeReady::Closed);
                }
                VerifyTailscaleOutcome::TunnelUnavailable { local, err } => {
                    let _ = tx
                        .send(Event::TailscaleLocalTunnelUnavailable {
                            channel: id,
                            instance,
                            local: Box::new(local),
                            err,
                        })
                        .await;
                    sink.send(Reject::BadHandshake.frame()).await?;
                    return Ok(HandshakeReady::Closed);
                }
                VerifyTailscaleOutcome::ProbeFailed(err) => {
                    let _ = tx
                        .send(Event::TailscaleLocalProbeFailed {
                            channel: id,
                            instance,
                            err,
                        })
                        .await;
                    sink.send(Reject::BadHandshake.frame()).await?;
                    return Ok(HandshakeReady::Closed);
                }
                VerifyTailscaleOutcome::Cancelled => {
                    sink.send(Reject::BadHandshake.frame()).await?;
                    return Ok(HandshakeReady::Closed);
                }
            };
            let (reply, rx) = oneshot::channel();
            tx.send(Event::TailscaleHandshake {
                channel: id,
                instance,
                frame: first_frame,
                verified: Box::new(verified),
                reply,
            })
            .await
            .map_err(|_| "route closed")?;
            match rx.await.map_err(|_| "route closed")? {
                TailscaleHostDecision::PreviewReply(bytes) => {
                    sink.send(bytes).await?;
                    return Ok(HandshakeReady::Closed);
                }
                TailscaleHostDecision::RejectPlain(reason) => {
                    sink.send(reason.frame()).await?;
                    return Ok(HandshakeReady::Closed);
                }
                TailscaleHostDecision::RejectTailscale(reason) => {
                    sink.send(reason.frame()).await?;
                    return Ok(HandshakeReady::Closed);
                }
                TailscaleHostDecision::Reply(msg2) => {
                    sink.send(msg2).await?;
                }
                TailscaleHostDecision::AwaitPreHelloProof { .. }
                | TailscaleHostDecision::RejectEncrypted { .. } => {
                    sink.send(Reject::BadHandshake.frame()).await?;
                    return Ok(HandshakeReady::Closed);
                }
            }
            // Wait for Confirm message 3 (`TailscalePairFinish`).
            let msg3 = tokio::select! {
                biased;
                _ = async {
                    match &binding_cancel {
                        Some(tok) => tok.cancelled().await,
                        None => std::future::pending().await,
                    }
                } => return Ok(HandshakeReady::Closed),
                frame = input.recv() => frame.ok_or("route closed")?.frame,
            };
            let (reply, rx) = oneshot::channel();
            tx.send(Event::TailscaleConfirmFinish {
                channel: id,
                instance,
                frame: msg3,
                reply,
            })
            .await
            .map_err(|_| "route closed")?;
            let (
                transport,
                context,
                device,
                initial_verified,
                expected_revision,
                binding_generation,
            ) = match rx.await.map_err(|_| "route closed")? {
                TailscaleHostDecision::AwaitPreHelloProof {
                    transport,
                    context,
                    device,
                    verified,
                    expected_revision,
                    binding_generation,
                } => (
                    *transport,
                    context,
                    device,
                    verified,
                    expected_revision,
                    binding_generation,
                ),
                TailscaleHostDecision::RejectEncrypted { transport, reason } => {
                    in_encrypted_pre_hello.store(true, Ordering::Release);
                    let mut records = Records::new(*transport);
                    let _ = flush_encrypted_record(
                        &mut records,
                        &sink,
                        channel::encode_pre_hello_reject(reason),
                    )
                    .await;
                    return Ok(HandshakeReady::Closed);
                }
                TailscaleHostDecision::RejectPlain(reason) => {
                    sink.send(reason.frame()).await?;
                    return Ok(HandshakeReady::Closed);
                }
                _ => {
                    return Ok(HandshakeReady::Closed);
                }
            };
            // Connection is held pending before `Hello` on the encrypted `Records` transport.
            // Any refusal from this point forward is sent as an encrypted pre-Hello reject.
            in_encrypted_pre_hello.store(true, Ordering::Release);
            let mut records = Records::new(transport);
            let proof_deadline = deadline
                .checked_sub(Duration::from_millis(50))
                .unwrap_or(deadline)
                .min(Instant::now() + HOST_INSTALLATION_PROOF_DEADLINE);
            let proof_bytes = loop {
                let frame = tokio::select! {
                    biased;
                    _ = async {
                        match &binding_cancel {
                            Some(tok) => tok.cancelled().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let _ = flush_encrypted_record(
                            &mut records,
                            &sink,
                            channel::encode_pre_hello_reject(
                                channel::TailscaleRejectReason::PolicyChanged,
                            ),
                        )
                        .await;
                        return Ok(HandshakeReady::Closed);
                    }
                    _ = tokio::time::sleep_until(proof_deadline) => {
                        let _ = flush_encrypted_record(
                            &mut records,
                            &sink,
                            channel::encode_pre_hello_reject(
                                channel::TailscaleRejectReason::BadHandshake,
                            ),
                        )
                        .await;
                        return Err("pre-hello proof deadline");
                    }
                    frame = input.recv() => frame.ok_or("route closed")?.frame,
                };
                if let Some(plain) = records.receive(&frame).map_err(|_| "invalid record")? {
                    match channel::decode_pre_hello_proof_request(&plain) {
                        Ok(proof) => break *proof,
                        Err(_) => {
                            // Reject early `Hello`, companion commands, or malformed proof frames.
                            let _ = flush_encrypted_record(
                                &mut records,
                                &sink,
                                channel::encode_pre_hello_reject(
                                    channel::TailscaleRejectReason::BadHandshake,
                                ),
                            )
                            .await;
                            return Err("pre-hello proof required");
                        }
                    }
                }
            };
            // Refresh live self & peer Tailscale endpoints before the host's final admission decision.
            let refreshed =
                match verify_tailscale_connection(provider, meta, proof_deadline, &binding_cancel)
                    .await
                {
                    VerifyTailscaleOutcome::Verified(refreshed) => refreshed,
                    VerifyTailscaleOutcome::LocalOnly(local) => {
                        let owner_changed =
                            local.scope.compare_to_grant(&initial_verified.local.scope)
                                == ScopeComparison::ConfirmedChange;
                        let _ = tx
                            .send(Event::TailscaleLocalIdentityObserved {
                                channel: id,
                                instance,
                                local: Box::new(local),
                            })
                            .await;
                        let reason = if owner_changed {
                            channel::TailscaleRejectReason::Disabled
                        } else {
                            channel::TailscaleRejectReason::PolicyChanged
                        };
                        let _ = flush_encrypted_record(
                            &mut records,
                            &sink,
                            channel::encode_pre_hello_reject(reason),
                        )
                        .await;
                        return Ok(HandshakeReady::Closed);
                    }
                    VerifyTailscaleOutcome::TunnelUnavailable { local, err } => {
                        let owner_changed =
                            local.scope.compare_to_grant(&initial_verified.local.scope)
                                == ScopeComparison::ConfirmedChange;
                        let _ = tx
                            .send(Event::TailscaleLocalTunnelUnavailable {
                                channel: id,
                                instance,
                                local: Box::new(local),
                                err,
                            })
                            .await;
                        let reason = if owner_changed {
                            channel::TailscaleRejectReason::Disabled
                        } else {
                            channel::TailscaleRejectReason::Unavailable
                        };
                        let _ = flush_encrypted_record(
                            &mut records,
                            &sink,
                            channel::encode_pre_hello_reject(reason),
                        )
                        .await;
                        return Ok(HandshakeReady::Closed);
                    }
                    VerifyTailscaleOutcome::ProbeFailed(err) => {
                        let _ = tx
                            .send(Event::TailscaleLocalProbeFailed {
                                channel: id,
                                instance,
                                err,
                            })
                            .await;
                        let _ = flush_encrypted_record(
                            &mut records,
                            &sink,
                            channel::encode_pre_hello_reject(
                                channel::TailscaleRejectReason::PolicyChanged,
                            ),
                        )
                        .await;
                        return Ok(HandshakeReady::Closed);
                    }
                    VerifyTailscaleOutcome::Cancelled => {
                        let _ = flush_encrypted_record(
                            &mut records,
                            &sink,
                            channel::encode_pre_hello_reject(
                                channel::TailscaleRejectReason::PolicyChanged,
                            ),
                        )
                        .await;
                        return Ok(HandshakeReady::Closed);
                    }
                };
            match refreshed
                .local
                .scope
                .compare_to_grant(&initial_verified.local.scope)
            {
                ScopeComparison::Matches => {}
                ScopeComparison::ConfirmedChange => {
                    let _ = tx
                        .send(Event::TailscaleConfirmedOwnerChange {
                            channel: id,
                            instance,
                        })
                        .await;
                    let _ = flush_encrypted_record(
                        &mut records,
                        &sink,
                        channel::encode_pre_hello_reject(channel::TailscaleRejectReason::Disabled),
                    )
                    .await;
                    return Ok(HandshakeReady::Closed);
                }
            }
            if refreshed.peer.stable_node_id != initial_verified.peer.stable_node_id {
                let _ = flush_encrypted_record(
                    &mut records,
                    &sink,
                    channel::encode_pre_hello_reject(channel::TailscaleRejectReason::PolicyChanged),
                )
                .await;
                return Ok(HandshakeReady::Closed);
            }
            let proof_cancel = match binding_cancel.as_ref() {
                Some(tok) => tok.child_token(),
                None => CancellationToken::new(),
            };
            let _proof_cancel_guard = CancelOnDrop(proof_cancel.clone());
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(Event::TailscalePreHelloProof {
                channel: id,
                instance,
                context: context.clone(),
                device,
                proof: proof_bytes,
                refreshed: Box::new(refreshed),
                expected_revision,
                binding_generation,
                cancel: proof_cancel,
                deadline: proof_deadline.into_std(),
                reply: reply_tx,
            })
            .await
            .map_err(|_| "route closed")?;
            // Once proof is handed to the actor/writer, any timeout, retired binding, or dropped
            // reply is UNCERTAIN because the trust write may already be durable while completion
            // waits for the actor. Only `ProvenNoWrite` may emit a retry-permitting refusal.
            let commit_outcome = tokio::select! {
                biased;
                _ = async {
                    match &binding_cancel {
                        Some(tok) => tok.cancelled().await,
                        None => std::future::pending().await,
                    }
                } => Err(PreHelloCommitError::Uncertain),
                _ = tokio::time::sleep_until(proof_deadline) => {
                    Err(PreHelloCommitError::Uncertain)
                }
                res = reply_rx => res.unwrap_or(Err(PreHelloCommitError::Uncertain)),
            };
            match commit_outcome {
                Ok((proof_reply_bytes, name, fingerprint, linger_token)) => {
                    flush_encrypted_record(
                        &mut records,
                        &sink,
                        channel::encode_pre_hello_proof_reply(&proof_reply_bytes).to_vec(),
                    )
                    .await?;
                    records.handled();
                    return Ok(HandshakeReady::Open {
                        records: Box::new(records),
                        context,
                        name,
                        fingerprint,
                        linger_token,
                        proof_already_completed: true,
                    });
                }
                Err(PreHelloCommitError::ProvenNoWrite(reason)) => {
                    let _ = flush_encrypted_record(
                        &mut records,
                        &sink,
                        channel::encode_pre_hello_reject(reason),
                    )
                    .await;
                    return Ok(HandshakeReady::Closed);
                }
                Err(PreHelloCommitError::Uncertain) => {
                    return Ok(HandshakeReady::Closed);
                }
            }
        }

        // Existing Connect (0x01), PIN (0x03), and Link (0x08) handshake loop.
        let mut next_frame = Some(first_frame);
        loop {
            let frame = match next_frame.take() {
                Some(frame) => frame,
                None => input.recv().await.ok_or("route closed")?.frame,
            };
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
                    return Ok::<_, &'static str>(HandshakeReady::Open {
                        records: Box::new(Records::new(*transport)),
                        context,
                        name,
                        fingerprint,
                        linger_token,
                        proof_already_completed: false,
                    });
                }
                Decision::Reject(reason) => {
                    sink.send(reason.frame()).await?;
                    return Ok(HandshakeReady::Closed);
                }
            }
        }
    };
    let ready = tokio::select! {
        biased;
        _ = &mut closing_rx => return Ok(()),
        _ = binding_retired => return Err("listener binding retired"),
        result = tokio::time::timeout_at(deadline, handshake) => match result {
            Ok(result) => result?,
            Err(_) => {
                if !in_encrypted_pre_hello.load(Ordering::Acquire) {
                    sink.send(Reject::BadHandshake.frame()).await?;
                }
                return Err("handshake deadline");
            }
        },
    };
    let HandshakeReady::Open {
        records,
        context: handshake_context,
        name,
        fingerprint,
        linger_token,
        proof_already_completed,
    } = ready
    else {
        return Ok(());
    };
    let mut records = *records;
    let mut hello = false;
    let mut adapter = None;
    let mut pending = VecDeque::new();
    let mut queued = 0;
    let mut ending = false;
    let mut closing_closed = false;
    let mut proof_attempted = proof_already_completed;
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
                            let proof_cancel = match binding_cancel.as_ref() {
                                Some(tok) => tok.child_token(),
                                None => CancellationToken::new(),
                            };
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
