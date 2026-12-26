//! Shared file-watch registration helper beside [`super::FilesHub`] (#1851).
//!
//! Keeps desired demand, in-flight acquisition, failed attempts, and confirmed
//! ownership distinct for `ChangesView`, `FilesView`, `UnifiedViewer`,
//! `CheckoutBadgeService`, and `DirtyTracker`.
//!
//! Ownership is acquired only when `files_watch` returns `Ok(())` on a
//! still-current connection generation, and is released at most once on that
//! original pinned connection. Pending completion and cleanup live outside the
//! GPUI view so dropping or releasing a view mid-flight cannot leak or
//! double-decrement another view's watch even when weak GPUI updates can no
//! longer run.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use futures::channel::oneshot;
use gpui::BackgroundExecutor;
use runner_core::protocol::{ClientError, DaemonClient};

use super::identity::{LogicalRootKey, WatchTargetRoot};

#[derive(Clone)]
pub(crate) struct WatchConnection {
    client: DaemonClient,
    pin: Option<Arc<dyn runner_app::bootstrap::ConnectionPin>>,
    fallback_gen: Arc<AtomicU64>,
}

impl WatchConnection {
    pub(crate) fn new(
        client: DaemonClient,
        pin: Option<Arc<dyn runner_app::bootstrap::ConnectionPin>>,
    ) -> Self {
        Self {
            client,
            pin,
            fallback_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        match &self.pin {
            Some(pin) => pin.generation(),
            None => self.fallback_gen.load(Ordering::Acquire),
        }
    }

    fn pinned(&self) -> (u64, DaemonClient) {
        match &self.pin {
            Some(pin) => pin.pinned_connection(),
            None => (
                self.fallback_gen.load(Ordering::Acquire),
                self.client.clone(),
            ),
        }
    }

    fn advance_fallback_on_reconnect(&self) -> u64 {
        match &self.pin {
            Some(pin) => pin.generation(),
            None => self
                .fallback_gen
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1),
        }
    }
}

#[derive(Clone)]
pub(crate) enum WatchOutcome {
    Acquired {
        target_root: WatchTargetRoot,
        client: DaemonClient,
    },
    Failed {
        target_root: WatchTargetRoot,
        error: ClientError,
    },
    Cancelled,
    Superseded,
}

pub(crate) enum WatchSync {
    Idle,
    Confirmed {
        target_root: WatchTargetRoot,
        client: DaemonClient,
    },
    Failed {
        target_root: WatchTargetRoot,
    },
    Pending(oneshot::Receiver<WatchOutcome>),
}

#[derive(Clone)]
struct ConfirmedWatch {
    target_root: WatchTargetRoot,
    conn_gen: u64,
    client: DaemonClient,
}

struct FailedWatch {
    target_root: WatchTargetRoot,
    conn_gen: u64,
}

struct InFlightWatch {
    target_root: WatchTargetRoot,
    conn_gen: u64,
    op_id: u64,
    waiters: Vec<oneshot::Sender<WatchOutcome>>,
}

struct WatchAttempt {
    op_id: u64,
    conn_gen: u64,
    client: DaemonClient,
    target_root: WatchTargetRoot,
}

#[cfg(test)]
type PreWatchGate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

struct SharedRegistration {
    state: Mutex<RegistrationState>,
    unwatch_cv: Condvar,
    connection: WatchConnection,
}

struct RegistrationState {
    desired: Option<WatchTargetRoot>,
    confirmed: Option<ConfirmedWatch>,
    failed: Option<FailedWatch>,
    in_flight: Option<InFlightWatch>,
    pending_unwatches: VecDeque<ConfirmedWatch>,
    running_unwatch: Option<(u64, LogicalRootKey)>,
    unwatch_worker_running: bool,
    released: bool,
    active_watch_workers: usize,
    next_op_id: u64,
    #[cfg(test)]
    pre_watch_gate: Option<PreWatchGate>,
}

impl RegistrationState {
    fn desired_matches_key(&self, key: &LogicalRootKey) -> bool {
        self.desired
            .as_ref()
            .is_some_and(|desired| &desired.key == key)
    }

    fn is_current_op(&self, op_id: u64) -> bool {
        self.in_flight
            .as_ref()
            .is_some_and(|flight| flight.op_id == op_id)
    }

    fn alloc_op_id(&mut self) -> u64 {
        self.next_op_id = self.next_op_id.wrapping_add(1).max(1);
        self.next_op_id
    }

    fn has_pending_unwatch(&self, conn_gen: u64, key: &LogicalRootKey) -> bool {
        self.running_unwatch
            .as_ref()
            .is_some_and(|(running_gen, running_key)| {
                *running_gen == conn_gen && running_key == key
            })
            || self
                .pending_unwatches
                .iter()
                .any(|item| item.conn_gen == conn_gen && &item.target_root.key == key)
    }

    fn is_idle(&self) -> bool {
        self.active_watch_workers == 0
            && !self.unwatch_worker_running
            && self.in_flight.is_none()
            && self.pending_unwatches.is_empty()
            && self.running_unwatch.is_none()
    }

    fn prune_stale_generation(&mut self, current_gen: u64) -> Vec<oneshot::Sender<WatchOutcome>> {
        if self
            .confirmed
            .as_ref()
            .is_some_and(|confirmed| confirmed.conn_gen != current_gen)
        {
            self.confirmed = None;
        }
        if self
            .failed
            .as_ref()
            .is_some_and(|failed| failed.conn_gen != current_gen)
        {
            self.failed = None;
        }
        if self
            .in_flight
            .as_ref()
            .is_some_and(|flight| flight.conn_gen != current_gen)
        {
            return self.in_flight.take().unwrap().waiters;
        }
        Vec::new()
    }

    fn queue_unwatch(&mut self, confirmed: ConfirmedWatch) -> bool {
        self.pending_unwatches.push_back(confirmed);
        if self.unwatch_worker_running {
            false
        } else {
            self.unwatch_worker_running = true;
            true
        }
    }

    /// Advances the unwatch runner atomically under the state mutex: clears
    /// the finished `running_unwatch`, skips superseded entries, and either
    /// claims the next live entry or transitions `unwatch_worker_running` back
    /// to `false` before releasing the lock so concurrent enqueues cannot be lost.
    fn take_next_unwatch(&mut self, current_gen: u64) -> Option<ConfirmedWatch> {
        self.running_unwatch = None;
        while let Some(item) = self.pending_unwatches.pop_front() {
            if current_gen == item.conn_gen {
                self.running_unwatch = Some((item.conn_gen, item.target_root.key.clone()));
                return Some(item);
            }
        }
        self.unwatch_worker_running = false;
        None
    }
}

enum RepinOutcome {
    Repinned(WatchAttempt),
    Superseded(Vec<oneshot::Sender<WatchOutcome>>),
}

fn try_repin_or_supersede(
    guard: &mut RegistrationState,
    connection: &WatchConnection,
    attempt: &WatchAttempt,
) -> RepinOutcome {
    if guard.is_current_op(attempt.op_id)
        && !guard.released
        && guard.desired_matches_key(&attempt.target_root.key)
        && guard.confirmed.is_none()
    {
        let (next_gen, next_client) = connection.pinned();
        if next_gen != attempt.conn_gen {
            let next_op = guard.alloc_op_id();
            if let Some(flight) = guard.in_flight.as_mut() {
                flight.conn_gen = next_gen;
                flight.op_id = next_op;
            }
            return RepinOutcome::Repinned(WatchAttempt {
                op_id: next_op,
                conn_gen: next_gen,
                client: next_client,
                target_root: attempt.target_root.clone(),
            });
        }
    }
    let waiters = if guard.is_current_op(attempt.op_id) {
        guard.in_flight.take().unwrap().waiters
    } else {
        Vec::new()
    };
    RepinOutcome::Superseded(waiters)
}

fn notify_waiters(waiters: Vec<oneshot::Sender<WatchOutcome>>, outcome: WatchOutcome) {
    let mut iter = waiters.into_iter().peekable();
    while let Some(tx) = iter.next() {
        if iter.peek().is_some() {
            let _ = tx.send(outcome.clone());
        } else {
            let _ = tx.send(outcome);
            break;
        }
    }
}

struct WatchWorkerGuard {
    shared: Arc<SharedRegistration>,
}

impl Drop for WatchWorkerGuard {
    fn drop(&mut self) {
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.active_watch_workers = guard.active_watch_workers.saturating_sub(1);
    }
}

struct UnwatchRunnerGuard {
    shared: Arc<SharedRegistration>,
    active: bool,
}

impl Drop for UnwatchRunnerGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.running_unwatch = None;
        guard.unwatch_worker_running = false;
        self.shared.unwatch_cv.notify_all();
    }
}

fn drive_unwatches(shared: Arc<SharedRegistration>) {
    let mut unwind_guard = UnwatchRunnerGuard {
        shared: Arc::clone(&shared),
        active: true,
    };
    loop {
        let next = {
            let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let current_gen = shared.connection.generation();
            let next = guard.take_next_unwatch(current_gen);
            if next.is_none() {
                unwind_guard.active = false;
            }
            shared.unwatch_cv.notify_all();
            next
        };
        let Some(item) = next else {
            return;
        };
        let _ = item.client.files_unwatch(&item.target_root.path);
    }
}

fn wait_pending_unwatches(shared: &SharedRegistration, conn_gen: u64, key: &LogicalRootKey) {
    let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
    while guard.has_pending_unwatch(conn_gen, key) {
        guard = shared
            .unwatch_cv
            .wait(guard)
            .unwrap_or_else(|p| p.into_inner());
    }
}

fn spawn_watch_worker(shared: Arc<SharedRegistration>, attempt: WatchAttempt) {
    let shared_bg = Arc::clone(&shared);
    let fallback_op_id = attempt.op_id;
    let fallback_conn_gen = attempt.conn_gen;
    let fallback_target = attempt.target_root.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("files-watch".into())
        .spawn(move || run_watch_worker(shared_bg, attempt))
    {
        tracing::warn!("failed to spawn files-watch thread: {error}");
        let waiters = {
            let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.active_watch_workers = guard.active_watch_workers.saturating_sub(1);
            let was_current = guard.is_current_op(fallback_op_id);
            let waiters = if was_current {
                guard.in_flight.take().unwrap().waiters
            } else {
                Vec::new()
            };
            if was_current
                && !guard.released
                && guard.desired_matches_key(&fallback_target.key)
                && shared.connection.generation() == fallback_conn_gen
            {
                guard.failed = Some(FailedWatch {
                    target_root: fallback_target.clone(),
                    conn_gen: fallback_conn_gen,
                });
            }
            waiters
        };
        notify_waiters(
            waiters,
            WatchOutcome::Failed {
                target_root: fallback_target,
                error: ClientError::msg(format!("failed to spawn files-watch worker: {error}")),
            },
        );
    }
}

fn run_watch_worker(shared: Arc<SharedRegistration>, mut attempt: WatchAttempt) {
    let _worker = WatchWorkerGuard {
        shared: Arc::clone(&shared),
    };
    loop {
        wait_pending_unwatches(&shared, attempt.conn_gen, &attempt.target_root.key);

        #[cfg(test)]
        let pre_gate = shared.state.lock().unwrap().pre_watch_gate.take();
        #[cfg(test)]
        if let Some((entered, release)) = pre_gate {
            let _ = entered.send(());
            let _ = release.recv();
        }

        // Pre-RPC check: skip stale or already-cancelled watch calls.
        let pre_action = {
            let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let current_gen = shared.connection.generation();
            if guard.released {
                let waiters = if guard.is_current_op(attempt.op_id) {
                    guard.in_flight.take().unwrap().waiters
                } else {
                    Vec::new()
                };
                Err((waiters, WatchOutcome::Cancelled))
            } else if current_gen != attempt.conn_gen {
                match try_repin_or_supersede(&mut guard, &shared.connection, &attempt) {
                    RepinOutcome::Repinned(next) => Ok(Some(next)),
                    RepinOutcome::Superseded(waiters) => Err((waiters, WatchOutcome::Superseded)),
                }
            } else if !guard.is_current_op(attempt.op_id)
                || !guard.desired_matches_key(&attempt.target_root.key)
            {
                let waiters = if guard.is_current_op(attempt.op_id) {
                    guard.in_flight.take().unwrap().waiters
                } else {
                    Vec::new()
                };
                Err((waiters, WatchOutcome::Cancelled))
            } else {
                Ok(None)
            }
        };

        match pre_action {
            Ok(Some(next)) => {
                attempt = next;
                continue;
            }
            Ok(None) => {}
            Err((waiters, outcome)) => {
                notify_waiters(waiters, outcome);
                return;
            }
        }

        let result = attempt.client.files_watch(&attempt.target_root.path);

        enum PostAction {
            Reattempt(WatchAttempt),
            Finish(Vec<oneshot::Sender<WatchOutcome>>, WatchOutcome),
            DrainUnwatch(Vec<oneshot::Sender<WatchOutcome>>, bool),
        }

        let post = {
            let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let current_gen = shared.connection.generation();
            if current_gen != attempt.conn_gen {
                // Original connection was superseded; never adopt or unwatch.
                match try_repin_or_supersede(&mut guard, &shared.connection, &attempt) {
                    RepinOutcome::Repinned(next) => PostAction::Reattempt(next),
                    RepinOutcome::Superseded(waiters) => {
                        PostAction::Finish(waiters, WatchOutcome::Superseded)
                    }
                }
            } else {
                match result {
                    Ok(())
                        if !guard.released
                            && guard.is_current_op(attempt.op_id)
                            && guard.desired_matches_key(&attempt.target_root.key) =>
                    {
                        let flight = guard.in_flight.take().unwrap();
                        debug_assert!(guard.confirmed.is_none());
                        guard.failed = None;
                        guard.confirmed = Some(ConfirmedWatch {
                            target_root: attempt.target_root.clone(),
                            conn_gen: attempt.conn_gen,
                            client: attempt.client.clone(),
                        });
                        PostAction::Finish(
                            flight.waiters,
                            WatchOutcome::Acquired {
                                target_root: attempt.target_root.clone(),
                                client: attempt.client.clone(),
                            },
                        )
                    }
                    Ok(()) => {
                        // Confirmed on the still-current connection, but demand is gone
                        // (hidden, root switched, or view released). Queue cleanup directly
                        // outside the view without relying on GPUI weak updates.
                        let waiters = if guard.is_current_op(attempt.op_id) {
                            guard.in_flight.take().unwrap().waiters
                        } else {
                            Vec::new()
                        };
                        let run_unwatches = guard.queue_unwatch(ConfirmedWatch {
                            target_root: attempt.target_root.clone(),
                            conn_gen: attempt.conn_gen,
                            client: attempt.client.clone(),
                        });
                        PostAction::DrainUnwatch(waiters, run_unwatches)
                    }
                    Err(error) => {
                        // Registration failed: never acquire ownership and never unwatch.
                        let was_current = guard.is_current_op(attempt.op_id);
                        let waiters = if was_current {
                            guard.in_flight.take().unwrap().waiters
                        } else {
                            Vec::new()
                        };
                        if was_current
                            && !guard.released
                            && guard.desired_matches_key(&attempt.target_root.key)
                        {
                            guard.failed = Some(FailedWatch {
                                target_root: attempt.target_root.clone(),
                                conn_gen: attempt.conn_gen,
                            });
                        }
                        PostAction::Finish(
                            waiters,
                            WatchOutcome::Failed {
                                target_root: attempt.target_root.clone(),
                                error,
                            },
                        )
                    }
                }
            }
        };

        match post {
            PostAction::Reattempt(next) => attempt = next,
            PostAction::Finish(waiters, outcome) => {
                notify_waiters(waiters, outcome);
                return;
            }
            PostAction::DrainUnwatch(waiters, run_unwatches) => {
                notify_waiters(waiters, WatchOutcome::Cancelled);
                if run_unwatches {
                    drive_unwatches(Arc::clone(&shared));
                }
                return;
            }
        }
    }
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct WatchObserver {
    shared: Arc<SharedRegistration>,
}

#[cfg(test)]
impl WatchObserver {
    pub(crate) fn is_released(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .released
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_idle()
    }
}

pub(crate) struct WatchRegistration {
    shared: Arc<SharedRegistration>,
    executor: BackgroundExecutor,
}

impl WatchRegistration {
    pub(crate) fn new(connection: WatchConnection, executor: BackgroundExecutor) -> Self {
        Self {
            shared: Arc::new(SharedRegistration {
                state: Mutex::new(RegistrationState {
                    desired: None,
                    confirmed: None,
                    failed: None,
                    in_flight: None,
                    pending_unwatches: VecDeque::new(),
                    running_unwatch: None,
                    unwatch_worker_running: false,
                    released: false,
                    active_watch_workers: 0,
                    next_op_id: 0,
                    #[cfg(test)]
                    pre_watch_gate: None,
                }),
                unwatch_cv: Condvar::new(),
                connection,
            }),
            executor,
        }
    }

    fn start_unwatch_drain(&self) {
        let shared = Arc::clone(&self.shared);
        self.executor
            .spawn(async move {
                drive_unwatches(shared);
            })
            .detach();
    }

    pub(crate) fn desired_root(&self) -> Option<WatchTargetRoot> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .desired
            .clone()
    }

    pub(crate) fn desired_path(&self) -> Option<PathBuf> {
        self.desired_root().map(|target_root| target_root.path)
    }

    pub(crate) fn desired_matches_key(&self, key: Option<&LogicalRootKey>) -> bool {
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        match (guard.desired.as_ref(), key) {
            (Some(desired), Some(wanted)) => &desired.key == wanted,
            (None, None) => true,
            _ => false,
        }
    }

    pub(crate) fn confirmed_root(&self) -> Option<PathBuf> {
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let current_gen = self.shared.connection.generation();
        guard
            .confirmed
            .as_ref()
            .filter(|confirmed| confirmed.conn_gen == current_gen)
            .map(|confirmed| confirmed.target_root.path.clone())
    }

    #[cfg(test)]
    pub(crate) fn confirmed_key(&self) -> Option<LogicalRootKey> {
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let current_gen = self.shared.connection.generation();
        guard
            .confirmed
            .as_ref()
            .filter(|confirmed| confirmed.conn_gen == current_gen)
            .map(|confirmed| confirmed.target_root.key.clone())
    }

    pub(crate) fn is_confirmed(&self) -> bool {
        self.confirmed_root().is_some()
    }

    pub(crate) fn needs_reconcile(&self) -> bool {
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.released {
            return false;
        }
        let current_gen = self.shared.connection.generation();
        if guard
            .confirmed
            .as_ref()
            .is_some_and(|confirmed| confirmed.conn_gen != current_gen)
        {
            return true;
        }
        let Some(desired) = guard.desired.as_ref() else {
            return false;
        };
        let has_current_confirmed = guard.confirmed.as_ref().is_some_and(|confirmed| {
            confirmed.conn_gen == current_gen && confirmed.target_root.key == desired.key
        });
        let has_current_flight = guard.in_flight.as_ref().is_some_and(|flight| {
            flight.conn_gen == current_gen && flight.target_root.key == desired.key
        });
        let has_current_failed = guard.failed.as_ref().is_some_and(|failed| {
            failed.conn_gen == current_gen && failed.target_root.key == desired.key
        });
        !(has_current_confirmed || has_current_flight || has_current_failed)
    }

    /// Clears a prior failed registration latch for an explicit mode transition
    /// (such as `WslStopped -> Root` at the same path) without releasing any
    /// confirmed ownership.
    pub(crate) fn clear_failed(&self) {
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.failed = None;
    }

    pub(crate) fn set_desired(&self, wanted: Option<WatchTargetRoot>) -> WatchSync {
        self.reconcile(Some(wanted), false)
    }

    pub(crate) fn wait_current(&self) -> WatchSync {
        self.reconcile(None, false)
    }

    pub(crate) fn on_reconnect_with_desired(&self, wanted: Option<WatchTargetRoot>) -> WatchSync {
        self.reconcile(Some(wanted), true)
    }

    pub(crate) fn note_reconnect_without_rewatch(&self) {
        let superseded = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let current_gen = self.shared.connection.advance_fallback_on_reconnect();
            guard.prune_stale_generation(current_gen)
        };
        notify_waiters(superseded, WatchOutcome::Superseded);
    }

    fn reconcile(
        &self,
        next_desired: Option<Option<WatchTargetRoot>>,
        reconnect: bool,
    ) -> WatchSync {
        let superseded_waiters;
        let mut cancelled_waiters = Vec::new();
        let mut start_unwatch_worker = false;
        let mut watch_attempt: Option<WatchAttempt> = None;

        let sync = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.released {
                return WatchSync::Idle;
            }
            if reconnect {
                let _ = self.shared.connection.advance_fallback_on_reconnect();
            }
            let (conn_gen, pinned_client) = self.shared.connection.pinned();
            superseded_waiters = guard.prune_stale_generation(conn_gen);

            if let Some(wanted) = next_desired {
                guard.desired = wanted;
            }

            match guard.desired.clone() {
                None => {
                    guard.failed = None;
                    if let Some(flight) = guard.in_flight.as_mut() {
                        cancelled_waiters = std::mem::take(&mut flight.waiters);
                    }
                    if let Some(confirmed) = guard.confirmed.take() {
                        start_unwatch_worker = guard.queue_unwatch(confirmed);
                    }
                    WatchSync::Idle
                }
                Some(target_root) => {
                    if guard
                        .confirmed
                        .as_ref()
                        .is_some_and(|confirmed| confirmed.target_root.key != target_root.key)
                    {
                        let old = guard.confirmed.take().unwrap();
                        start_unwatch_worker = guard.queue_unwatch(old);
                    }
                    if guard
                        .failed
                        .as_ref()
                        .is_some_and(|failed| failed.target_root.key != target_root.key)
                    {
                        guard.failed = None;
                    }
                    if guard
                        .in_flight
                        .as_ref()
                        .is_some_and(|flight| flight.target_root.key != target_root.key)
                    {
                        cancelled_waiters = guard.in_flight.take().unwrap().waiters;
                    }

                    if let Some(confirmed) = guard.confirmed.as_ref() {
                        WatchSync::Confirmed {
                            target_root: confirmed.target_root.clone(),
                            client: confirmed.client.clone(),
                        }
                    } else if let Some(flight) = guard.in_flight.as_mut() {
                        let (tx, rx) = oneshot::channel();
                        flight.waiters.push(tx);
                        WatchSync::Pending(rx)
                    } else if let Some(failed) = guard.failed.as_ref() {
                        WatchSync::Failed {
                            target_root: failed.target_root.clone(),
                        }
                    } else {
                        let op_id = guard.alloc_op_id();
                        let (tx, rx) = oneshot::channel();
                        guard.in_flight = Some(InFlightWatch {
                            target_root: target_root.clone(),
                            conn_gen,
                            op_id,
                            waiters: vec![tx],
                        });
                        guard.active_watch_workers += 1;
                        watch_attempt = Some(WatchAttempt {
                            op_id,
                            conn_gen,
                            client: pinned_client,
                            target_root,
                        });
                        WatchSync::Pending(rx)
                    }
                }
            }
        };

        notify_waiters(superseded_waiters, WatchOutcome::Superseded);
        notify_waiters(cancelled_waiters, WatchOutcome::Cancelled);
        if start_unwatch_worker {
            self.start_unwatch_drain();
        }
        if let Some(attempt) = watch_attempt {
            spawn_watch_worker(Arc::clone(&self.shared), attempt);
        }
        sync
    }

    pub(crate) fn release(&self) {
        let (cancelled_waiters, start_unwatch_worker) = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.released {
                return;
            }
            guard.released = true;
            guard.desired = None;
            guard.failed = None;
            let cancelled = guard
                .in_flight
                .as_mut()
                .map(|flight| std::mem::take(&mut flight.waiters))
                .unwrap_or_default();
            let current_gen = self.shared.connection.generation();
            let start_unwatch = guard
                .confirmed
                .take()
                .filter(|confirmed| confirmed.conn_gen == current_gen)
                .is_some_and(|confirmed| guard.queue_unwatch(confirmed));
            (cancelled, start_unwatch)
        };
        notify_waiters(cancelled_waiters, WatchOutcome::Cancelled);
        if start_unwatch_worker {
            self.start_unwatch_drain();
        }
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_idle()
    }

    #[cfg(test)]
    pub(crate) fn observer(&self) -> WatchObserver {
        WatchObserver {
            shared: Arc::clone(&self.shared),
        }
    }

    #[cfg(test)]
    pub(crate) fn has_failed(&self) -> bool {
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let current_gen = self.shared.connection.generation();
        guard
            .failed
            .as_ref()
            .is_some_and(|failed| failed.conn_gen == current_gen)
    }

    #[cfg(test)]
    pub(crate) fn stage_pre_watch_gate(
        &self,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        self.shared.state.lock().unwrap().pre_watch_gate = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    #[cfg(test)]
    pub(crate) fn seed_desired_for_test(&self, target_root: WatchTargetRoot) {
        self.shared.state.lock().unwrap().desired = Some(target_root);
    }
}

impl Drop for WatchRegistration {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::files::identity::FilesTarget;
    use runner_core::protocol::{EventSubscription, Request, Response, Transport};
    use std::path::Path;

    struct NoopTransport;

    impl Transport for NoopTransport {
        fn call(&self, _request: Request) -> Result<Response, ClientError> {
            Err(ClientError::msg("unused"))
        }

        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
    }

    fn confirmed(root: &str, conn_gen: u64) -> ConfirmedWatch {
        ConfirmedWatch {
            target_root: WatchTargetRoot::local(Path::new(root), None),
            conn_gen,
            client: DaemonClient::new(Arc::new(NoopTransport)),
        }
    }

    #[test]
    fn unwatch_queue_drains_enqueues_before_idle_and_restarts_atomically_after_idle() {
        let mut state = RegistrationState {
            desired: None,
            confirmed: None,
            failed: None,
            in_flight: None,
            pending_unwatches: VecDeque::new(),
            running_unwatch: None,
            unwatch_worker_running: false,
            released: false,
            active_watch_workers: 0,
            next_op_id: 0,
            pre_watch_gate: None,
        };

        // First enqueue claims the runner.
        assert!(state.queue_unwatch(confirmed("/repo-a", 0)));
        assert!(state.unwatch_worker_running);
        assert!(!state.is_idle());

        let first = state.take_next_unwatch(0).expect("claims /repo-a");
        assert_eq!(first.target_root.path, PathBuf::from("/repo-a"));
        assert_eq!(
            state.running_unwatch,
            Some((0, LogicalRootKey::local_lexical(Path::new("/repo-a"))))
        );

        // Equal path string on a non-local target must not match the pending local unwatch.
        let remote_a = LogicalRootKey::opaque(FilesTarget::remote("peer-b"), "/repo-a");
        assert!(!state.has_pending_unwatch(0, &remote_a));

        // Enqueueing B while the runner is active joins the active runner without spawning another.
        assert!(!state.queue_unwatch(confirmed("/repo-b", 0)));
        assert!(state.has_pending_unwatch(0, &LogicalRootKey::local_lexical(Path::new("/repo-b"))));

        let second = state.take_next_unwatch(0).expect("drains /repo-b");
        assert_eq!(second.target_root.path, PathBuf::from("/repo-b"));

        // Draining an empty queue transitions `unwatch_worker_running` to false atomically.
        assert!(state.take_next_unwatch(0).is_none());
        assert!(!state.unwatch_worker_running);
        assert!(state.running_unwatch.is_none());
        assert!(state.is_idle());

        // Enqueueing C after idle starts a fresh runner rather than stranding C.
        assert!(state.queue_unwatch(confirmed("/repo-c", 1)));
        assert!(state.unwatch_worker_running);
        assert!(!state.is_idle());

        // Stale-generation entries are skipped and transition straight back to idle.
        assert!(state.take_next_unwatch(2).is_none());
        assert!(!state.unwatch_worker_running);
        assert!(state.is_idle());
    }
}
