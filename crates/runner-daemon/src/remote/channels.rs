use super::{
    direct_listener::{AcceptedDirect, HandshakeGuard},
    machine::Machine,
    pairing_window::{FinishGate, PairingWindow},
    trust::Trust,
    Clock,
};
use futures_util::FutureExt;
use runner_core::{
    companion::{
        self,
        channel::{self, HostPair, NoiseKeys, Records, Reject, Transport},
    },
    remote::{self, Control, DirectEndpoint, RouteKind},
};
use std::{
    collections::{HashMap, VecDeque},
    panic::AssertUnwindSafe,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::{
    sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore},
    task::AbortHandle,
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::Message;

pub(super) const MAX_CHANNELS: usize = 16;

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
    paired: Option<(remote::PairedDevice, Option<u64>)>,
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
    budget: Arc<Semaphore>,
    abort: AbortHandle,
    pair: Option<ActivePair>,
    fingerprint: Option<String>,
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

pub(super) struct TrustWrites {
    issued: AtomicU64,
    saved: Mutex<u64>,
    slots: Arc<Semaphore>,
    // Authorization and save completions must outlive relay loss and remote-task restarts.
    unconfirmed: Mutex<HashMap<String, PendingDevice>>,
    tx: mpsc::Sender<Completion>,
    rx: tokio::sync::Mutex<mpsc::Receiver<Completion>>,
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
        Self {
            issued: AtomicU64::new(0),
            saved: Mutex::new(0),
            slots: Arc::new(Semaphore::new(16)),
            unconfirmed: Mutex::new(HashMap::new()),
            tx,
            rx: tokio::sync::Mutex::new(rx),
        }
    }
}
impl TrustWrites {
    fn job(
        self: &Arc<Self>,
        trust: Trust,
        root: std::path::PathBuf,
    ) -> tokio::task::JoinHandle<Result<(), &'static str>> {
        let generation = self.issued.fetch_add(1, Ordering::Relaxed) + 1;
        let writes = self.clone();
        tokio::task::spawn_blocking(move || writes.persist(generation, &trust, &root))
    }
    fn persist(&self, generation: u64, trust: &Trust, root: &Path) -> Result<(), &'static str> {
        let mut saved = self.saved.lock().map_err(|_| "Trust writer failed")?;
        // A delayed snapshot must never restore a device removed by a newer Revoke or Reset.
        if generation > *saved {
            trust.save(root)?;
            *saved = generation;
        }
        Ok(())
    }
    pub async fn save(
        self: &Arc<Self>,
        trust: Trust,
        root: std::path::PathBuf,
    ) -> Result<(), &'static str> {
        self.job(trust, root)
            .await
            .map_err(|_| "Trust writer failed")?
    }
    pub async fn invalidate_pending(
        self: &Arc<Self>,
        mut trust: Trust,
        root: std::path::PathBuf,
        scope: PendingScope,
    ) -> Result<Vec<String>, &'static str> {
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
            .map(|(fingerprint, _)| fingerprint.clone())
            .collect();
        trust
            .devices
            .retain(|device| !removed.contains(&device.fingerprint));
        // Also order any older rollback snapshots before the invalidating command can succeed.
        self.save(trust, root).await?;
        self.unconfirmed
            .lock()
            .unwrap()
            .retain(|fingerprint, _| !removed.contains(fingerprint));
        Ok(removed)
    }
    pub async fn next(&self) -> Completion {
        self.rx
            .lock()
            .await
            .recv()
            .await
            .expect("trust writer owns sender")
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
    ) {
        let Completion {
            channel, instance, ..
        } = completion;
        let present = match &completion.result {
            Ok((Some(_), _, fingerprint)) => machine
                .trust
                .devices
                .iter()
                .any(|d| d.fingerprint == *fingerprint),
            _ => true,
        };
        let mut current = completion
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
                .get_mut(&device.fingerprint)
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
                unconfirmed.remove(&device.fingerprint);
            }
            if rollback {
                machine
                    .trust
                    .devices
                    .retain(|d| d.fingerprint != device.fingerprint);
                self.job(machine.trust.clone(), root.to_path_buf());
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
            return;
        };
        let linger = routes.linger.clone();
        let decision = match completion.result {
            Ok((Some(transport), response, fingerprint)) => {
                let linger_token = linger.token(&fingerprint);
                Decision::Open {
                    transport: Box::new(transport),
                    reply: response,
                    name: machine
                        .trust
                        .devices
                        .iter()
                        .find(|device| device.fingerprint == fingerprint)
                        .map(|device| device.name.clone())
                        .unwrap_or_default(),
                    fingerprint,
                    linger_token,
                }
            }
            Ok((None, Some(response), _)) => Decision::Reply(response),
            Ok(_) => Decision::Reject(Reject::BadHandshake),
            Err(reason) => {
                log::info!(
                    "remote channel {channel}: handshake rejected ({})",
                    reason.reason()
                );
                Decision::Reject(reason)
            }
        };
        let _ = completion.reply.send(decision);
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
                budget,
                abort: task.abort_handle(),
                pair: None,
                fingerprint: None,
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
                budget,
                abort: task.abort_handle(),
                pair: None,
                fingerprint: None,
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

    pub fn active_route_for(&self, fingerprint: &str) -> Option<RouteKind> {
        self.entries
            .values()
            .find(|entry| entry.ready && entry.fingerprint.as_deref() == Some(fingerprint))
            .map(|entry| entry.route)
    }

    pub fn companion_core(&self) -> Option<Arc<dyn crate::companion::core::Core>> {
        self.companion.get().cloned()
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
                let device = machine
                    .trust
                    .devices
                    .iter_mut()
                    .find(|device| &device.fingerprint == fingerprint)?;
                entry.ready = true;
                device.last_seen_at = clock.now();
                device.kind = kind;
                if let Some(recorder) = &self.route_usage_recorder {
                    (recorder)(route);
                }
                if let Ok(permit) = self.writes.slots.clone().try_acquire_owned() {
                    let job = self.writes.job(machine.trust.clone(), root.to_path_buf());
                    tokio::spawn(async move {
                        let _permit = permit;
                        if !matches!(job.await, Ok(Ok(()))) {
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
                );
                let mut pairing = None;
                if let Ok((Some(_), _, fingerprint)) = &result {
                    entry.fingerprint = Some(fingerprint.clone());
                    if let Some(meta) = paired {
                        let token = if !previous
                            .devices
                            .iter()
                            .any(|d| d.fingerprint == *fingerprint)
                        {
                            unconfirmed.insert(
                                fingerprint.clone(),
                                PendingDevice {
                                    instance,
                                    count: 1,
                                    confirmed: false,
                                    by_pin: meta.by_pin,
                                },
                            );
                            Some(instance)
                        } else {
                            unconfirmed.get_mut(fingerprint).map(|pending| {
                                pending.count += 1;
                                pending.instance
                            })
                        };
                        let device = machine
                            .trust
                            .devices
                            .iter()
                            .find(|d| d.fingerprint == *fingerprint)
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
                    paired: pairing,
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
                        let job = self.writes.job(machine.trust.clone(), root.to_path_buf());
                        let tx = self.writes.tx.clone();
                        tokio::spawn(async move {
                            completion.saved = matches!(job.await, Ok(Ok(())));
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

type Authorized = Result<(Option<Transport>, Option<Vec<u8>>, String), Reject>;
#[allow(clippy::too_many_arguments)]
fn authorize(
    entry: &mut Entry,
    frame: &[u8],
    machine: &mut Machine,
    pairing_window: &PairingWindow,
    clock: &Clock,
    paired: &mut Option<PairedMeta>,
    unconfirmed: &HashMap<String, PendingDevice>,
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
            match pair.finish(frame) {
                Ok((transport, device)) => {
                    machine
                        .trust
                        .record_paired_pin(&device.public_key, device.name, clock.now())
                        .map_err(|_| Reject::BadHandshake)?;
                    *paired = Some(PairedMeta {
                        by_pin: true,
                        window_generation: None,
                    });
                    Ok((
                        Some(transport),
                        None,
                        remote::fingerprint(&device.public_key),
                    ))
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
            match pair.finish(frame) {
                Ok((transport, device)) => {
                    pairing_window.begin_commit(win_gen)?;
                    if machine
                        .trust
                        .record_paired(&device.public_key, device.name, clock.now())
                        .is_err()
                    {
                        pairing_window.abort_commit(win_gen);
                        return Err(Reject::BadHandshake);
                    }
                    *paired = Some(PairedMeta {
                        by_pin: false,
                        window_generation: Some(win_gen),
                    });
                    Ok((
                        Some(transport),
                        None,
                        remote::fingerprint(&device.public_key),
                    ))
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
                Ok((None, Some(reply), String::new()))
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
                Ok((None, Some(reply), String::new()))
            }
            Some(1) => {
                let identity = machine.identity.as_ref().ok_or(Reject::NoPin)?;
                let key = identity.host_key().map_err(|_| Reject::BadHandshake)?;
                let keys = NoiseKeys {
                    private: &key.private,
                    fixed_ephemeral: None,
                };
                let (transport, accept, public) = channel::connect(keys, frame, |key| {
                    machine.trust.devices.iter().any(|d| {
                        d.public_key == remote::encode_key(key)
                            && unconfirmed.get(&d.fingerprint).is_none_or(|p| p.confirmed)
                    })
                })?;
                let fingerprint = remote::fingerprint(&public);
                Ok((Some(transport), Some(accept), fingerprint))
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
            .and_then(|pool| pool.active_route_for(&device.fingerprint))
            .or_else(|| relay.and_then(|pool| pool.active_route_for(&device.fingerprint)));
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
    if let Some(fingerprint) = revoke {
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
        (Some(routes), Some(fingerprint)) => routes.revoke(fingerprint),
        _ => Vec::new(),
    };
    sync_devices(machine, channels.as_ref(), None);
    frames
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
    let Some((transport, name, fingerprint, linger_token)) = transport else {
        return Ok(());
    };
    let mut records = Records::new(transport);
    let mut hello = false;
    let mut adapter = None;
    let mut pending = VecDeque::new();
    let mut queued = 0;
    let mut ending = false;
    let mut closing_closed = false;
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
        let incoming = tokio::select! {
            biased;
            reason = &mut closing_rx, if !ending && !closing_closed => {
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
