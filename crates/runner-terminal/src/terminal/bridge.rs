use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;

use anyhow::{Context as _, Result};
use runner_core::protocol::{ClientEvent, DaemonClient};

use crate::palette;

use super::rpc_pool::BoundedRpcPool;
use super::{palette_to_wire, MirrorGraphicsObserver, TerminalMirror};

const BRIDGE_CONCURRENT_WORKERS: usize = 4;

fn run_bounded_parallel<T: Sync>(items: &[T], work: impl Fn(&T) + Sync) {
    if items.is_empty() {
        return;
    }
    if items.len() == 1 {
        work(&items[0]);
        return;
    }
    let next = AtomicUsize::new(0);
    let worker_count = items.len().min(BRIDGE_CONCURRENT_WORKERS);
    thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                let idx = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(idx) else {
                    break;
                };
                work(item);
            });
        }
    });
}

#[derive(Default)]
pub(super) struct BridgeSessions {
    mirrors: HashMap<String, Arc<TerminalMirror>>,
    pub(super) epochs: HashMap<String, u64>,
    pub(super) attaching: HashMap<String, Arc<InFlightAttach>>,
    pub(super) conn_generation: u64,
}

#[derive(Clone)]
enum AttachOutcome {
    Ready(Arc<TerminalMirror>),
    Stale,
    Err(String),
}

pub(super) struct InFlightAttach {
    metadata_changed: AtomicBool,
    epoch: u64,
    conn_gen: u64,
    done: Mutex<Option<AttachOutcome>>,
    ready: Condvar,
}

struct AttachGuard<'a> {
    bridge: &'a TerminalBridge,
    session_id: &'a str,
    entry: Arc<InFlightAttach>,
    completed: bool,
}

impl<'a> AttachGuard<'a> {
    fn finish(mut self, outcome: AttachOutcome) {
        self.completed = true;
        self.bridge
            .finish_in_flight_attach(self.session_id, &self.entry, outcome);
    }
}

impl Drop for AttachGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.bridge.finish_in_flight_attach(
                self.session_id,
                &self.entry,
                AttachOutcome::Err(format!("attach aborted for {}", self.session_id)),
            );
        }
    }
}

#[derive(Default)]
pub(super) struct BridgePalette {
    palette: Option<palette::TerminalPalette>,
    pub(super) version: u64,
}

#[derive(Default)]
struct BridgeGraphicsObserver {
    observer: Option<Arc<dyn MirrorGraphicsObserver>>,
    version: u64,
}

#[derive(Default)]
struct BridgeWorkerState {
    closed: bool,
    #[cfg(any(test, feature = "test-support"))]
    busy: bool,
    latest_palette_version: u64,
    pending_palette: Option<palette::TerminalPalette>,
    pending_reconnect: Option<u64>,
}

pub struct TerminalBridge {
    client: DaemonClient,
    pub(super) sessions: Mutex<BridgeSessions>,
    pub(super) palette: Mutex<BridgePalette>,
    graphics_observer: Mutex<BridgeGraphicsObserver>,
    waker: Arc<dyn Fn(&str) + Send + Sync>,
    reconnect_generation: AtomicU64,
    rpc_pool: Arc<BoundedRpcPool>,
    drop_pool: Arc<BoundedRpcPool>,
    worker: Arc<(Mutex<BridgeWorkerState>, Condvar)>,
    own: Weak<Self>,
    #[cfg(any(test, feature = "test-support"))]
    sync_palette: AtomicBool,
}

impl Drop for TerminalBridge {
    fn drop(&mut self) {
        let mut state = self.worker.0.lock().unwrap();
        state.closed = true;
        self.worker.1.notify_all();
    }
}

impl TerminalBridge {
    pub fn new(client: DaemonClient, waker: Arc<dyn Fn() + Send + Sync>) -> Result<Arc<Self>> {
        Self::with_session_waker(client, Arc::new(move |_| waker()))
    }

    pub fn with_session_waker(
        client: DaemonClient,
        waker: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Arc<Self>> {
        let worker = Arc::new((Mutex::new(BridgeWorkerState::default()), Condvar::new()));
        let bridge = Arc::new_cyclic(|own| Self {
            client,
            sessions: Mutex::default(),
            palette: Mutex::default(),
            graphics_observer: Mutex::default(),
            waker,
            reconnect_generation: AtomicU64::new(0),
            rpc_pool: BoundedRpcPool::new("terminal-bridge-rpc", BRIDGE_CONCURRENT_WORKERS),
            drop_pool: BoundedRpcPool::new("terminal-bridge-drop", 2),
            worker: Arc::clone(&worker),
            own: own.clone(),
            #[cfg(any(test, feature = "test-support"))]
            sync_palette: AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&bridge);
        thread::Builder::new()
            .name("terminal-bridge-worker".into())
            .spawn(move || loop {
                let (palette_job, reconnect_job) = {
                    let mut state = worker.0.lock().unwrap();
                    loop {
                        if state.closed {
                            #[cfg(any(test, feature = "test-support"))]
                            {
                                state.busy = false;
                                worker.1.notify_all();
                            }
                            return;
                        }
                        if state.pending_palette.is_some() || state.pending_reconnect.is_some() {
                            #[cfg(any(test, feature = "test-support"))]
                            {
                                state.busy = true;
                            }
                            break (state.pending_palette.take(), state.pending_reconnect.take());
                        }
                        #[cfg(any(test, feature = "test-support"))]
                        if state.busy {
                            state.busy = false;
                            worker.1.notify_all();
                        }
                        state = worker.1.wait(state).unwrap();
                    }
                };
                let Some(bridge) = weak.upgrade() else {
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        let mut state = worker.0.lock().unwrap();
                        state.busy = false;
                        worker.1.notify_all();
                    }
                    return;
                };
                if let Some(palette) = palette_job {
                    bridge.send_palette(palette);
                }
                if let Some(generation) = reconnect_job {
                    bridge.run_reconnect_wave(generation);
                }
            })
            .context("spawn terminal bridge worker")?;
        let observer: Arc<dyn runner_core::protocol::terminal::TerminalLifecycle> = bridge.clone();
        bridge.client.observe_terminals(Arc::downgrade(&observer));
        Ok(bridge)
    }

    fn retire_mirror(&self, mirror: Arc<TerminalMirror>) {
        // Drop removed mirrors off the `sessions` lock and off the event thread because
        // `TerminalMirror::drop` joins actor/frame threads and notifies the graphics observer.
        self.drop_pool.spawn(move || drop(mirror));
    }

    fn apply_current_observer_to(&self, mirror: &TerminalMirror) -> u64 {
        let (observer, version) = {
            let slot = self.graphics_observer.lock().unwrap();
            (slot.observer.clone(), slot.version)
        };
        if let Some(observer) = observer {
            mirror.set_bridge_graphics_observer(Some(observer), version);
        }
        version
    }

    fn reconcile_observer_if_newer(&self, mirror: &TerminalMirror, prev_version: u64) {
        let (observer, version) = {
            let slot = self.graphics_observer.lock().unwrap();
            (slot.observer.clone(), slot.version)
        };
        if version > prev_version {
            mirror.set_bridge_graphics_observer(observer, version);
        }
    }

    fn apply_current_palette_to(&self, mirror: &TerminalMirror) -> u64 {
        let (palette, version) = {
            let slot = self.palette.lock().unwrap();
            (slot.palette, slot.version)
        };
        mirror.set_bridge_palette(palette.unwrap_or(palette::RUNNER), version);
        version
    }

    fn reconcile_palette_if_newer(&self, mirror: &TerminalMirror, prev_version: u64) {
        let (palette, version) = {
            let slot = self.palette.lock().unwrap();
            (slot.palette, slot.version)
        };
        if version > prev_version {
            mirror.set_bridge_palette(palette.unwrap_or(palette::RUNNER), version);
        }
    }

    pub fn set_graphics_observer(&self, observer: Arc<dyn MirrorGraphicsObserver>) {
        let version = {
            let mut slot = self.graphics_observer.lock().unwrap();
            slot.version = slot.version.wrapping_add(1);
            slot.observer = Some(Arc::clone(&observer));
            slot.version
        };
        let mirrors: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .mirrors
            .values()
            .cloned()
            .collect();
        for mirror in mirrors {
            mirror.set_bridge_graphics_observer(Some(Arc::clone(&observer)), version);
        }
    }

    fn finish_in_flight_attach(
        &self,
        session_id: &str,
        entry: &Arc<InFlightAttach>,
        outcome: AttachOutcome,
    ) {
        {
            let mut sessions = self.sessions.lock().unwrap();
            if sessions
                .attaching
                .get(session_id)
                .is_some_and(|current| Arc::ptr_eq(current, entry))
            {
                sessions.attaching.remove(session_id);
            }
        }
        {
            let mut done = entry.done.lock().unwrap();
            if done.is_none() {
                *done = Some(outcome);
            }
        }
        entry.ready.notify_all();
    }

    pub fn attach(&self, session_id: &str) -> Result<Arc<TerminalMirror>> {
        self.attach_inner(session_id, None, None)
    }

    pub(super) fn attach_inner(
        &self,
        session_id: &str,
        expected_epoch: Option<u64>,
        expected_conn_gen: Option<u64>,
    ) -> Result<Arc<TerminalMirror>> {
        enum Claim {
            Ready(Arc<TerminalMirror>),
            Leader {
                entry: Arc<InFlightAttach>,
                epoch: u64,
                conn_gen: u64,
            },
            Waiter(Arc<InFlightAttach>),
        }

        loop {
            let claim = {
                let mut sessions = self.sessions.lock().unwrap();
                let current_epoch = sessions.epochs.get(session_id).copied().unwrap_or(0);
                let current_conn_gen = sessions.conn_generation;
                if expected_epoch.is_some_and(|exp| current_epoch != exp)
                    || expected_conn_gen.is_some_and(|exp| current_conn_gen != exp)
                {
                    anyhow::bail!("terminal {session_id} changed during attach");
                }
                if let Some(mirror) = sessions.mirrors.get(session_id) {
                    Claim::Ready(Arc::clone(mirror))
                } else if let Some(existing) = sessions.attaching.get(session_id) {
                    if existing.epoch == current_epoch && existing.conn_gen == current_conn_gen {
                        Claim::Waiter(Arc::clone(existing))
                    } else {
                        let entry = Arc::new(InFlightAttach {
                            metadata_changed: AtomicBool::new(false),
                            epoch: current_epoch,
                            conn_gen: current_conn_gen,
                            done: Mutex::new(None),
                            ready: Condvar::new(),
                        });
                        sessions
                            .attaching
                            .insert(session_id.to_owned(), Arc::clone(&entry));
                        Claim::Leader {
                            entry,
                            epoch: current_epoch,
                            conn_gen: current_conn_gen,
                        }
                    }
                } else {
                    let entry = Arc::new(InFlightAttach {
                        metadata_changed: AtomicBool::new(false),
                        epoch: current_epoch,
                        conn_gen: current_conn_gen,
                        done: Mutex::new(None),
                        ready: Condvar::new(),
                    });
                    sessions
                        .attaching
                        .insert(session_id.to_owned(), Arc::clone(&entry));
                    Claim::Leader {
                        entry,
                        epoch: current_epoch,
                        conn_gen: current_conn_gen,
                    }
                }
            };

            match claim {
                Claim::Ready(mirror) => return Ok(mirror),
                Claim::Waiter(entry) => {
                    let outcome = {
                        let mut done = entry.done.lock().unwrap();
                        while done.is_none() {
                            done = entry.ready.wait(done).unwrap();
                        }
                        done.as_ref().unwrap().clone()
                    };
                    let (current_epoch, current_conn_gen) = {
                        let sessions = self.sessions.lock().unwrap();
                        (
                            sessions.epochs.get(session_id).copied().unwrap_or(0),
                            sessions.conn_generation,
                        )
                    };
                    let retry_after_reconnect = expected_epoch.is_none()
                        && expected_conn_gen.is_none()
                        && current_epoch == entry.epoch
                        && current_conn_gen != entry.conn_gen;
                    match outcome {
                        AttachOutcome::Ready(mirror) => {
                            if current_epoch == entry.epoch && current_conn_gen == entry.conn_gen {
                                return Ok(mirror);
                            }
                            if retry_after_reconnect {
                                continue;
                            }
                            anyhow::bail!("terminal {session_id} changed during attach");
                        }
                        AttachOutcome::Stale => {
                            if retry_after_reconnect {
                                continue;
                            }
                            anyhow::bail!("terminal {session_id} changed during attach");
                        }
                        AttachOutcome::Err(message) => {
                            if retry_after_reconnect {
                                continue;
                            }
                            anyhow::bail!("{message}");
                        }
                    }
                }
                Claim::Leader {
                    entry,
                    epoch: start_epoch,
                    conn_gen: start_conn_gen,
                } => {
                    let guard = AttachGuard {
                        bridge: self,
                        session_id,
                        entry: Arc::clone(&entry),
                        completed: false,
                    };
                    let wake = Arc::clone(&self.waker);
                    let id = session_id.to_owned();
                    let mirror = match TerminalMirror::attach_with_pool(
                        self.client.clone(),
                        session_id.to_owned(),
                        Arc::new(move || wake(&id)),
                        Arc::clone(&self.rpc_pool),
                    ) {
                        Ok(mirror) => mirror,
                        Err(error) => {
                            let message = error.to_string();
                            guard.finish(AttachOutcome::Err(message));
                            let (current_epoch, current_conn_gen) = {
                                let sessions = self.sessions.lock().unwrap();
                                (
                                    sessions.epochs.get(session_id).copied().unwrap_or(0),
                                    sessions.conn_generation,
                                )
                            };
                            if expected_epoch.is_none()
                                && expected_conn_gen.is_none()
                                && current_epoch == start_epoch
                                && current_conn_gen != start_conn_gen
                            {
                                continue;
                            }
                            return Err(error);
                        }
                    };

                    // Pre-apply current observer and palette using disjoint leaf locks so
                    // `mirror` already carries the latest settings when published.
                    let pre_obs_version = self.apply_current_observer_to(&mirror);
                    let pre_pal_version = self.apply_current_palette_to(&mirror);

                    let inserted = {
                        let mut sessions = self.sessions.lock().unwrap();
                        let current_epoch = sessions.epochs.get(session_id).copied().unwrap_or(0);
                        if current_epoch == start_epoch
                            && sessions.conn_generation == start_conn_gen
                            && !sessions.mirrors.contains_key(session_id)
                        {
                            sessions
                                .mirrors
                                .insert(session_id.to_owned(), Arc::clone(&mirror));
                            true
                        } else {
                            false
                        }
                    };
                    if !inserted {
                        guard.finish(AttachOutcome::Stale);
                        drop(mirror);
                        let (current_epoch, current_conn_gen) = {
                            let sessions = self.sessions.lock().unwrap();
                            (
                                sessions.epochs.get(session_id).copied().unwrap_or(0),
                                sessions.conn_generation,
                            )
                        };
                        if expected_epoch.is_none()
                            && expected_conn_gen.is_none()
                            && current_epoch == start_epoch
                            && current_conn_gen != start_conn_gen
                        {
                            continue;
                        }
                        anyhow::bail!("terminal {session_id} changed during attach");
                    }

                    // Reconcile any observer or palette update that raced with `sessions`
                    // insertion (still using strictly disjoint leaf locks).
                    self.reconcile_observer_if_newer(&mirror, pre_obs_version);
                    self.reconcile_palette_if_newer(&mirror, pre_pal_version);

                    if entry.metadata_changed.load(Ordering::Acquire) {
                        mirror.shared.request_metadata_refresh(true);
                    }
                    guard.finish(AttachOutcome::Ready(Arc::clone(&mirror)));
                    return Ok(mirror);
                }
            }
        }
    }

    pub fn attach_live_sessions(&self) -> Result<()> {
        for id in self.client.session_live_ids()? {
            self.attach(&id)?;
        }
        Ok(())
    }

    fn run_reconnect_wave(&self, generation: u64) {
        if self.reconnect_generation.load(Ordering::Acquire) != generation {
            return;
        }
        let palette = self.palette.lock().unwrap().palette;
        if let Some(palette) = palette {
            self.send_palette(palette);
        }
        if self.reconnect_generation.load(Ordering::Acquire) != generation {
            return;
        }
        let mirrors: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .mirrors
            .values()
            .cloned()
            .collect();
        run_bounded_parallel(&mirrors, |mirror| {
            if self.reconnect_generation.load(Ordering::Acquire) != generation {
                return;
            }
            match mirror.reattach() {
                Ok(()) => (self.waker)(mirror.session_id()),
                Err(error) => log::debug!("reattach {}: {error}", mirror.session_id()),
            }
        });
        if self.reconnect_generation.load(Ordering::Acquire) != generation {
            return;
        }
        let live_ids = match self.client.session_live_ids() {
            Ok(ids) => ids,
            Err(error) => {
                log::error!("reattach live terminals: {error}");
                return;
            }
        };
        let missing: Vec<(String, u64)> = {
            let sessions = self.sessions.lock().unwrap();
            if sessions.conn_generation != generation {
                return;
            }
            live_ids
                .into_iter()
                .filter(|id| !sessions.mirrors.contains_key(id))
                .map(|id| {
                    let epoch = sessions.epochs.get(&id).copied().unwrap_or(0);
                    (id, epoch)
                })
                .collect()
        };
        run_bounded_parallel(&missing, |(id, epoch)| {
            if self.reconnect_generation.load(Ordering::Acquire) != generation {
                return;
            }
            match self.attach_inner(id, Some(*epoch), Some(generation)) {
                Ok(_) => (self.waker)(id),
                Err(error) => log::debug!("reattach live terminal {id}: {error}"),
            }
        });
    }

    pub fn handle_event(&self, event: &ClientEvent) {
        if event.name == "daemon/lagged" {
            let mirrors = {
                let sessions = self.sessions.lock().unwrap();
                for entry in sessions.attaching.values() {
                    entry.metadata_changed.store(true, Ordering::Release);
                }
                sessions.mirrors.values().cloned().collect::<Vec<_>>()
            };
            for mirror in mirrors {
                mirror.shared.request_metadata_refresh(true);
            }
            return;
        }

        if event.name == "daemon/reconnected" {
            let generation = {
                let mut sessions = self.sessions.lock().unwrap();
                sessions.conn_generation = sessions.conn_generation.wrapping_add(1);
                let generation = sessions.conn_generation;
                self.reconnect_generation
                    .store(generation, Ordering::Release);
                generation
            };
            let mut state = self.worker.0.lock().unwrap();
            state.pending_reconnect = Some(generation);
            self.worker.1.notify_one();
            return;
        }

        let Some(id) = event.payload.get("session_id").and_then(|id| id.as_str()) else {
            return;
        };
        match event.name.as_str() {
            "session/spawned" => {
                let (removed, epoch, conn_gen) = {
                    let mut sessions = self.sessions.lock().unwrap();
                    let removed = sessions.mirrors.remove(id);
                    let epoch = sessions.epochs.entry(id.to_owned()).or_insert(0);
                    *epoch = epoch.wrapping_add(1);
                    (removed, *epoch, sessions.conn_generation)
                };
                let had_prior = removed.is_some();
                if let Some(mirror) = removed {
                    self.retire_mirror(mirror);
                }
                if had_prior {
                    (self.waker)(id);
                }
                let weak = self.own.clone();
                let session_id = id.to_owned();
                self.rpc_pool.spawn(move || {
                    let Some(bridge) = weak.upgrade() else {
                        return;
                    };
                    match bridge.attach_inner(&session_id, Some(epoch), Some(conn_gen)) {
                        Ok(_) => {
                            let still_current = {
                                let sessions = bridge.sessions.lock().unwrap();
                                sessions.epochs.get(&session_id).copied().unwrap_or(0) == epoch
                                    && sessions.conn_generation == conn_gen
                            };
                            if still_current {
                                (bridge.waker)(&session_id);
                            }
                        }
                        Err(error) => {
                            let still_current = {
                                let sessions = bridge.sessions.lock().unwrap();
                                sessions.epochs.get(&session_id).copied().unwrap_or(0) == epoch
                                    && sessions.conn_generation == conn_gen
                            };
                            if still_current {
                                log::error!("attach terminal {session_id}: {error}");
                            }
                        }
                    }
                });
            }
            "session/exit" | "session/archived" => {
                let removed = {
                    let mut sessions = self.sessions.lock().unwrap();
                    let removed = sessions.mirrors.remove(id);
                    let epoch = sessions.epochs.entry(id.to_owned()).or_insert(0);
                    *epoch = epoch.wrapping_add(1);
                    removed
                };
                if let Some(mirror) = removed {
                    self.retire_mirror(mirror);
                }
                (self.waker)(id);
            }
            "session/updated" | "terminal/metadata-changed" | "router/delivery-blocked" => {
                let mirror = {
                    let sessions = self.sessions.lock().unwrap();
                    if let Some(entry) = sessions.attaching.get(id) {
                        entry.metadata_changed.store(true, Ordering::Release);
                    }
                    sessions.mirrors.get(id).cloned()
                };
                if let Some(mirror) = mirror {
                    mirror.shared.request_metadata_refresh(true);
                }
            }
            _ => {}
        }
    }

    pub fn session(&self, session_id: &str) -> Option<Arc<TerminalMirror>> {
        self.sessions
            .lock()
            .unwrap()
            .mirrors
            .get(session_id)
            .cloned()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_insert_session(&self, session_id: String, mirror: Arc<TerminalMirror>) {
        self.sessions
            .lock()
            .unwrap()
            .mirrors
            .insert(session_id, mirror);
    }

    pub fn titles(&self) -> HashMap<String, String> {
        let mirrors: Vec<(String, Arc<TerminalMirror>)> = self
            .sessions
            .lock()
            .unwrap()
            .mirrors
            .iter()
            .map(|(id, terminal)| (id.clone(), Arc::clone(terminal)))
            .collect();
        mirrors
            .into_iter()
            .map(|(id, terminal)| (id, terminal.title()))
            .collect()
    }

    pub fn set_palette(&self, palette: palette::TerminalPalette) {
        // Strictly disjoint leaf locks: check `palette` alone first, then fan out to
        // mirrors and publish to the daemon ordered by monotonic `version`.
        let version = {
            let mut current = self.palette.lock().unwrap();
            if current.palette == Some(palette) {
                return;
            }
            current.version = current.version.wrapping_add(1);
            current.palette = Some(palette);
            current.version
        };
        let mirrors: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .mirrors
            .values()
            .cloned()
            .collect();
        for session in mirrors {
            session.set_bridge_palette(palette, version);
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.sync_palette.load(Ordering::Acquire) {
            self.send_palette(palette);
            return;
        }
        let mut state = self.worker.0.lock().unwrap();
        if version > state.latest_palette_version {
            state.latest_palette_version = version;
            state.pending_palette = Some(palette);
            self.worker.1.notify_one();
        }
    }

    fn send_palette(&self, palette: palette::TerminalPalette) {
        let _ = self.client.terminal_palette(palette_to_wire(palette));
    }

    pub fn live_session_count(&self) -> usize {
        self.sessions.lock().unwrap().mirrors.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_sync_palette(&self, sync: bool) {
        self.sync_palette.store(sync, Ordering::Release);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn flush_worker(&self) {
        let mut state = self.worker.0.lock().unwrap();
        while !state.closed
            && (state.busy || state.pending_palette.is_some() || state.pending_reconnect.is_some())
        {
            state = self.worker.1.wait(state).unwrap();
        }
    }
}

impl runner_core::protocol::terminal::TerminalLifecycle for TerminalBridge {
    fn event(&self, event: ClientEvent) {
        self.handle_event(&event);
    }
}
