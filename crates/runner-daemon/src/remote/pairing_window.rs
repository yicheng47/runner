use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use runner_core::{
    companion::channel::Reject,
    remote::{PairingWindowStatus, RouteKind, Secret},
};
use std::{
    fmt,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::{
    sync::watch,
    task::AbortHandle,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub const PAIRING_WINDOW_TTL: Duration = Duration::from_secs(300);
pub const MAX_PAIRING_FAILURES: u8 = 5;

static WINDOW_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_window_generation() -> u64 {
    WINDOW_GENERATION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
pub(super) struct OpenedWindow {
    pub secret: Secret,
    pub generation: u64,
    pub expires_at: DateTime<Utc>,
    pub routes: Vec<RouteKind>,
}

impl fmt::Debug for OpenedWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenedWindow")
            .field("secret", &"[redacted]")
            .field("generation", &self.generation)
            .field("expires_at", &self.expires_at)
            .field("routes", &self.routes)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FinishGate {
    Allow,
    Replaced,
    Closed,
}

struct OpenWindow {
    secret: Secret,
    generation: u64,
    expires_mono: Instant,
    expires_at: DateTime<Utc>,
    routes: Vec<RouteKind>,
    failures: u8,
    committing: bool,
}

struct State {
    open: Option<OpenWindow>,
    generation: u64,
    expiry_task: Option<AbortHandle>,
}

struct Inner {
    state: Mutex<State>,
    changed: watch::Sender<u64>,
    now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            if let Some(task) = state.expiry_task.take() {
                task.abort();
            }
            state.open = None;
        }
    }
}

impl Inner {
    fn bump(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn is_expired(&self, window: &OpenWindow) -> bool {
        Instant::now() >= window.expires_mono || (self.now)() >= window.expires_at
    }

    fn prune_expired(&self, state: &mut State) -> bool {
        let expired = state
            .open
            .as_ref()
            .is_some_and(|w| self.is_expired(w) || w.failures >= MAX_PAIRING_FAILURES);
        if expired {
            if let Some(task) = state.expiry_task.take() {
                task.abort();
            }
            state.open = None;
            state.generation = next_window_generation();
            true
        } else {
            false
        }
    }

    fn expire_if(&self, generation: u64) {
        let changed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .open
                .as_ref()
                .is_some_and(|w| w.generation == generation && self.is_expired(w))
            {
                state.open = None;
                state.expiry_task = None;
                state.generation = next_window_generation();
                true
            } else {
                false
            }
        };
        if changed {
            self.bump();
        }
    }
}

#[derive(Clone)]
pub(super) struct PairingWindow {
    inner: Arc<Inner>,
}

impl Default for PairingWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for PairingWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingWindow")
            .field("status", &self.status())
            .finish()
    }
}

impl PairingWindow {
    pub fn new() -> Self {
        Self::with_now(Arc::new(Utc::now))
    }

    pub fn with_now(now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>) -> Self {
        let (changed, _) = watch::channel(0u64);
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    open: None,
                    generation: next_window_generation(),
                    expiry_task: None,
                }),
                changed,
                now,
            }),
        }
    }

    /// Re-evaluates expiry against both monotonic and wall clocks (for example
    /// after system sleep where the monotonic timer paused), tightening the
    /// armed timer if wall time advanced while suspended.
    pub fn recheck_expiry(&self) -> bool {
        let pruned = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let pruned = self.inner.prune_expired(&mut state);
            if !pruned {
                let tighten = state.open.as_ref().and_then(|window| {
                    let wall_remaining = (window.expires_at - (self.inner.now)())
                        .to_std()
                        .unwrap_or(Duration::ZERO);
                    let tightened = Instant::now() + wall_remaining;
                    (tightened < window.expires_mono).then_some((window.generation, tightened))
                });
                if let Some((generation, tightened)) = tighten {
                    if let Some(window) = state.open.as_mut() {
                        window.expires_mono = tightened;
                    }
                    if let Some(task) = state.expiry_task.take() {
                        task.abort();
                    }
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        let weak = Arc::downgrade(&self.inner);
                        let task = handle.spawn(async move {
                            tokio::time::sleep_until(tightened).await;
                            if let Some(inner) = weak.upgrade() {
                                inner.expire_if(generation);
                            }
                        });
                        state.expiry_task = Some(task.abort_handle());
                    }
                }
            }
            pruned
        };
        if pruned {
            self.inner.bump();
        }
        pruned
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.changed.subscribe()
    }

    pub fn open(&self, now: DateTime<Utc>, routes: Vec<RouteKind>) -> OpenedWindow {
        let raw = Zeroizing::new(rand::random::<[u8; 16]>());
        let secret = Secret(URL_SAFE_NO_PAD.encode(*raw));
        let expires_mono = Instant::now() + PAIRING_WINDOW_TTL;
        let expires_at = now + chrono::Duration::seconds(PAIRING_WINDOW_TTL.as_secs() as i64);
        let generation = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(task) = state.expiry_task.take() {
                task.abort();
            }
            let generation = next_window_generation();
            state.generation = generation;
            state.open = Some(OpenWindow {
                secret: secret.clone(),
                generation,
                expires_mono,
                expires_at,
                routes: routes.clone(),
                failures: 0,
                committing: false,
            });
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let weak = Arc::downgrade(&self.inner);
                let task = handle.spawn(async move {
                    tokio::time::sleep_until(expires_mono).await;
                    if let Some(inner) = weak.upgrade() {
                        inner.expire_if(generation);
                    }
                });
                state.expiry_task = Some(task.abort_handle());
            }
            generation
        };
        self.inner.bump();
        OpenedWindow {
            secret,
            generation,
            expires_at,
            routes,
        }
    }

    pub fn status(&self) -> PairingWindowStatus {
        let (status, pruned) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let pruned = self.inner.prune_expired(&mut state);
            let status = match &state.open {
                Some(window) => PairingWindowStatus::Open {
                    expires_at: window.expires_at,
                    routes: window.routes.clone(),
                },
                None => PairingWindowStatus::Closed,
            };
            (status, pruned)
        };
        if pruned {
            self.inner.bump();
        }
        status
    }

    /// Reconciles an open pairing window's advertised routes with currently active host routes.
    /// Closes the window when no route remains and returns `true` if a previously open window
    /// closed (either now or via expiry pruning).
    pub fn sync_routes(&self, routes: Vec<RouteKind>) -> bool {
        let (closed, changed) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.inner.prune_expired(&mut state) {
                (true, true)
            } else if let Some(window) = state.open.as_mut() {
                if routes.is_empty() {
                    if let Some(task) = state.expiry_task.take() {
                        task.abort();
                    }
                    state.open = None;
                    state.generation = next_window_generation();
                    (true, true)
                } else if window.routes != routes {
                    window.routes = routes;
                    (false, true)
                } else {
                    (false, false)
                }
            } else {
                (false, false)
            }
        };
        if changed {
            self.inner.bump();
        }
        closed
    }

    pub fn secret_if_open(&self) -> Option<(Secret, u64)> {
        let (result, pruned) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let pruned = self.inner.prune_expired(&mut state);
            let result = state
                .open
                .as_ref()
                .filter(|w| w.failures < MAX_PAIRING_FAILURES && !w.committing)
                .map(|w| (w.secret.clone(), w.generation));
            (result, pruned)
        };
        if pruned {
            self.inner.bump();
        }
        result
    }

    pub fn check_finish(&self, generation: u64) -> FinishGate {
        let (gate, pruned) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let pruned = self.inner.prune_expired(&mut state);
            let gate = match &state.open {
                Some(w)
                    if w.generation == generation
                        && w.failures < MAX_PAIRING_FAILURES
                        && !w.committing =>
                {
                    FinishGate::Allow
                }
                Some(w) if w.generation != generation => FinishGate::Replaced,
                _ => FinishGate::Closed,
            };
            (gate, pruned)
        };
        if pruned {
            self.inner.bump();
        }
        gate
    }

    pub fn begin_commit(&self, generation: u64) -> Result<(), Reject> {
        let (result, pruned) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let pruned = self.inner.prune_expired(&mut state);
            let result = match &mut state.open {
                Some(w)
                    if w.generation == generation
                        && w.failures < MAX_PAIRING_FAILURES
                        && !w.committing =>
                {
                    w.committing = true;
                    Ok(())
                }
                Some(w) if w.generation != generation => Err(Reject::WrongPin),
                _ => Err(Reject::NoPin),
            };
            (result, pruned)
        };
        if pruned {
            self.inner.bump();
        }
        result
    }

    pub fn abort_commit(&self, generation: u64) {
        let pruned = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let pruned = self.inner.prune_expired(&mut state);
            if let Some(w) = state.open.as_mut().filter(|w| w.generation == generation) {
                w.committing = false;
            }
            pruned
        };
        if pruned {
            self.inner.bump();
        }
    }

    pub fn consume_success(&self, generation: u64) {
        let changed = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .open
                .as_ref()
                .is_some_and(|w| w.generation == generation)
            {
                if let Some(task) = state.expiry_task.take() {
                    task.abort();
                }
                state.open = None;
                state.generation = next_window_generation();
                true
            } else {
                false
            }
        };
        if changed {
            self.inner.bump();
        }
    }

    pub fn record_failure(&self, generation: u64) -> bool {
        let (burned, changed) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let pruned = self.inner.prune_expired(&mut state);
            let mut burned = false;
            if let Some(w) = state.open.as_mut().filter(|w| w.generation == generation) {
                w.failures = w.failures.saturating_add(1);
                if w.failures >= MAX_PAIRING_FAILURES {
                    if let Some(task) = state.expiry_task.take() {
                        task.abort();
                    }
                    state.open = None;
                    state.generation = next_window_generation();
                    burned = true;
                }
            }
            (burned, pruned || burned)
        };
        if changed {
            self.inner.bump();
        }
        burned
    }

    pub fn close(&self) {
        let was_open = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(task) = state.expiry_task.take() {
                task.abort();
            }
            let was_open = state.open.take().is_some();
            state.generation = next_window_generation();
            was_open
        };
        if was_open {
            self.inner.bump();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn opens_expires_at_five_minutes_and_notifies_status_refresh() {
        let window = PairingWindow::new();
        let mut rx = window.subscribe();
        assert_eq!(window.status(), PairingWindowStatus::Closed);
        assert!(window.secret_if_open().is_none());

        let now = Utc::now();
        let opened = window.open(now, vec![RouteKind::Relay]);
        assert_eq!(URL_SAFE_NO_PAD.decode(&opened.secret.0).unwrap().len(), 16);
        assert!(!format!("{opened:?}").contains(&opened.secret.0));
        assert!(!format!("{window:?}").contains(&opened.secret.0));
        assert!(rx.has_changed().unwrap());
        let _ = *rx.borrow_and_update();

        let (secret, window_gen) = window.secret_if_open().unwrap();
        assert_eq!(secret.0, opened.secret.0);
        assert_eq!(window_gen, opened.generation);
        assert_eq!(
            window.status(),
            PairingWindowStatus::Open {
                expires_at: opened.expires_at,
                routes: vec![RouteKind::Relay],
            }
        );

        tokio::time::advance(Duration::from_secs(299)).await;
        tokio::task::yield_now().await;
        assert!(window.secret_if_open().is_some());

        tokio::time::advance(Duration::from_secs(1)).await;
        rx.changed().await.unwrap();
        assert_eq!(window.status(), PairingWindowStatus::Closed);
        assert!(window.secret_if_open().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn works_once_and_blocks_concurrent_commit_until_durable_or_aborted() {
        let window = PairingWindow::new();
        let opened = window.open(Utc::now(), vec![RouteKind::Relay]);

        assert_eq!(window.check_finish(opened.generation), FinishGate::Allow);
        window.begin_commit(opened.generation).unwrap();
        // A second attempt cannot enter while the first commit is flushing.
        assert!(window.secret_if_open().is_none());
        assert_eq!(window.begin_commit(opened.generation), Err(Reject::NoPin));

        // If the trust write fails, abort_commit re-opens the remaining window.
        window.abort_commit(opened.generation);
        assert!(window.secret_if_open().is_some());

        // Once durable, consume_success closes the window permanently.
        window.begin_commit(opened.generation).unwrap();
        window.consume_success(opened.generation);
        assert_eq!(window.status(), PairingWindowStatus::Closed);
        assert!(window.secret_if_open().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn burns_at_five_failures_and_regenerate_invalidates_previous_secret() {
        let window = PairingWindow::new();
        let mut rx = window.subscribe();
        let first = window.open(Utc::now(), vec![RouteKind::Relay]);
        let _ = *rx.borrow_and_update();

        for attempt in 1..=4 {
            assert!(
                !window.record_failure(first.generation),
                "attempt {attempt} should not burn"
            );
            assert!(window.secret_if_open().is_some());
        }
        assert!(window.record_failure(first.generation));
        assert!(rx.has_changed().unwrap());
        assert_eq!(window.status(), PairingWindowStatus::Closed);
        assert!(window.secret_if_open().is_none());

        // Regenerate opens a fresh secret and invalidates the prior generation.
        let second = window.open(Utc::now(), vec![RouteKind::Relay]);
        let third = window.open(Utc::now(), vec![RouteKind::Relay]);
        assert_ne!(second.secret.0, third.secret.0);
        assert_ne!(second.generation, third.generation);
        assert_eq!(window.check_finish(second.generation), FinishGate::Replaced);
        assert!(!window.record_failure(second.generation));
        assert_eq!(window.secret_if_open().unwrap().0 .0, third.secret.0);

        // Explicit close immediately drops the secret.
        window.close();
        assert_eq!(window.status(), PairingWindowStatus::Closed);
        assert!(window.secret_if_open().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn wall_clock_expiry_closes_window_even_when_monotonic_clock_paused() {
        let start = Utc::now();
        let wall = Arc::new(Mutex::new(start));
        let wall_reader = wall.clone();
        let window = PairingWindow::with_now(Arc::new(move || *wall_reader.lock().unwrap()));
        let mut rx = window.subscribe();

        let opened = window.open(start, vec![RouteKind::Relay]);
        let _ = *rx.borrow_and_update();
        assert!(window.secret_if_open().is_some());

        // Advance wall clock by 2 minutes (simulating a shorter sleep) without advancing
        // monotonic time: window remains open, and recheck_expiry tightens the timer to 3 min.
        *wall.lock().unwrap() = start + chrono::Duration::seconds(120);
        assert!(!window.recheck_expiry());
        assert!(window.secret_if_open().is_some());

        // Advance wall clock past 5 minutes with zero monotonic advance: admission, commit,
        // status, and recheck_expiry must all treat the window as closed/expired.
        *wall.lock().unwrap() = start + chrono::Duration::seconds(301);
        assert!(window.recheck_expiry());
        assert!(rx.has_changed().unwrap());
        assert_eq!(window.status(), PairingWindowStatus::Closed);
        assert!(window.secret_if_open().is_none());
        assert_eq!(window.check_finish(opened.generation), FinishGate::Closed);
        assert_eq!(window.begin_commit(opened.generation), Err(Reject::NoPin));

        // Direct admission check also enforces wall expiry even if recheck_expiry wasn't called.
        let now2 = *wall.lock().unwrap();
        let opened2 = window.open(now2, vec![RouteKind::Relay]);
        *wall.lock().unwrap() = now2 + chrono::Duration::seconds(300);
        assert!(window.secret_if_open().is_none());
        assert_eq!(window.check_finish(opened2.generation), FinishGate::Closed);
        assert_eq!(window.status(), PairingWindowStatus::Closed);
    }
}
