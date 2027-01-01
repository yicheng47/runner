//! Bounded per-path disk and `git` lookup helper (#1511, #1507).
//!
//! Runs a blocking path lookup on its own thread with a deadline and allows at
//! most one lookup in flight per lexically normalized path. While an earlier
//! lookup for that path is still stuck past its deadline, later lookups for the
//! same path fail immediately with [`Error::PathUnavailable`] without spawning
//! another thread; once the stuck thread returns, the path works again.

use std::cell::RefCell;
use std::collections::HashMap;
#[cfg(test)]
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

/// Default per-path lookup budget. Stays strictly inside the 10 s local
/// connection slot deadline (`REQUEST_TIMEOUT`) with headroom for queue wait
/// and sequential working-folder + trust checks.
pub const PATH_LOOKUP_DEADLINE: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathClearWait {
    /// No in-flight lookup holds this path anymore.
    Cleared,
    /// Waiting stopped early because cancellation/shutdown was signalled.
    Cancelled,
    /// The path remained occupied until the wait deadline expired.
    TimedOut,
}

struct LookupEntry {
    generation: u64,
    stuck: bool,
}

#[derive(Default)]
struct GateState {
    next_generation: u64,
    entries: HashMap<PathBuf, LookupEntry>,
}

#[cfg(test)]
type PathHook = Box<dyn FnOnce() + Send>;

struct GateInner {
    state: Mutex<GateState>,
    wake: Condvar,
    default_timeout_ms: AtomicU64,
    #[cfg(test)]
    hooks: Mutex<HashMap<PathBuf, VecDeque<PathHook>>>,
    #[cfg(test)]
    spawn_count: AtomicUsize,
}

#[derive(Clone)]
pub struct PathLookupGate {
    inner: Arc<GateInner>,
}

impl Default for PathLookupGate {
    fn default() -> Self {
        Self::new(PATH_LOOKUP_DEADLINE)
    }
}

#[derive(Clone)]
pub(crate) struct PathHold(Arc<InFlightGuard>);

thread_local! {
    static ACTIVE_HOLD: RefCell<Option<PathHold>> = const { RefCell::new(None) };
}

struct ActiveHoldScope(Option<PathHold>);
impl Drop for ActiveHoldScope {
    fn drop(&mut self) {
        let prev = self.0.take();
        ACTIVE_HOLD.with(|slot| slot.replace(prev));
    }
}

/// Retains the active per-path entry across detached cleanup (e.g. a timed-out
/// subprocess reaper) and marks the path stuck so retries fail fast until exit.
pub(crate) fn detach_active_hold() -> Option<PathHold> {
    let hold = ACTIVE_HOLD.with(|slot| slot.borrow().clone())?;
    hold.0.inner.mark_stuck(&hold.0.key, hold.0.generation);
    Some(hold)
}

struct InFlightGuard {
    inner: Arc<GateInner>,
    key: PathBuf,
    generation: u64,
}

impl GateInner {
    fn mark_stuck(&self, key: &Path, generation: u64) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = state.entries.get_mut(key) {
            if entry.generation == generation {
                entry.stuck = true;
                self.wake.notify_all();
            }
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        if state
            .entries
            .get(&self.key)
            .is_some_and(|e| e.generation == self.generation)
        {
            state.entries.remove(&self.key);
            self.inner.wake.notify_all();
        }
    }
}

struct BatchSlotFinish<T> {
    inner: Arc<GateInner>,
    results: Arc<Mutex<Vec<Option<Result<T>>>>>,
    index: usize,
    path: PathBuf,
    written: bool,
}

impl<T> BatchSlotFinish<T> {
    fn complete(mut self, result: Result<T>) {
        self.results.lock().unwrap_or_else(|p| p.into_inner())[self.index] = Some(result);
        self.written = true;
        // Acquire `state` briefly before notifying so a caller that checked
        // `results` while holding `state` cannot miss the wakeup.
        let _state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        self.inner.wake.notify_all();
    }
}

impl<T> Drop for BatchSlotFinish<T> {
    fn drop(&mut self) {
        if !self.written {
            self.results.lock().unwrap_or_else(|p| p.into_inner())[self.index] = Some(Err(
                Error::msg(format!("path lookup failed for {}", self.path.display())),
            ));
            let _state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            self.inner.wake.notify_all();
        }
    }
}

fn unavailable(path: PathBuf, stuck: bool) -> Error {
    Error::PathUnavailable {
        path,
        reason: if stuck {
            "previous lookup stalled"
        } else {
            "timed out"
        },
    }
}

impl PathLookupGate {
    pub fn new(timeout: Duration) -> Self {
        Self {
            inner: Arc::new(GateInner {
                state: Mutex::default(),
                wake: Condvar::new(),
                default_timeout_ms: AtomicU64::new(timeout.as_millis().min(u64::MAX as u128) as u64),
                #[cfg(test)]
                hooks: Mutex::default(),
                #[cfg(test)]
                spawn_count: AtomicUsize::new(0),
            }),
        }
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.inner.default_timeout_ms.load(Ordering::Acquire))
    }

    /// Waits for an active per-path entry to clear without spawning a lookup
    /// thread or disturbing stuck-volume tracking. Wakes immediately when the
    /// owning lookup releases the path, or exits promptly when `should_stop()`
    /// becomes true or `deadline` expires.
    pub(crate) fn wait_until_free(
        &self,
        path: &Path,
        deadline: Instant,
        mut should_stop: impl FnMut() -> bool,
    ) -> PathClearWait {
        const STOP_CHECK_INTERVAL: Duration = Duration::from_millis(25);
        let key = runner_core::app_paths::checkout_alias_lookup_key(path);
        let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if should_stop() {
                return PathClearWait::Cancelled;
            }
            if !state.entries.contains_key(&key) {
                return PathClearWait::Cleared;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return PathClearWait::TimedOut;
            }
            let wait_for = remaining.min(STOP_CHECK_INTERVAL);
            let (guard, _) = self
                .inner
                .wake
                .wait_timeout(state, wait_for)
                .unwrap_or_else(|p| p.into_inner());
            state = guard;
        }
    }

    pub(crate) fn run<T: Send + 'static>(
        &self,
        path: &Path,
        f: impl FnOnce(Duration) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.run_with_deadline(path, None, f)
    }

    pub(crate) fn run_with_deadline<T: Send + 'static>(
        &self,
        path: &Path,
        limit: Option<Instant>,
        f: impl FnOnce(Duration) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let default = Instant::now() + self.timeout();
        let deadline = limit.map_or(default, |d| d.min(default));
        let key = runner_core::app_paths::checkout_alias_lookup_key(path);
        let generation = {
            let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if let Some(entry) = state.entries.get(&key) {
                    if entry.stuck {
                        return Err(unavailable(path.to_path_buf(), true));
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(unavailable(path.to_path_buf(), false));
                    }
                    let (guard, timed) = self
                        .inner
                        .wake
                        .wait_timeout(state, remaining)
                        .unwrap_or_else(|p| p.into_inner());
                    state = guard;
                    if timed.timed_out() {
                        if let Some(entry) = state.entries.get(&key) {
                            return Err(unavailable(path.to_path_buf(), entry.stuck));
                        }
                    }
                    continue;
                }
                if deadline <= Instant::now() {
                    return Err(unavailable(path.to_path_buf(), false));
                }
                state.next_generation = state.next_generation.wrapping_add(1);
                let generation = state.next_generation;
                state.entries.insert(
                    key.clone(),
                    LookupEntry {
                        generation,
                        stuck: false,
                    },
                );
                break generation;
            }
        };

        let (tx, rx) = mpsc::channel();
        let budget = deadline.saturating_duration_since(Instant::now());
        let hold = PathHold(Arc::new(InFlightGuard {
            inner: Arc::clone(&self.inner),
            key: key.clone(),
            generation,
        }));
        #[cfg(test)]
        let hook = self.take_hook(&key);
        #[cfg(test)]
        let test_context = (
            crate::runtimes::test_home(),
            crate::golden::config_env_snapshot(),
            runner_core::app_paths::test_hooks::forbidden_prefixes_snapshot(),
            super::git::current_git_recorder(),
        );
        #[cfg(test)]
        self.inner.spawn_count.fetch_add(1, Ordering::AcqRel);
        thread::Builder::new()
            .name("runner-path-lookup".into())
            .spawn(move || {
                // Keep `hold` declared after `tx` so even on panic the entry
                // releases before `tx` drops (unless detached to a reaper).
                let tx = tx;
                let hold = hold;
                #[cfg(test)]
                if let Some(hook) = hook {
                    hook();
                }
                let result = {
                    let _scope =
                        ActiveHoldScope(ACTIVE_HOLD.with(|s| s.replace(Some(hold.clone()))));
                    #[cfg(test)]
                    let result = run_with_test_context(test_context, || f(budget));
                    #[cfg(not(test))]
                    let result = f(budget);
                    result
                };
                drop(hold);
                let _ = tx.send(result);
            })
            .map_err(|error| {
                Error::msg(format!("spawn path lookup for {}: {error}", path.display()))
            })?;
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.inner.mark_stuck(&key, generation);
                Err(unavailable(path.to_path_buf(), false))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(Error::msg(format!(
                "path lookup failed for {}",
                path.display()
            ))),
        }
    }

    /// Runs bounded per-path lookups concurrently under one shared deadline,
    /// keeping at most `max_concurrent` lookups started by this call in flight
    /// at once. Up to `max_concurrent - 1` stalled paths cannot starve queued
    /// healthy paths: completed healthy lookups free their slots and keep
    /// their results even if waiting on stalled paths wakes past `deadline`.
    /// If all `max_concurrent` slots stay occupied by stalled paths until
    /// `deadline`, remaining queued paths expire without being probed on that
    /// pass (the stalled entries are marked stuck so later calls fast-fail
    /// them without taking slots).
    pub(crate) fn run_many<T, F>(
        &self,
        paths: &[PathBuf],
        limit: Option<Instant>,
        max_concurrent: usize,
        f: F,
    ) -> Vec<Result<T>>
    where
        T: Send + 'static,
        F: Fn(&Path, Duration) -> Result<T> + Send + Sync + 'static,
    {
        if paths.is_empty() {
            return Vec::new();
        }
        let max_concurrent = max_concurrent.max(1);
        let default = Instant::now() + self.timeout();
        let deadline = limit.map_or(default, |d| d.min(default));
        let keys: Vec<PathBuf> = paths
            .iter()
            .map(|path| runner_core::app_paths::checkout_alias_lookup_key(path))
            .collect();
        let f = Arc::new(f);

        enum ItemState {
            Pending,
            InFlight { generation: u64 },
            Done,
        }

        let mut item_states: Vec<ItemState> =
            (0..paths.len()).map(|_| ItemState::Pending).collect();
        let mut outcomes: Vec<Option<Result<T>>> = (0..paths.len()).map(|_| None).collect();
        let worker_results: Arc<Mutex<Vec<Option<Result<T>>>>> =
            Arc::new(Mutex::new((0..paths.len()).map(|_| None).collect()));
        let mut in_flight_count = 0usize;
        let mut remaining_count = paths.len();

        while remaining_count > 0 {
            let mut to_spawn: Vec<(usize, PathBuf, PathBuf, u64, Duration)> = Vec::new();
            let mut should_wait = false;
            let mut timed_out = false;

            {
                let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());

                // Collect finished workers before checking `deadline` so already
                // completed healthy probes are never discarded or marked stuck.
                {
                    let mut finished = worker_results.lock().unwrap_or_else(|p| p.into_inner());
                    for idx in 0..paths.len() {
                        if matches!(item_states[idx], ItemState::InFlight { .. }) {
                            if let Some(res) = finished[idx].take() {
                                outcomes[idx] = Some(res);
                                item_states[idx] = ItemState::Done;
                                in_flight_count -= 1;
                                remaining_count -= 1;
                            }
                        }
                    }
                }
                if remaining_count == 0 {
                    break;
                }

                let now = Instant::now();
                let expired = deadline <= now;
                for idx in 0..paths.len() {
                    if !matches!(item_states[idx], ItemState::Pending) {
                        continue;
                    }
                    let key = &keys[idx];
                    if let Some(entry) = state.entries.get(key) {
                        if entry.stuck {
                            outcomes[idx] = Some(Err(unavailable(paths[idx].clone(), true)));
                            item_states[idx] = ItemState::Done;
                            remaining_count -= 1;
                        } else if expired {
                            outcomes[idx] = Some(Err(unavailable(paths[idx].clone(), false)));
                            item_states[idx] = ItemState::Done;
                            remaining_count -= 1;
                        }
                        continue;
                    }
                    if expired {
                        outcomes[idx] = Some(Err(unavailable(paths[idx].clone(), false)));
                        item_states[idx] = ItemState::Done;
                        remaining_count -= 1;
                        continue;
                    }
                    if in_flight_count >= max_concurrent {
                        continue;
                    }
                    state.next_generation = state.next_generation.wrapping_add(1);
                    let generation = state.next_generation;
                    state.entries.insert(
                        key.clone(),
                        LookupEntry {
                            generation,
                            stuck: false,
                        },
                    );
                    item_states[idx] = ItemState::InFlight { generation };
                    in_flight_count += 1;
                    let budget = deadline.saturating_duration_since(now);
                    to_spawn.push((idx, paths[idx].clone(), key.clone(), generation, budget));
                }

                if remaining_count == 0 {
                    break;
                }

                if to_spawn.is_empty() {
                    if expired {
                        for idx in 0..paths.len() {
                            if let ItemState::InFlight { generation } = item_states[idx] {
                                if let Some(entry) = state.entries.get_mut(&keys[idx]) {
                                    if entry.generation == generation {
                                        entry.stuck = true;
                                    }
                                }
                                outcomes[idx] = Some(Err(unavailable(paths[idx].clone(), false)));
                                item_states[idx] = ItemState::Done;
                                in_flight_count -= 1;
                                remaining_count -= 1;
                            }
                        }
                        self.inner.wake.notify_all();
                        timed_out = true;
                    } else {
                        should_wait = true;
                        let wait_for = deadline.saturating_duration_since(Instant::now());
                        if !wait_for.is_zero() {
                            let (_guard, _) = self
                                .inner
                                .wake
                                .wait_timeout(state, wait_for)
                                .unwrap_or_else(|p| p.into_inner());
                        }
                    }
                }
            }

            if timed_out {
                break;
            }
            if should_wait {
                continue;
            }

            for (idx, path, key, generation, budget) in to_spawn {
                let hold = PathHold(Arc::new(InFlightGuard {
                    inner: Arc::clone(&self.inner),
                    key: key.clone(),
                    generation,
                }));
                let inner = Arc::clone(&self.inner);
                let results = Arc::clone(&worker_results);
                let f = Arc::clone(&f);
                let path_for_thread = path.clone();
                #[cfg(test)]
                let hook = self.take_hook(&key);
                #[cfg(test)]
                let test_context = (
                    crate::runtimes::test_home(),
                    crate::golden::config_env_snapshot(),
                    runner_core::app_paths::test_hooks::forbidden_prefixes_snapshot(),
                    super::git::current_git_recorder(),
                );
                #[cfg(test)]
                self.inner.spawn_count.fetch_add(1, Ordering::AcqRel);
                let spawn_res = thread::Builder::new()
                    .name("runner-path-lookup".into())
                    .spawn(move || {
                        // Drop order (LIFO): `hold` drops before `finish`, so
                        // `state.entries` clears before the caller observes the
                        // result and wakes up — even on panic.
                        let finish = BatchSlotFinish {
                            inner,
                            results,
                            index: idx,
                            path: path_for_thread.clone(),
                            written: false,
                        };
                        let hold = hold;
                        #[cfg(test)]
                        if let Some(hook) = hook {
                            hook();
                        }
                        let result = {
                            let _scope = ActiveHoldScope(
                                ACTIVE_HOLD.with(|s| s.replace(Some(hold.clone()))),
                            );
                            #[cfg(test)]
                            let result =
                                run_with_test_context(test_context, || f(&path_for_thread, budget));
                            #[cfg(not(test))]
                            let result = f(&path_for_thread, budget);
                            result
                        };
                        drop(hold);
                        finish.complete(result);
                    });
                if let Err(error) = spawn_res {
                    outcomes[idx] = Some(Err(Error::msg(format!(
                        "spawn path lookup for {}: {error}",
                        path.display()
                    ))));
                    item_states[idx] = ItemState::Done;
                    in_flight_count -= 1;
                    remaining_count -= 1;
                }
            }
        }

        outcomes
            .into_iter()
            .zip(paths)
            .map(|(outcome, path)| outcome.unwrap_or_else(|| Err(unavailable(path.clone(), false))))
            .collect()
    }

    #[cfg(test)]
    fn take_hook(&self, key: &Path) -> Option<PathHook> {
        let mut hooks = self.inner.hooks.lock().unwrap();
        let queue = hooks.get_mut(key)?;
        let hook = queue.pop_front();
        if queue.is_empty() {
            hooks.remove(key);
        }
        hook
    }

    #[cfg(test)]
    pub(crate) fn set_timeout(&self, timeout: Duration) {
        let ms = timeout.as_millis().min(u64::MAX as u128) as u64;
        self.inner.default_timeout_ms.store(ms, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn add_hook(&self, path: &Path, hook: impl FnOnce() + Send + 'static) {
        let key = runner_core::app_paths::checkout_alias_lookup_key(path);
        self.inner
            .hooks
            .lock()
            .unwrap()
            .entry(key)
            .or_default()
            .push_back(Box::new(hook));
    }

    #[cfg(test)]
    pub(crate) fn hold_path(&self, path: &Path) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        self.add_hook(path, move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        (entered_rx, release_tx)
    }

    #[cfg(test)]
    pub(crate) fn spawn_count(&self) -> usize {
        self.inner.spawn_count.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn active_entries(&self) -> usize {
        self.inner.state.lock().unwrap().entries.len()
    }

    #[cfg(test)]
    pub(crate) fn wait_until_clear(&self, path: &Path, timeout: Duration) -> bool {
        let key = runner_core::app_paths::checkout_alias_lookup_key(path);
        let deadline = Instant::now() + timeout;
        let mut state = self.inner.state.lock().unwrap();
        while state.entries.contains_key(&key) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, result) = self.inner.wake.wait_timeout(state, remaining).unwrap();
            state = guard;
            if result.timed_out() && state.entries.contains_key(&key) {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
#[allow(clippy::type_complexity)]
fn run_with_test_context<T>(
    context: (
        Option<PathBuf>,
        Option<std::collections::BTreeMap<&'static str, std::ffi::OsString>>,
        Vec<PathBuf>,
        Option<super::git::SharedGitRecorder>,
    ),
    f: impl FnOnce() -> T,
) -> T {
    let (test_home, config_env, forbidden_prefixes, git_recorder) = context;
    let run_with_recorder = move || super::git::with_git_recorder(git_recorder, f);
    let run_with_env = move || match config_env {
        Some(env) => crate::golden::with_config_env(env, run_with_recorder),
        None => run_with_recorder(),
    };
    let run_with_home = move || match test_home {
        Some(home) => crate::runtimes::with_conversation_home(&home, run_with_env),
        None => run_with_env(),
    };
    if forbidden_prefixes.is_empty() {
        run_with_home()
    } else {
        runner_core::app_paths::test_hooks::with_forbidden_prefixes(
            forbidden_prefixes,
            run_with_home,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stuck_lookup_fast_fails_without_spawning_and_recovers_after_release() {
        let gate = PathLookupGate::new(Duration::from_millis(80));
        let stuck_path = PathBuf::from("/tmp/runner-stuck-path-test");
        let healthy_path = PathBuf::from("/tmp/runner-healthy-path-test");

        let (entered, release) = gate.hold_path(&stuck_path);
        let err1 = gate
            .run(&stuck_path, |_| Ok("never"))
            .expect_err("first lookup must time out");
        assert!(err1.is_path_unavailable(), "{err1}");
        assert!(
            err1.to_string().contains(&stuck_path.display().to_string()),
            "{err1}"
        );
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(gate.spawn_count(), 1);
        assert_eq!(gate.active_entries(), 1);

        // Second lookup for the same path (including lexical alias)
        // must fail immediately without spawning a new thread.
        let started = Instant::now();
        let alias = stuck_path.join(".");
        let err2 = gate
            .run_with_deadline(
                &alias,
                Some(Instant::now() + Duration::from_secs(5)),
                |_| Ok("never"),
            )
            .expect_err("second lookup on stuck path must fail at once");
        assert!(err2.is_path_unavailable(), "{err2}");
        assert!(
            err2.to_string().contains("previous lookup stalled"),
            "{err2}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "fast-fail took {:?}",
            started.elapsed()
        );
        assert_eq!(gate.spawn_count(), 1, "must not spawn a second thread");

        // Unrelated path keeps working while the first path is stuck.
        let healthy = gate.run(&healthy_path, |_| Ok(42)).unwrap();
        assert_eq!(healthy, 42);
        assert_eq!(gate.spawn_count(), 2);

        // Release the stuck worker and wait for recovery using a deterministic signal
        // by chaining a small completion notification on the worker thread.
        let (recovered_tx, recovered_rx) = mpsc::channel();
        let gate_wait = gate.clone();
        let wait_path = stuck_path.clone();
        let waiter = thread::spawn(move || {
            let mut state = gate_wait.inner.state.lock().unwrap();
            let key = runner_core::app_paths::checkout_alias_lookup_key(&wait_path);
            while state.entries.contains_key(&key) {
                state = gate_wait.inner.wake.wait(state).unwrap();
            }
            let _ = recovered_tx.send(());
        });
        release.send(()).unwrap();
        recovered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        waiter.join().unwrap();

        assert_eq!(gate.active_entries(), 0);
        let recovered = gate.run(&stuck_path, |_| Ok("recovered")).unwrap();
        assert_eq!(recovered, "recovered");
        assert_eq!(gate.spawn_count(), 3);
        assert_eq!(gate.active_entries(), 0);
    }

    #[test]
    fn concurrent_waiter_wakes_immediately_when_in_flight_lookup_stalls() {
        let gate = PathLookupGate::new(Duration::from_millis(80));
        let path = PathBuf::from("/tmp/runner-concurrent-stall-test");
        let (entered, release) = gate.hold_path(&path);

        let gate1 = gate.clone();
        let path1 = path.clone();
        let t1 = thread::spawn(move || gate1.run(&path1, |_| Ok(())));
        entered.recv_timeout(Duration::from_secs(5)).unwrap();

        // Waiter arrives with a generous deadline while lookup 1 is still active.
        let waiter_started = Instant::now();
        let err2 = gate
            .run_with_deadline(&path, Some(Instant::now() + Duration::from_secs(5)), |_| {
                Ok(())
            })
            .expect_err("waiter must fail once first lookup stalls");
        assert!(err2.is_path_unavailable(), "{err2}");
        assert!(
            waiter_started.elapsed() < Duration::from_secs(2),
            "waiter did not wake when first lookup stalled: {:?}",
            waiter_started.elapsed()
        );
        assert_eq!(gate.spawn_count(), 1, "waiter must not spawn a thread");

        let err1 = t1.join().unwrap().expect_err("first lookup times out");
        assert!(err1.is_path_unavailable(), "{err1}");

        // Clean up the held worker thread before exiting.
        let gate_wait = gate.clone();
        let wait_path = path.clone();
        let waiter = thread::spawn(move || {
            let mut state = gate_wait.inner.state.lock().unwrap();
            let key = runner_core::app_paths::checkout_alias_lookup_key(&wait_path);
            while state.entries.contains_key(&key) {
                state = gate_wait.inner.wake.wait(state).unwrap();
            }
        });
        release.send(()).unwrap();
        waiter.join().unwrap();
        assert_eq!(gate.active_entries(), 0);
    }

    #[test]
    fn panicking_lookup_releases_entry_and_never_wedges_path() {
        let gate = PathLookupGate::new(Duration::from_secs(2));
        let path = PathBuf::from("/tmp/runner-panic-lookup-test");
        let err = gate
            .run(&path, |_| -> Result<()> { panic!("simulated panic") })
            .expect_err("panic must return error");
        assert!(!err.is_path_unavailable(), "{err}");
        assert_eq!(gate.active_entries(), 0);
        assert_eq!(gate.run(&path, |_| Ok("ok")).unwrap(), "ok");
        assert_eq!(gate.active_entries(), 0);
    }

    #[test]
    fn run_many_probes_concurrently_without_stalled_paths_starving_healthy_paths() {
        let gate = PathLookupGate::new(Duration::from_millis(120));
        let stalled_a = PathBuf::from("/tmp/runner-run-many-stalled-a");
        let stalled_b = PathBuf::from("/tmp/runner-run-many-stalled-b");
        let healthy = PathBuf::from("/tmp/runner-run-many-healthy");
        let paths = vec![stalled_a.clone(), stalled_b.clone(), healthy.clone()];

        let (entered_a, release_a) = gate.hold_path(&stalled_a);
        let (entered_b, release_b) = gate.hold_path(&stalled_b);

        let results = gate.run_many(&paths, None, 16, |p, _| Ok(p.to_path_buf()));
        assert!(results[0].as_ref().unwrap_err().is_path_unavailable());
        assert!(results[1].as_ref().unwrap_err().is_path_unavailable());
        assert_eq!(results[2].as_ref().unwrap(), &healthy);

        entered_a.recv_timeout(Duration::from_secs(5)).unwrap();
        entered_b.recv_timeout(Duration::from_secs(5)).unwrap();
        let spawns_after_first = gate.spawn_count();
        assert_eq!(spawns_after_first, 3);

        // Second batch while both stalled paths remain stuck fast-fails them
        // without spawning new threads while still resolving the healthy path.
        let retry = gate.run_many(&paths, None, 16, |p, _| Ok(p.to_path_buf()));
        for idx in [0, 1] {
            let err = retry[idx].as_ref().unwrap_err();
            assert!(err.is_path_unavailable(), "{err}");
            assert!(err.to_string().contains("previous lookup stalled"), "{err}");
        }
        assert_eq!(retry[2].as_ref().unwrap(), &healthy);
        assert_eq!(
            gate.spawn_count(),
            spawns_after_first + 1,
            "stuck paths must not spawn new threads on retry"
        );

        release_a.send(()).unwrap();
        release_b.send(()).unwrap();
        assert!(gate.wait_until_clear(&stalled_a, Duration::from_secs(5)));
        assert!(gate.wait_until_clear(&stalled_b, Duration::from_secs(5)));
        assert_eq!(gate.active_entries(), 0);
    }

    #[test]
    fn run_many_waits_for_contended_healthy_path_without_blocking_on_stalled_path() {
        let gate = PathLookupGate::new(Duration::from_secs(5));
        let stalled = PathBuf::from("/tmp/runner-run-many-contended-stalled");
        let contended = PathBuf::from("/tmp/runner-run-many-contended-healthy");
        let free = PathBuf::from("/tmp/runner-run-many-contended-free");

        let (stalled_entered, stalled_release) = gate.hold_path(&stalled);
        let (contended_entered, contended_release) = gate.hold_path(&contended);

        let gate1 = gate.clone();
        let stalled1 = stalled.clone();
        let t1 = thread::spawn(move || {
            gate1.run_with_deadline(
                &stalled1,
                Some(Instant::now() + Duration::from_millis(120)),
                |_| Ok(()),
            )
        });
        let gate2 = gate.clone();
        let contended2 = contended.clone();
        let t2 = thread::spawn(move || gate2.run(&contended2, |_| Ok("first")));

        stalled_entered
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        contended_entered
            .recv_timeout(Duration::from_secs(5))
            .unwrap();

        let (free_done_tx, free_done_rx) = mpsc::channel();
        let free_marker = free.clone();
        let gate3 = gate.clone();
        let batch_paths = vec![stalled.clone(), contended.clone(), free.clone()];
        let t3 = thread::spawn(move || {
            gate3.run_many(&batch_paths, None, 16, move |p, _| {
                if p == free_marker {
                    let _ = free_done_tx.send(());
                }
                Ok(p.to_path_buf())
            })
        });

        // Uncontended path runs immediately while both other paths are in flight.
        free_done_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        // Releasing the contended healthy path lets the batch wake up and probe it.
        contended_release.send(()).unwrap();
        assert_eq!(t2.join().unwrap().unwrap(), "first");

        let t1_err = t1
            .join()
            .unwrap()
            .expect_err("stalled path must time out on its own short deadline");
        assert!(t1_err.is_path_unavailable(), "{t1_err}");

        let results = t3.join().unwrap();
        let stalled_err = results[0]
            .as_ref()
            .expect_err("batch must fail stalled path once t1 marks it stuck");
        assert!(stalled_err.is_path_unavailable(), "{stalled_err}");
        assert!(
            stalled_err.to_string().contains("previous lookup stalled"),
            "{stalled_err}"
        );
        assert_eq!(results[1].as_ref().unwrap(), &contended);
        assert_eq!(results[2].as_ref().unwrap(), &free);
        assert_eq!(
            gate.spawn_count(),
            4,
            "stalled path must not spawn a second thread"
        );

        stalled_release.send(()).unwrap();
        assert!(gate.wait_until_clear(&stalled, Duration::from_secs(5)));
        assert_eq!(gate.active_entries(), 0);
    }

    #[test]
    fn run_many_recovers_from_panic_without_wedging_path_or_other_items() {
        let gate = PathLookupGate::new(Duration::from_secs(5));
        let held = PathBuf::from("/tmp/runner-run-many-panic-held");
        let panic_path = PathBuf::from("/tmp/runner-run-many-panic-target");
        let healthy_1 = PathBuf::from("/tmp/runner-run-many-panic-healthy-1");
        let healthy_2 = PathBuf::from("/tmp/runner-run-many-panic-healthy-2");
        let paths = vec![
            held.clone(),
            panic_path.clone(),
            healthy_1.clone(),
            healthy_2.clone(),
        ];

        let (held_entered, held_release) = gate.hold_path(&held);
        let (done_tx, done_rx) = mpsc::channel();
        let gate_batch = gate.clone();
        let panic_target = panic_path.clone();
        let last_healthy = healthy_2.clone();
        let batch = thread::spawn(move || {
            gate_batch.run_many(&paths, None, 2, move |p, _| {
                if p == panic_target {
                    panic!("simulated batch panic");
                }
                if p == last_healthy {
                    let _ = done_tx.send(());
                }
                Ok(p.to_path_buf())
            })
        });

        held_entered.recv_timeout(Duration::from_secs(5)).unwrap();
        // The second concurrency slot must recover from the panic and pump both
        // queued healthy paths while `held` stays occupied.
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        held_release.send(()).unwrap();

        let results = batch.join().unwrap();
        assert_eq!(results[0].as_ref().unwrap(), &held);
        let panic_err = results[1]
            .as_ref()
            .expect_err("panicking item must return error");
        assert!(!panic_err.is_path_unavailable(), "{panic_err}");
        assert_eq!(results[2].as_ref().unwrap(), &healthy_1);
        assert_eq!(results[3].as_ref().unwrap(), &healthy_2);

        assert_eq!(gate.active_entries(), 0);
        assert_eq!(gate.run(&panic_path, |_| Ok("ok")).unwrap(), "ok");
        assert_eq!(gate.active_entries(), 0);
    }

    #[test]
    fn run_many_bounds_concurrency_and_pumps_queued_paths_as_slots_free() {
        let gate = PathLookupGate::new(Duration::from_secs(5));
        let slot_a = PathBuf::from("/tmp/runner-run-many-cap-slot-a");
        let slot_b = PathBuf::from("/tmp/runner-run-many-cap-slot-b");
        let queued_c = PathBuf::from("/tmp/runner-run-many-cap-queued-c");
        let queued_d = PathBuf::from("/tmp/runner-run-many-cap-queued-d");
        let paths = vec![
            slot_a.clone(),
            slot_b.clone(),
            queued_c.clone(),
            queued_d.clone(),
        ];

        let (a_entered_tx, a_entered_rx) = mpsc::channel();
        let (a_release_tx, a_release_rx) = mpsc::channel();
        let (b_entered_tx, b_entered_rx) = mpsc::channel();
        let (b_release_tx, b_release_rx) = mpsc::channel();
        let (c_done_tx, c_done_rx) = mpsc::channel();
        let (d_done_tx, d_done_rx) = mpsc::channel();

        let a_release_rx = Arc::new(Mutex::new(a_release_rx));
        let b_release_rx = Arc::new(Mutex::new(b_release_rx));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        struct ActiveDrop(Arc<AtomicUsize>);
        impl Drop for ActiveDrop {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
            }
        }

        let gate_batch = gate.clone();
        let active_f = Arc::clone(&active);
        let peak_f = Arc::clone(&peak);
        let slot_a_f = slot_a.clone();
        let slot_b_f = slot_b.clone();
        let queued_c_f = queued_c.clone();
        let queued_d_f = queued_d.clone();
        let batch = thread::spawn(move || {
            gate_batch.run_many(&paths, None, 2, move |p, _| {
                let current = active_f.fetch_add(1, Ordering::AcqRel) + 1;
                peak_f.fetch_max(current, Ordering::AcqRel);
                let _guard = ActiveDrop(Arc::clone(&active_f));
                if p == slot_a_f {
                    let _ = a_entered_tx.send(());
                    let _ = a_release_rx.lock().unwrap().recv();
                } else if p == slot_b_f {
                    let _ = b_entered_tx.send(());
                    let _ = b_release_rx.lock().unwrap().recv();
                } else if p == queued_c_f {
                    let _ = c_done_tx.send(());
                } else if p == queued_d_f {
                    let _ = d_done_tx.send(());
                }
                Ok(p.to_path_buf())
            })
        });

        a_entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        b_entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(active.load(Ordering::Acquire), 2);
        assert_eq!(peak.load(Ordering::Acquire), 2);
        assert_eq!(
            gate.spawn_count(),
            2,
            "queued items must wait while max_concurrent slots are occupied"
        );
        assert_eq!(gate.active_entries(), 2);
        assert!(c_done_rx.try_recv().is_err());
        assert!(d_done_rx.try_recv().is_err());

        // Freeing one slot pumps both queued paths while `slot_a` remains held.
        b_release_tx.send(()).unwrap();
        c_done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        d_done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(peak.load(Ordering::Acquire), 2);

        a_release_tx.send(()).unwrap();
        let results = batch.join().unwrap();
        assert_eq!(results[0].as_ref().unwrap(), &slot_a);
        assert_eq!(results[1].as_ref().unwrap(), &slot_b);
        assert_eq!(results[2].as_ref().unwrap(), &queued_c);
        assert_eq!(results[3].as_ref().unwrap(), &queued_d);
        assert_eq!(peak.load(Ordering::Acquire), 2);
        assert_eq!(active.load(Ordering::Acquire), 0);
        assert_eq!(gate.spawn_count(), 4);
        assert_eq!(gate.active_entries(), 0);
    }

    #[test]
    fn wait_until_free_wakes_on_release_cancellation_and_timeout() {
        let gate = PathLookupGate::new(Duration::from_millis(80));
        let path = PathBuf::from("/tmp/runner-wait-until-free-test");
        let alias = path.join(".");

        // Already free returns Cleared immediately without spawning a thread.
        assert_eq!(
            gate.wait_until_free(&alias, Instant::now() + Duration::from_secs(5), || false),
            PathClearWait::Cleared
        );
        assert_eq!(gate.spawn_count(), 0);

        let (entered, release) = gate.hold_path(&path);
        let err = gate
            .run(&path, |_| Ok(()))
            .expect_err("initial lookup must time out and mark path stuck");
        assert!(err.is_path_unavailable(), "{err}");
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(gate.spawn_count(), 1);
        assert_eq!(gate.active_entries(), 1);

        // TimedOut when path stays occupied past deadline without spawning a new thread.
        assert_eq!(
            gate.wait_until_free(&alias, Instant::now() + Duration::from_millis(60), || false),
            PathClearWait::TimedOut
        );
        assert_eq!(gate.spawn_count(), 1);

        // Cancelled promptly when stop flag flips while waiting.
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_for_wait = Arc::clone(&stop);
        let gate_for_cancel = gate.clone();
        let alias_for_cancel = alias.clone();
        let cancel_waiter = thread::spawn(move || {
            gate_for_cancel.wait_until_free(
                &alias_for_cancel,
                Instant::now() + Duration::from_secs(10),
                || stop_for_wait.load(Ordering::Acquire),
            )
        });
        stop.store(true, Ordering::Release);
        assert_eq!(cancel_waiter.join().unwrap(), PathClearWait::Cancelled);
        assert_eq!(gate.spawn_count(), 1);

        // Cleared immediately once the stuck lookup releases the path.
        let gate_for_release = gate.clone();
        let alias_for_release = alias.clone();
        let release_waiter = thread::spawn(move || {
            gate_for_release.wait_until_free(
                &alias_for_release,
                Instant::now() + Duration::from_secs(10),
                || false,
            )
        });
        release.send(()).unwrap();
        assert_eq!(release_waiter.join().unwrap(), PathClearWait::Cleared);
        assert_eq!(gate.spawn_count(), 1);
        assert_eq!(gate.active_entries(), 0);
    }
}
