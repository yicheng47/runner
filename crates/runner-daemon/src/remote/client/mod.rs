mod directory;
mod route;
mod terminal;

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
    remote::{self, Computer, RemoteState, RemoteStatus, RemoteTerminal, Secret},
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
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
struct Context {
    origin: String,
    host_id: String,
    name: String,
    credential: Secret,
}
trait Service: Send + Sync {
    fn list<'a>(&'a self, context: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>>;
    fn open<'a>(
        &'a self,
        context: &'a Context,
        host_id: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>;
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
        *self = Self {
            identity,
            ..Default::default()
        };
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

struct Inner {
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    writes: Arc<std::sync::Mutex<()>>,
    status: watch::Receiver<RemoteStatus>,
    http: transport::HttpClient,
    power_rx: watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: watch::Receiver<u64>,
    clock: Clock,
    service: tokio::sync::OnceCell<Arc<dyn Service>>,
    directory: Mutex<Option<Directory>>,
    cached: Mutex<Cached>,
    routes: StdMutex<HashMap<String, route::Handle>>,
    active_pairs: StdMutex<ActivePairs>,
    next_pair_id: AtomicU64,
    pairing: Mutex<()>,
    events: crate::events::EventChannel,
    cancel: CancellationToken,
    #[cfg(test)]
    hooks: ClientTestHooks,
}
#[derive(Clone)]
pub(super) struct Client(Arc<Inner>);
impl Client {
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
        let client = Self(Arc::new(Inner {
            root,
            store,
            status,
            http,
            power_rx,
            wake_released_rx,
            clock,
            events,
            cancel,
            writes: Default::default(),
            service: Default::default(),
            directory: Mutex::new(None),
            cached: Default::default(),
            routes: StdMutex::new(HashMap::new()),
            active_pairs: StdMutex::new(ActivePairs::default()),
            next_pair_id: AtomicU64::new(0),
            pairing: Mutex::new(()),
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
                let changed = inner.cached.lock().await.synchronize(&current);
                if changed {
                    let drained: Vec<_> = inner
                        .routes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .drain()
                        .collect();
                    for (_, route) in drained {
                        route.cancel.cancel();
                    }
                    *inner.directory.lock().await = None;
                }
            }
        });
        client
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

    pub(super) fn begin_sleep(
        &self,
        generation: u64,
        deadline: tokio::time::Instant,
    ) -> ClientSleepSnapshot {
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
        cached.keys = Some(keys.clone());
        Ok(keys)
    }
    async fn sync_directory(&self, cached: &mut Cached, hosts: &[Computer]) {
        if let Some(keys) = &cached.keys {
            if cached.local.update(&cached.identity.0, hosts, keys) {
                self.save_directory(cached).await;
            }
        }
    }
    async fn save_directory(&self, cached: &mut Cached) {
        let root = self.0.root.clone();
        let writes = self.0.writes.clone();
        let directory = cached.local.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().map_err(|_| "Client keys lock failed")?;
            directory.save(&root)
        })
        .await
        .unwrap_or(Err("Remote directory worker failed"));
        if let Err(error) = result {
            log::warn!("remote: {error}");
            // Reload both on the next list so a failed metadata write can be retried.
            cached.keys = None;
        }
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
            keys.0.insert(fingerprint, key);
            local.update(&origin, std::slice::from_ref(&computer_copy), &keys);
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
                cached.keys = Some(keys);
                cached.local = local;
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
        cached.keys = Some(keys);
        self.sync_directory(&mut cached, hosts).await;
        Ok(())
    }
    #[cfg(test)]
    pub(super) async fn clear_directory(&self) {
        *self.0.directory.lock().await = None;
    }

    pub async fn computers(&self) -> Result<Vec<Computer>> {
        if self.is_sleeping() {
            return Err(SLEEPING_ERROR.into());
        }
        self.wait_for_wake_release().await?;
        let context = self.context().await?;
        let mut cache = self.0.directory.lock().await;
        let generation = self.0.http.generation();
        let cached = cache.as_ref().filter(|entry| {
            entry.origin == context.origin
                && entry.host == context.host_id
                && entry.expires > Instant::now()
                && (entry.computers.is_ok()
                    || is_rate_limited(&entry.computers)
                    || entry.http_generation == generation)
        });
        let mut computers = match cached {
            Some(entry) => entry.computers.clone()?,
            None => {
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
                if let Ok(list) = &computers {
                    let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
                    for computer in list {
                        let Some(route) = routes.get_mut(&computer.id) else {
                            continue;
                        };
                        if route.relay_host_id != computer.relay_host_id {
                            route.cancel.cancel();
                            continue;
                        }
                        route
                            .relay_host_aliases
                            .clone_from(&computer.relay_host_aliases);
                        if !computer.online
                            && !route.cancel.is_cancelled()
                            && !route.ready.load(Ordering::Acquire)
                        {
                            route.mark_offline();
                        }
                    }
                }
                let after_generation = self.0.http.generation();
                let rate_limited = is_rate_limited(&computers);
                let delay = if rate_limited { 60 } else { 5 };
                if computers.is_ok() || rate_limited || after_generation == generation {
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
                computers?
            }
        };
        let mut cached = self.cached().await;
        if cached.identity.0 != context.origin
            || cached.identity.1.as_ref() != Some(&context.host_id)
            || !cached.identity.2
        {
            return Err("The signed-in computer changed; try again.".into());
        }
        let keys = self.load_keys(&mut cached).await?;
        self.sync_directory(&mut cached, &computers).await;
        cached.local.merge(&context.origin, &mut computers, &keys);
        Ok(computers)
    }
    async fn computer(&self, id: &str) -> Result<Computer> {
        let computers = self.computers().await?;
        let cached = self.cached().await;
        computers
            .into_iter()
            .find(|c| {
                matches_computer(c, id)
                    || (c.relay_host_id.is_none() && cached.local.relay_id(&c.id) == Some(id))
            })
            .ok_or_else(|| "No other computer has that id on this account.".into())
    }
    pub async fn forget(&self, id: String) -> Result<()> {
        let _pairing = self.0.pairing.lock().await;
        drop(self.cached().await);
        let fingerprint = if let Some(route) = self.active_route(&id) {
            route.fingerprint
        } else {
            self.wait_for_wake_release().await?;
            let context = self.context().await?;
            if remote::valid_fingerprint(&id) && self.keys().await?.0.contains_key(&id) {
                id
            } else {
                let computer = self.computer(&id).await?;
                let cached = self.cached().await;
                // Pair again names the replacement identity, while the saved key belongs to its predecessor.
                match (&computer.relay_host_id, computer.paired) {
                    (Some(host_id), false) => cached
                        .local
                        .fingerprint_for_relay(&context.origin, host_id)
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
        self.update_key(fingerprint, None, &[]).await
    }
    pub async fn reset(&self) -> Result<()> {
        let _pairing = self.0.pairing.lock().await;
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
        cached.keys = Some(ClientKeys::default());
        cached.local = directory::LocalDirectory::default();
        self.save_directory(&mut cached).await;
        Ok(())
    }
    pub async fn pair_link(&self, raw_link: Secret) -> Result<Computer> {
        let link = remote::PairingLink::parse(&raw_link.0).map_err(|error| error.to_string())?;
        if self.is_fenced() {
            return Err(SLEEPING_ERROR.into());
        }
        let Some(host_id) = link.relay_host_id.as_deref() else {
            return Err(
                "This pairing link has no Runner relay route. Direct local-network pairing isn't supported yet."
                    .into(),
            );
        };
        let context = self.context().await?;
        if link.origin != context.origin {
            return Err(format!(
                "This pairing link belongs to a different remote service ({}).",
                link.origin
            ));
        }
        {
            let status = self.0.status.borrow();
            if status.fingerprint.as_deref() == Some(link.fingerprint.as_str())
                || status.host_id.as_deref() == Some(host_id)
            {
                return Err("You can't pair a computer with itself.".into());
            }
        }
        let _pairing = self.0.pairing.lock().await;
        if self.keys().await?.0.contains_key(&link.fingerprint) {
            return Err("This computer is already paired; Forget it before pairing again.".into());
        }
        if let Some(route) = self
            .0
            .routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&link.fingerprint)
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
        let entry = Arc::new(PairEntry {
            state: StdMutex::new(PairState {
                close_handle: None,
                transport_closed: false,
                sleep_requested: None,
                close_outcome: None,
                snapshotted_gen: None,
            }),
            parked_tx: Arc::new(parked_tx),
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
        let pre_http_gen = self.0.http.generation();
        enum OpenOutcome {
            Opened(Box<(transport::Socket, Option<u64>)>),
            Power(liveness::PowerSnapshot),
            Failed(String),
        }
        let open_res = {
            let open_fut = service.open(&context, host_id);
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
                self.0.http.invalidate_generation(pre_http_gen);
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
            OpenOutcome::Failed(message) => return Err(message),
        };

        enum PairStep {
            Paired(
                Box<(
                    runner_core::companion::channel::Records,
                    Vec<u8>,
                    c::Welcome,
                )>,
            ),
            Power(liveness::PowerSnapshot),
            Failed(route::RouteError),
        }
        let label = pairing_label(&context.name);
        let pair_res = {
            let pair_fut = route::pair(
                &mut socket,
                &key,
                &link.secret,
                Some(link.fingerprint.as_str()),
                label,
            );
            tokio::pin!(pair_fut);
            loop {
                let snap = *power_rx.borrow_and_update();
                if snap.sleeping || snap.last_sleep_gen > pair_start_sleep_gen {
                    break PairStep::Power(snap);
                }
                tokio::select! {
                    biased;
                    _ = wait_for_power_change(&mut power_rx) => {}
                    res = &mut pair_fut => break match res {
                        Ok(paired) => PairStep::Paired(Box::new(paired)),
                        Err(err) => PairStep::Failed(err),
                    },
                }
            }
        };
        let (records, public, welcome) = match pair_res {
            PairStep::Paired(paired) => *paired,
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
                let display_name = link
                    .name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or(&link.fingerprint);
                let message = match error.message.as_str() {
                    "Remote channel: noPin." | "Remote channel: pinLocked." => {
                        format!("Pairing isn't open on {display_name}. Choose Pair a device there.")
                    }
                    "Remote channel: wrongPin." => {
                        "This pairing link has expired or was replaced.".into()
                    }
                    _ => error.message,
                };
                return Err(message);
            }
        };
        if remote::fingerprint(&public) != link.fingerprint {
            return Err("The computer's identity does not match the pairing link.".into());
        }

        let paired_at = self.0.clock.now();
        let name = if !welcome.name.trim().is_empty() {
            welcome.name.clone()
        } else if let Some(link_name) = link.name.as_ref().filter(|n| !n.trim().is_empty()) {
            link_name.clone()
        } else {
            link.fingerprint.clone()
        };
        let paired_at_rfc3339 = paired_at.to_rfc3339();
        let computer = Computer {
            id: link.fingerprint.clone(),
            relay_host_id: Some(host_id.to_owned()),
            relay_host_aliases: Vec::new(),
            name: name.clone(),
            info: remote::HostInfo {
                hostname: name.clone(),
                platform: welcome.platform.clone(),
                arch: String::new(),
                os_version: String::new(),
                runner_version: welcome.runner_version.clone(),
            },
            fingerprint: link.fingerprint.clone(),
            online: true,
            connected_at: Some(paired_at_rfc3339.clone()),
            last_seen_at: Some(paired_at_rfc3339),
            is_self: false,
            paired: true,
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

        self.save_paired(
            &computer,
            &context.origin,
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
                let handle = route::spawn(
                    self.clone(),
                    computer.clone(),
                    context,
                    Some(route::InitialRoute {
                        writer,
                        incoming,
                        records,
                        welcome,
                        http_generation,
                        admitted_sleep_gen: pair_start_sleep_gen,
                    }),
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
            routes
                .values()
                .find(|r| {
                    !r.cancel.is_cancelled()
                        && (r.relay_host_id.as_deref() == Some(id)
                            || r.relay_host_aliases.iter().any(|alias| alias == id))
                })
                .cloned()
        } else {
            routes.get(id).filter(|r| !r.cancel.is_cancelled()).cloned()
        }
    }
    async fn route(&self, id: &str) -> Result<route::Handle> {
        drop(self.cached().await);
        if signed_in(&self.0.status.borrow()) {
            if let Some(route) = self.active_route(id) {
                return Ok(route);
            }
        }
        if self.is_sleeping() {
            return Err(SLEEPING_ERROR.into());
        }
        let computer = self.computer(id).await?;
        let context = self.context().await?;
        let route = {
            let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(route) = routes
                .get(&computer.fingerprint)
                .filter(|r| !r.cancel.is_cancelled() && r.relay_host_id == computer.relay_host_id)
            {
                return Ok(route.clone());
            }
            if let Some(old) = routes.remove(&computer.fingerprint) {
                old.cancel.cancel();
            }
            if !computer.paired {
                return Err("Pair with this computer first.".into());
            }
            if computer.relay_host_id.is_none() {
                return Err("This computer is offline.".into());
            }
            if self.is_fenced() {
                return Err(SLEEPING_ERROR.into());
            }
            let route = route::spawn(self.clone(), computer, context, None, None);
            routes.insert(route.fingerprint.clone(), route.clone());
            route
        };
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
            return Err("Use the terminal client path for terminal requests; the channel manages its handshake.".into());
        }
        let route = self.route(&computer).await?;
        let result = route
            .request(move |id| {
                request.set_id(id);
                request
            })
            .await?;
        let features = route.features.lock().unwrap().clone();
        Ok(remote::RemoteResult { result, features })
    }
    pub async fn overview(&self, id: String) -> Result<c::Overview> {
        let route = self.route(&id).await?;
        let value = route
            .request(|id| c::ClientMessage::Overview(c::OverviewRequest { id }))
            .await
            .map_err(|error| error.message)?;
        serde_json::from_value(value).map_err(|_| "Invalid remote overview".into())
    }
    pub async fn follow(&self, id: String, owner: u64, follow: bool) -> Result<()> {
        if !follow {
            let Some(route) = self.active_route(&id) else {
                return Ok(());
            };
            return route.send(route::Command::Follow(owner, false)).await;
        }
        drop(self.cached().await);
        if signed_in(&self.0.status.borrow()) {
            if let Some(route) = self.active_route(&id) {
                return route.send(route::Command::Follow(owner, true)).await;
            }
        }
        if self.is_sleeping() {
            let context = self.context().await?;
            let mut computer = {
                let cache = self.0.directory.lock().await;
                cache
                    .as_ref()
                    .filter(|entry| entry.origin == context.origin && entry.host == context.host_id)
                    .and_then(|entry| entry.computers.as_ref().ok())
                    .and_then(|list| list.iter().find(|c| matches_computer(c, &id)).cloned())
            }
            .ok_or_else(|| SLEEPING_ERROR.to_owned())?;
            let keys = self.keys().await?;
            if !keys.0.contains_key(&computer.fingerprint) {
                return Err("Pair with this computer first.".into());
            }
            computer.paired = true;
            let existing = {
                let mut routes = self.0.routes.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(route) = routes.get(&computer.fingerprint).filter(|r| {
                    !r.cancel.is_cancelled() && r.relay_host_id == computer.relay_host_id
                }) {
                    Some(route.clone())
                } else {
                    if let Some(old) = routes.remove(&computer.fingerprint) {
                        old.cancel.cancel();
                    }
                    let route = route::spawn(self.clone(), computer, context, None, Some(owner));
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
            .map_err(|error| error.message)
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
fn signed_in(status: &RemoteStatus) -> bool {
    matches!(
        status.state,
        RemoteState::Connected { .. }
            | RemoteState::Connecting { .. }
            | RemoteState::Reconnecting { .. }
            | RemoteState::Paused
    )
}

#[cfg(test)]
mod tests;
