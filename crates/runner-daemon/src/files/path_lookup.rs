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
fn run_with_test_context<T>(
    context: (
        Option<PathBuf>,
        Option<std::collections::BTreeMap<&'static str, std::ffi::OsString>>,
        Vec<PathBuf>,
    ),
    f: impl FnOnce() -> T,
) -> T {
    let (test_home, config_env, forbidden_prefixes) = context;
    let run_with_env = move || match config_env {
        Some(env) => crate::golden::with_config_env(env, f),
        None => f(),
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
}
