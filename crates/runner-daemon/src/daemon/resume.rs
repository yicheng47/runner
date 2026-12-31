use crate::session::manager::LaunchResumePermit;
use crate::{ops, repo, AppCore};
use runner_core::protocol::AutoResumeReport;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const AUTO_RESUME_STAGGER_MS: u64 = 300;
const MAX_CONCURRENT_LAUNCH_RESUMES: usize = 4;
const MAX_DETACHED_LAUNCH_RESUMES: usize = 16;
pub(crate) const LAUNCH_RESUME_STALL_TIMEOUT: Duration = Duration::from_secs(10);

struct ResumeOutcome {
    session_id: String,
    result: std::result::Result<(), String>,
}

#[derive(Default)]
struct ConsumerState {
    stopped: bool,
    next_run_id: u64,
    active_run: Option<u64>,
    completed: VecDeque<(u64, ResumeOutcome)>,
    detached: HashSet<(u64, u64)>,
    live_workers: usize,
    #[cfg(test)]
    saturation_waits: usize,
    #[cfg(test)]
    reap_published_skips: usize,
    #[cfg(test)]
    manual_expiry: bool,
    #[cfg(test)]
    expire_all: bool,
    #[cfg(test)]
    expired_sessions: HashSet<String>,
    #[cfg(test)]
    expiry_epoch: u64,
}

#[derive(Default)]
struct ResumeConsumerInner {
    state: Mutex<ConsumerState>,
    wake: Condvar,
}

impl ResumeConsumerInner {
    fn is_stopped(&self) -> bool {
        self.state.lock().unwrap().stopped
    }

    fn register_worker_start(&self) {
        let mut state = self.state.lock().unwrap();
        state.live_workers += 1;
    }

    fn cancel_unspawned_worker(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        state.live_workers = state.live_workers.saturating_sub(1);
        let stopped = state.stopped;
        self.wake.notify_all();
        stopped
    }

    fn finish_worker(&self, run_id: u64, task_id: u64, outcome: ResumeOutcome) {
        let mut state = self.state.lock().unwrap();
        let was_detached = state.detached.remove(&(run_id, task_id));
        state.live_workers = state.live_workers.saturating_sub(1);
        if !was_detached && state.active_run == Some(run_id) {
            state.completed.push_back((task_id, outcome));
        }
        self.wake.notify_all();
    }

    fn finish_stopped_worker(&self, run_id: u64, task_id: u64) {
        let mut state = self.state.lock().unwrap();
        state.detached.remove(&(run_id, task_id));
        state.live_workers = state.live_workers.saturating_sub(1);
        self.wake.notify_all();
    }
}

#[derive(Default)]
pub struct ResumeConsumer {
    inner: Arc<ResumeConsumerInner>,
}

impl ResumeConsumer {
    /// Prevent any further launch-resume claims without waiting on workers
    /// that may be blocked in slow or wedged filesystem I/O.
    pub fn stop(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.stopped = true;
        self.inner.wake.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.is_stopped()
    }

    #[cfg(test)]
    pub(crate) fn with_manual_expiry() -> Self {
        let consumer = Self::default();
        consumer.inner.state.lock().unwrap().manual_expiry = true;
        consumer
    }

    #[cfg(test)]
    pub(crate) fn expire_session(&self, session_id: &str) {
        let mut state = self.inner.state.lock().unwrap();
        state.expired_sessions.insert(session_id.to_owned());
        state.expiry_epoch = state.expiry_epoch.wrapping_add(1);
        self.inner.wake.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn expire_all_active(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.expire_all = true;
        state.expiry_epoch = state.expiry_epoch.wrapping_add(1);
        self.inner.wake.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn wait_for_workers(&self, timeout: Duration) -> bool {
        let state = self.inner.state.lock().unwrap();
        let (state, _) = self
            .inner
            .wake
            .wait_timeout_while(state, timeout, |s| s.live_workers > 0)
            .unwrap();
        state.live_workers == 0
    }

    #[cfg(test)]
    fn wait_for_saturation(&self, timeout: Duration) -> bool {
        let state = self.inner.state.lock().unwrap();
        let (state, _) = self
            .inner
            .wake
            .wait_timeout_while(state, timeout, |s| s.saturation_waits == 0)
            .unwrap();
        state.saturation_waits > 0
    }

    #[cfg(test)]
    fn wait_for_published_skip(&self, timeout: Duration) -> bool {
        let state = self.inner.state.lock().unwrap();
        let (state, _) = self
            .inner
            .wake
            .wait_timeout_while(state, timeout, |s| s.reap_published_skips == 0)
            .unwrap();
        state.reap_published_skips > 0
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LaunchResumeConfig {
    pub(crate) max_concurrency: usize,
    pub(crate) max_detached: usize,
    pub(crate) stagger: Duration,
    pub(crate) stall_timeout: Duration,
}

impl Default for LaunchResumeConfig {
    fn default() -> Self {
        Self {
            max_concurrency: MAX_CONCURRENT_LAUNCH_RESUMES,
            max_detached: MAX_DETACHED_LAUNCH_RESUMES,
            stagger: Duration::from_millis(AUTO_RESUME_STAGGER_MS),
            stall_timeout: LAUNCH_RESUME_STALL_TIMEOUT,
        }
    }
}

struct ActiveTask {
    claim_index: usize,
    session_id: String,
    deadline: Instant,
    permit: LaunchResumePermit,
}

struct ActiveRunGuard {
    inner: Arc<ResumeConsumerInner>,
    run_id: u64,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock().unwrap();
        if state.active_run == Some(self.run_id) {
            state.active_run = None;
            state.completed.clear();
        }
    }
}

struct WorkerSlotGuard {
    inner: Arc<ResumeConsumerInner>,
    run_id: u64,
    task_id: u64,
    session_id: String,
    permit: LaunchResumePermit,
    settle_claim: Arc<dyn Fn(&str) + Send + Sync>,
    reported: bool,
}

impl WorkerSlotGuard {
    fn finish(mut self, result: std::result::Result<(), String>) {
        self.reported = true;
        let session_id = std::mem::take(&mut self.session_id);
        self.inner.finish_worker(
            self.run_id,
            self.task_id,
            ResumeOutcome { session_id, result },
        );
    }

    fn finish_stopped(mut self) {
        self.reported = true;
        self.inner.finish_stopped_worker(self.run_id, self.task_id);
    }
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        if !self.reported {
            let session_id = std::mem::take(&mut self.session_id);
            let _ = self.permit.try_revoke();
            if !self.inner.is_stopped() {
                (self.settle_claim)(&session_id);
            }
            self.inner.finish_worker(
                self.run_id,
                self.task_id,
                ResumeOutcome {
                    session_id,
                    result: Err("launch resume worker panicked".into()),
                },
            );
        }
    }
}

fn spawn_launch_resume_thread(job: Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("launch-resume".into())
        .spawn(job)
        .map(drop)
}

pub fn consume_resume_on_launch(
    core: &AppCore,
    enabled: bool,
    dims_for: impl Fn(&str) -> Option<(u16, u16)>,
) -> crate::error::Result<AutoResumeReport> {
    consume_resume_on_launch_until(core, enabled, dims_for, &ResumeConsumer::default())
}

pub fn consume_resume_on_launch_until(
    core: &AppCore,
    enabled: bool,
    dims_for: impl Fn(&str) -> Option<(u16, u16)>,
    consumer: &ResumeConsumer,
) -> crate::error::Result<AutoResumeReport> {
    consume_resume_on_launch_with_config(
        core,
        enabled,
        dims_for,
        consumer,
        LaunchResumeConfig::default(),
    )
}

pub(crate) fn consume_resume_on_launch_with_config(
    core: &AppCore,
    enabled: bool,
    dims_for: impl Fn(&str) -> Option<(u16, u16)>,
    consumer: &ResumeConsumer,
    config: LaunchResumeConfig,
) -> crate::error::Result<AutoResumeReport> {
    if consumer.is_stopped() {
        return Ok(AutoResumeReport::default());
    }
    let drawer_session_ids: HashSet<String> = {
        let conn = core.db.get().map_err(|error| {
            crate::error::Error::msg(format!("get launch-resume connection: {error}"))
        })?;
        repo::node::list(&conn)
            .map_err(|error| {
                crate::error::Error::msg(format!("list launch-resume node layouts: {error}"))
            })?
            .into_iter()
            .filter(|row| row.node_type == repo::node::NodeType::Mission)
            .flat_map(|row| repo::node::drawer_session_ids(&row))
            .collect()
    };
    #[cfg(windows)]
    let failed_wsl_preboots: Arc<std::collections::HashMap<(String, Option<String>), String>> = {
        let mut failed = std::collections::HashMap::new();
        if enabled && !consumer.is_stopped() {
            // Warm the pinned login outside the individual worker's 10 s deadline.
            let targets = {
                let conn = core.db.get()?;
                repo::session::pending_wsl_resumes(&conn, &drawer_session_ids)?
            };
            for (distro, user) in targets {
                if consumer.is_stopped() {
                    break;
                }
                if let Err(error) =
                    core.wsl
                        .ensure_distro_ready(&distro, user.as_deref(), Some(&core.db))
                {
                    let msg = error.to_string();
                    log::warn!("launch-resume WSL2 pre-boot failed for `{distro}`: {msg}");
                    failed.insert((distro.to_ascii_lowercase(), user), msg);
                }
            }
        }
        Arc::new(failed)
    };
    let resume_core = core.clone();
    let settle_core = core.clone();
    consume_launch_claims_concurrent_until(
        enabled,
        || {
            let conn = core.db.get().map_err(|error| {
                crate::error::Error::msg(format!("get launch-resume connection: {error}"))
            })?;
            repo::session::clear_chat_resume_on_launch(&conn).map_err(|error| {
                crate::error::Error::msg(format!("clear chat launch-resume claims: {error}"))
            })?;
            Ok(())
        },
        || {
            let mut conn = core.db.get().map_err(|error| {
                crate::error::Error::msg(format!("get launch-resume connection: {error}"))
            })?;
            repo::session::take_resume_on_launch_excluding(&mut conn, &drawer_session_ids).map_err(
                |error| crate::error::Error::msg(format!("take launch-resume claim: {error}")),
            )
        },
        dims_for,
        Arc::new(move |session_id, dims, permit, deadline| {
            #[cfg(windows)]
            if !failed_wsl_preboots.is_empty()
                && let Ok(conn) = resume_core.db.get()
                && let Ok(Some(row)) = repo::session::get_row(&conn, &session_id)
                && let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, user } =
                    row.execution_target()
            {
                let key = (distro.to_ascii_lowercase(), Some(user));
                if let Some(reason) = failed_wsl_preboots.get(&key) {
                    return Err(reason.clone());
                }
            }
            ops::session::session_resume_on_launch_with_permit_and_worker_deadline(
                &resume_core,
                &session_id,
                dims.map(|size| size.0),
                dims.map(|size| size.1),
                Some(&permit),
                deadline,
            )
            .map(drop)
            .map_err(|error| error.to_string())
        }),
        Arc::new(move |session_id| {
            ops::session::settle_launch_resume_claim(&settle_core, session_id, false);
        }),
        spawn_launch_resume_thread,
        consumer,
        config,
    )
}

pub fn consume_launch_claims(
    enabled: bool,
    mut clear: impl FnMut() -> crate::error::Result<()>,
    mut take: impl FnMut() -> crate::error::Result<Option<repo::session::ResumeOnLaunchClaim>>,
    mut resume: impl FnMut(&str) -> std::result::Result<(), String>,
    mut wait: impl FnMut(),
) -> crate::error::Result<AutoResumeReport> {
    if !enabled {
        clear()?;
    }

    let mut report = AutoResumeReport::default();
    let mut attempted_chat = false;
    while let Some(claim) = take()? {
        if attempted_chat && !claim.shell {
            wait();
        }
        attempted_chat |= !claim.shell;
        match resume(&claim.session_id) {
            Ok(()) => report.resumed.push(claim.session_id),
            Err(error) => report.errors.push(format!("{}: {error}", claim.session_id)),
        }
    }
    Ok(report)
}

fn drain_completed(
    state: &mut ConsumerState,
    active: &mut HashMap<u64, ActiveTask>,
    outcomes: &mut Vec<(usize, ResumeOutcome)>,
) {
    while let Some((task_id, outcome)) = state.completed.pop_front() {
        if let Some(task) = active.remove(&task_id) {
            outcomes.push((task.claim_index, outcome));
        }
    }
}

fn task_is_expired(state: &ConsumerState, task: &ActiveTask, now: Instant) -> bool {
    #[cfg(test)]
    if state.manual_expiry {
        return state.expire_all || state.expired_sessions.contains(&task.session_id);
    }
    #[cfg(not(test))]
    let _ = state;
    now >= task.deadline
}

fn next_expiry_deadline(
    state: &ConsumerState,
    active: &HashMap<u64, ActiveTask>,
    now: Instant,
) -> Option<Instant> {
    #[cfg(test)]
    if state.manual_expiry {
        return None;
    }
    #[cfg(not(test))]
    let _ = state;
    active
        .values()
        .filter(|task| !task.permit.is_published())
        .map(|task| task.deadline)
        .filter(|&deadline| deadline > now)
        .min()
}

fn current_expiry_epoch(state: &ConsumerState) -> u64 {
    #[cfg(test)]
    {
        state.expiry_epoch
    }
    #[cfg(not(test))]
    {
        let _ = state;
        0
    }
}

fn reap_stalled(
    state: &mut ConsumerState,
    run_id: u64,
    active: &mut HashMap<u64, ActiveTask>,
    outcomes: &mut Vec<(usize, ResumeOutcome)>,
    max_detached: usize,
    stall_timeout: Duration,
    now: Instant,
) -> Vec<String> {
    let mut expired: Vec<u64> = active
        .iter()
        .filter(|(_, task)| task_is_expired(state, task, now))
        .map(|(&id, _)| id)
        .collect();
    expired.sort_unstable();
    let mut revoked_sessions = Vec::new();
    for task_id in expired {
        if active
            .get(&task_id)
            .is_some_and(|task| task.permit.is_published())
        {
            #[cfg(test)]
            {
                state.reap_published_skips += 1;
            }
            continue;
        }
        if state.detached.len() >= max_detached {
            break;
        }
        if active
            .get(&task_id)
            .is_some_and(|task| !task.permit.try_revoke())
        {
            #[cfg(test)]
            {
                state.reap_published_skips += 1;
            }
            continue;
        }
        if let Some(task) = active.remove(&task_id) {
            state.detached.insert((run_id, task_id));
            let message = format!(
                "launch resume timed out after {}ms",
                stall_timeout.as_millis()
            );
            log::warn!(
                "launch-resume for session {} timed out after {:?}; continuing without waiting",
                task.session_id,
                stall_timeout,
            );
            revoked_sessions.push(task.session_id.clone());
            outcomes.push((
                task.claim_index,
                ResumeOutcome {
                    session_id: task.session_id,
                    result: Err(message),
                },
            ));
        }
    }
    revoked_sessions
}

type LaunchResumeWorkerFn<D> = Arc<
    dyn Fn(String, D, LaunchResumePermit, Instant) -> std::result::Result<(), String> + Send + Sync,
>;

#[allow(clippy::too_many_arguments)]
fn consume_launch_claims_concurrent_until<D: Send + 'static>(
    enabled: bool,
    mut clear: impl FnMut() -> crate::error::Result<()>,
    mut take: impl FnMut() -> crate::error::Result<Option<repo::session::ResumeOnLaunchClaim>>,
    mut prepare: impl FnMut(&str) -> D,
    resume: LaunchResumeWorkerFn<D>,
    settle_claim: Arc<dyn Fn(&str) + Send + Sync>,
    mut spawn_worker: impl FnMut(Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>,
    consumer: &ResumeConsumer,
    config: LaunchResumeConfig,
) -> crate::error::Result<AutoResumeReport> {
    let run_id = {
        let mut state = consumer.inner.state.lock().unwrap();
        state.next_run_id = state.next_run_id.wrapping_add(1);
        let id = state.next_run_id;
        state.active_run = Some(id);
        state.completed.clear();
        id
    };
    let _run_guard = ActiveRunGuard {
        inner: Arc::clone(&consumer.inner),
        run_id,
    };

    if !enabled {
        let state = consumer.inner.state.lock().unwrap();
        if state.stopped {
            return Ok(AutoResumeReport::default());
        }
        clear()?;
    }

    let max_concurrency = config.max_concurrency.max(1);
    let mut active: HashMap<u64, ActiveTask> = HashMap::new();
    let mut outcomes: Vec<(usize, ResumeOutcome)> = Vec::new();
    let mut next_task_id: u64 = 0;
    let mut next_claim_index: usize = 0;
    let mut last_chat_dispatch: Option<Instant> = None;
    let mut logged_saturation = false;

    loop {
        {
            let mut state = consumer.inner.state.lock().unwrap();
            loop {
                drain_completed(&mut state, &mut active, &mut outcomes);
                let now = Instant::now();
                #[cfg(test)]
                let prev_published_skips = state.reap_published_skips;
                let revoked = reap_stalled(
                    &mut state,
                    run_id,
                    &mut active,
                    &mut outcomes,
                    config.max_detached,
                    config.stall_timeout,
                    now,
                );
                #[cfg(test)]
                if state.reap_published_skips > prev_published_skips {
                    consumer.inner.wake.notify_all();
                }
                if !revoked.is_empty() {
                    let stopped = state.stopped;
                    drop(state);
                    if !stopped {
                        for session_id in &revoked {
                            settle_claim(session_id);
                        }
                    }
                    state = consumer.inner.state.lock().unwrap();
                    continue;
                }
                if state.stopped || active.len() < max_concurrency {
                    logged_saturation = false;
                    break;
                }
                let seen_expiry_epoch = current_expiry_epoch(&state);
                let has_expired_pending = active
                    .values()
                    .any(|task| !task.permit.is_published() && task_is_expired(&state, task, now));
                let next_deadline = next_expiry_deadline(&state, &active, now);
                state = if has_expired_pending {
                    #[cfg(test)]
                    {
                        state.saturation_waits += 1;
                        consumer.inner.wake.notify_all();
                    }
                    if !logged_saturation {
                        log::warn!(
                            "launch-resume detached worker limit ({}) reached with {} stalled tasks; waiting for capacity",
                            config.max_detached,
                            active.len()
                        );
                        logged_saturation = true;
                    }
                    match next_deadline {
                        Some(deadline) => {
                            let wait = deadline.saturating_duration_since(now);
                            consumer
                                .inner
                                .wake
                                .wait_timeout_while(state, wait, |s| {
                                    !s.stopped
                                        && s.completed.is_empty()
                                        && s.detached.len() >= config.max_detached
                                        && current_expiry_epoch(s) == seen_expiry_epoch
                                })
                                .unwrap()
                                .0
                        }
                        None => consumer
                            .inner
                            .wake
                            .wait_while(state, |s| {
                                !s.stopped
                                    && s.completed.is_empty()
                                    && s.detached.len() >= config.max_detached
                                    && current_expiry_epoch(s) == seen_expiry_epoch
                            })
                            .unwrap(),
                    }
                } else if let Some(deadline) = next_deadline {
                    let wait = deadline.saturating_duration_since(now);
                    consumer
                        .inner
                        .wake
                        .wait_timeout_while(state, wait, |s| {
                            !s.stopped
                                && s.completed.is_empty()
                                && current_expiry_epoch(s) == seen_expiry_epoch
                        })
                        .unwrap()
                        .0
                } else {
                    consumer
                        .inner
                        .wake
                        .wait_while(state, |s| {
                            !s.stopped
                                && s.completed.is_empty()
                                && current_expiry_epoch(s) == seen_expiry_epoch
                        })
                        .unwrap()
                };
            }
            if state.stopped {
                break;
            }
        }

        // Hold the consumer state lock only around the short DB claim query so
        // `stop()` serializes with `take()` without ever blocking on `resume()`.
        let claim = {
            let state = consumer.inner.state.lock().unwrap();
            if state.stopped {
                break;
            }
            take()?
        };
        let Some(claim) = claim else {
            break;
        };

        if !claim.shell {
            if let Some(last) = last_chat_dispatch {
                if !config.stagger.is_zero() {
                    let target = last + config.stagger;
                    let mut state = consumer.inner.state.lock().unwrap();
                    loop {
                        drain_completed(&mut state, &mut active, &mut outcomes);
                        if state.stopped {
                            break;
                        }
                        let now = Instant::now();
                        if now >= target {
                            break;
                        }
                        let wait = target.saturating_duration_since(now);
                        let (next_state, _) =
                            consumer.inner.wake.wait_timeout(state, wait).unwrap();
                        state = next_state;
                    }
                    if state.stopped {
                        break;
                    }
                }
            }
            last_chat_dispatch = Some(Instant::now());
        }

        let prepared = prepare(&claim.session_id);
        if consumer.is_stopped() {
            break;
        }

        let claim_index = next_claim_index;
        next_claim_index += 1;
        let task_id = next_task_id;
        next_task_id += 1;
        let session_id = claim.session_id;
        let deadline = Instant::now() + config.stall_timeout;
        let permit = LaunchResumePermit::new();
        let worker_inner = Arc::clone(&consumer.inner);
        let worker_resume = Arc::clone(&resume);
        let worker_settle = Arc::clone(&settle_claim);
        let worker_session_id = session_id.clone();
        let worker_permit = permit.clone();

        consumer.inner.register_worker_start();
        match spawn_worker(Box::new(move || {
            let guard = WorkerSlotGuard {
                inner: worker_inner,
                run_id,
                task_id,
                session_id: worker_session_id.clone(),
                permit: worker_permit.clone(),
                settle_claim: worker_settle,
                reported: false,
            };
            if guard.inner.is_stopped() {
                guard.finish_stopped();
                return;
            }
            let result = worker_resume(worker_session_id, prepared, worker_permit, deadline);
            guard.finish(result);
        })) {
            Ok(()) => {
                active.insert(
                    task_id,
                    ActiveTask {
                        claim_index,
                        session_id,
                        deadline,
                        permit,
                    },
                );
            }
            Err(error) => {
                let stopped = consumer.inner.cancel_unspawned_worker();
                let _ = permit.try_revoke();
                if !stopped {
                    settle_claim(&session_id);
                }
                outcomes.push((
                    claim_index,
                    ResumeOutcome {
                        session_id,
                        result: Err(format!("spawn launch-resume worker: {error}")),
                    },
                ));
            }
        }
    }

    {
        let mut state = consumer.inner.state.lock().unwrap();
        loop {
            drain_completed(&mut state, &mut active, &mut outcomes);
            let now = Instant::now();
            #[cfg(test)]
            let prev_published_skips = state.reap_published_skips;
            // No new worker threads will be spawned while draining, so every
            // expired unpublished task can be revoked and detached promptly.
            let revoked = reap_stalled(
                &mut state,
                run_id,
                &mut active,
                &mut outcomes,
                usize::MAX,
                config.stall_timeout,
                now,
            );
            #[cfg(test)]
            if state.reap_published_skips > prev_published_skips {
                consumer.inner.wake.notify_all();
            }
            if !revoked.is_empty() {
                let stopped = state.stopped;
                drop(state);
                if !stopped {
                    for session_id in &revoked {
                        settle_claim(session_id);
                    }
                }
                state = consumer.inner.state.lock().unwrap();
                continue;
            }
            if state.stopped || active.is_empty() {
                break;
            }
            let seen_expiry_epoch = current_expiry_epoch(&state);
            let next_deadline = next_expiry_deadline(&state, &active, now);
            state = match next_deadline {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(now);
                    consumer
                        .inner
                        .wake
                        .wait_timeout_while(state, wait, |s| {
                            !s.stopped
                                && s.completed.is_empty()
                                && current_expiry_epoch(s) == seen_expiry_epoch
                        })
                        .unwrap()
                        .0
                }
                None => consumer
                    .inner
                    .wake
                    .wait_while(state, |s| {
                        !s.stopped
                            && s.completed.is_empty()
                            && current_expiry_epoch(s) == seen_expiry_epoch
                    })
                    .unwrap(),
            };
        }
    }

    outcomes.sort_by_key(|(claim_index, _)| *claim_index);
    let mut report = AutoResumeReport::default();
    for (_, outcome) in outcomes {
        match outcome.result {
            Ok(()) => report.resumed.push(outcome.session_id),
            Err(error) => report
                .errors
                .push(format!("{}: {error}", outcome.session_id)),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;

    fn claim(id: &str, shell: bool) -> repo::session::ResumeOnLaunchClaim {
        repo::session::ResumeOnLaunchClaim {
            session_id: id.into(),
            shell,
        }
    }

    #[test]
    fn stop_returns_immediately_while_worker_is_wedged_and_prevents_further_takes() {
        let consumer = Arc::new(ResumeConsumer::default());
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let takes = Arc::new(AtomicUsize::new(0));
        let settled = Arc::new(Mutex::new(Vec::new()));
        let worker_takes = Arc::clone(&takes);
        let worker_settled = Arc::clone(&settled);
        let worker_consumer = Arc::clone(&consumer);

        let dispatcher = std::thread::spawn(move || {
            consume_launch_claims_concurrent_until(
                true,
                || Ok(()),
                || {
                    let count = worker_takes.fetch_add(1, Ordering::AcqRel);
                    if count == 0 {
                        Ok(Some(claim("wedged", false)))
                    } else {
                        Ok(Some(claim("later", false)))
                    }
                },
                |_| (),
                Arc::new(move |id, _, _, _| {
                    if id == "wedged" {
                        let _ = entered_tx.send(());
                        let _ = release_rx.lock().unwrap().recv();
                    }
                    Ok(())
                }),
                Arc::new(move |id| worker_settled.lock().unwrap().push(id.to_owned())),
                spawn_launch_resume_thread,
                &worker_consumer,
                LaunchResumeConfig {
                    max_concurrency: 1,
                    max_detached: 4,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(30),
                },
            )
            .unwrap()
        });

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        consumer.stop();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "stop() must not wait on a wedged resume worker"
        );

        let report = dispatcher.join().unwrap();
        assert!(report.resumed.is_empty());
        assert_eq!(takes.load(Ordering::Acquire), 1);
        assert!(settled.lock().unwrap().is_empty());

        release_tx.send(()).unwrap();
        assert!(consumer.wait_for_workers(Duration::from_secs(2)));
        assert!(settled.lock().unwrap().is_empty());
    }

    #[test]
    fn stalled_worker_revokes_publish_settles_claim_and_does_not_block_healthy_sessions() {
        let consumer = Arc::new(ResumeConsumer::with_manual_expiry());
        let (stalled_entered_tx, stalled_entered_rx) = mpsc::channel();
        let (stalled_release_tx, stalled_release_rx) = mpsc::channel();
        let stalled_release_rx = Arc::new(Mutex::new(stalled_release_rx));
        let (healthy_done_tx, healthy_done_rx) = mpsc::channel();
        let late_publish_succeeded = Arc::new(AtomicBool::new(true));
        let worker_late_publish = Arc::clone(&late_publish_succeeded);
        let settled = Arc::new(Mutex::new(Vec::new()));
        let worker_settled = Arc::clone(&settled);

        let claims = Mutex::new(VecDeque::from([
            claim("stalled", false),
            claim("healthy-chat", false),
            claim("healthy-shell", true),
        ]));
        let worker_consumer = Arc::clone(&consumer);

        let dispatcher = std::thread::spawn(move || {
            consume_launch_claims_concurrent_until(
                true,
                || Ok(()),
                || Ok(claims.lock().unwrap().pop_front()),
                |_| (),
                Arc::new(move |id, _, permit, _| {
                    if id == "stalled" {
                        let _ = stalled_entered_tx.send(());
                        let _ = stalled_release_rx.lock().unwrap().recv();
                        worker_late_publish.store(permit.try_publish(), Ordering::Release);
                        Err("launch resume timed out".into())
                    } else {
                        assert!(permit.try_publish());
                        let _ = healthy_done_tx.send(id);
                        Ok(())
                    }
                }),
                Arc::new(move |id| worker_settled.lock().unwrap().push(id.to_owned())),
                spawn_launch_resume_thread,
                &worker_consumer,
                LaunchResumeConfig {
                    max_concurrency: 4,
                    max_detached: 4,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(30),
                },
            )
            .unwrap()
        });

        stalled_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let mut completed_healthy = vec![
            healthy_done_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            healthy_done_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
        ];
        completed_healthy.sort();
        assert_eq!(completed_healthy, ["healthy-chat", "healthy-shell"]);

        consumer.expire_session("stalled");

        let report = dispatcher.join().unwrap();
        assert_eq!(report.resumed, ["healthy-chat", "healthy-shell"]);
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("stalled"));
        assert!(report.errors[0].contains("timed out"));
        assert_eq!(*settled.lock().unwrap(), vec!["stalled"]);

        stalled_release_tx.send(()).unwrap();
        assert!(consumer.wait_for_workers(Duration::from_secs(5)));
        assert!(
            !late_publish_succeeded.load(Ordering::Acquire),
            "revoked worker must not be able to publish after timeout"
        );
    }

    #[test]
    fn published_worker_at_deadline_is_not_falsely_timed_out() {
        let consumer = Arc::new(ResumeConsumer::with_manual_expiry());
        let (published_tx, published_rx) = mpsc::channel();
        let (finish_tx, finish_rx) = mpsc::channel();
        let finish_rx = Arc::new(Mutex::new(finish_rx));
        let (stalled_tx, stalled_rx) = mpsc::channel();
        let (stalled_release_tx, stalled_release_rx) = mpsc::channel();
        let stalled_release_rx = Arc::new(Mutex::new(stalled_release_rx));
        let settled = Arc::new(Mutex::new(Vec::new()));
        let worker_settled = Arc::clone(&settled);
        let claims = Mutex::new(VecDeque::from([
            claim("just-published", false),
            claim("stalled-other", false),
        ]));
        let worker_consumer = Arc::clone(&consumer);

        let dispatcher = std::thread::spawn(move || {
            consume_launch_claims_concurrent_until(
                true,
                || Ok(()),
                || Ok(claims.lock().unwrap().pop_front()),
                |_| (),
                Arc::new(move |id, _, permit, _| {
                    if id == "just-published" {
                        assert!(permit.try_publish());
                        let _ = published_tx.send(());
                        let _ = finish_rx.lock().unwrap().recv();
                        Ok(())
                    } else {
                        let _ = stalled_tx.send(());
                        let _ = stalled_release_rx.lock().unwrap().recv();
                        assert!(!permit.try_publish());
                        Err("launch resume timed out".into())
                    }
                }),
                Arc::new(move |id| worker_settled.lock().unwrap().push(id.to_owned())),
                spawn_launch_resume_thread,
                &worker_consumer,
                LaunchResumeConfig {
                    max_concurrency: 2,
                    max_detached: 2,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(30),
                },
            )
            .unwrap()
        });

        published_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        stalled_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Trigger expiry only after both workers are in place: `reap_stalled`
        // must revoke `stalled-other` while skipping the already-PUBLISHED
        // `just-published` task.
        consumer.expire_all_active();
        assert!(
            consumer.wait_for_published_skip(Duration::from_secs(5)),
            "dispatcher must pass expiry without revoking a PUBLISHED permit"
        );
        finish_tx.send(()).unwrap();

        let report = dispatcher.join().unwrap();
        assert_eq!(report.resumed, ["just-published"]);
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("stalled-other"));
        assert_eq!(*settled.lock().unwrap(), vec!["stalled-other"]);

        stalled_release_tx.send(()).unwrap();
        assert!(consumer.wait_for_workers(Duration::from_secs(5)));
    }

    #[test]
    fn stagger_wakes_immediately_on_stop_without_dispatching_next_chat() {
        let consumer = Arc::new(ResumeConsumer::default());
        let (first_batch_tx, first_batch_rx) = mpsc::channel();
        let (second_taken_tx, second_taken_rx) = mpsc::channel();
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let worker_dispatched = Arc::clone(&dispatched);
        let settled = Arc::new(Mutex::new(Vec::new()));
        let worker_settled = Arc::clone(&settled);
        let claims = Mutex::new(VecDeque::from([
            claim("chat-1", false),
            claim("shell-1", true),
            claim("chat-2", false),
            claim("chat-3", false),
        ]));
        let worker_consumer = Arc::clone(&consumer);

        let dispatcher = std::thread::spawn(move || {
            consume_launch_claims_concurrent_until(
                true,
                || Ok(()),
                || {
                    let next = claims.lock().unwrap().pop_front();
                    if next.as_ref().is_some_and(|c| c.session_id == "chat-2") {
                        let _ = second_taken_tx.send(());
                    }
                    Ok(next)
                },
                |_| (),
                Arc::new(move |id, _, permit, _| {
                    assert!(permit.try_publish());
                    worker_dispatched.lock().unwrap().push(id.clone());
                    let _ = first_batch_tx.send(id);
                    Ok(())
                }),
                Arc::new(move |id| worker_settled.lock().unwrap().push(id.to_owned())),
                spawn_launch_resume_thread,
                &worker_consumer,
                LaunchResumeConfig {
                    max_concurrency: 4,
                    max_detached: 4,
                    stagger: Duration::from_secs(10),
                    stall_timeout: Duration::from_secs(10),
                },
            )
            .unwrap()
        });

        let mut first_batch = vec![
            first_batch_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first_batch_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        ];
        first_batch.sort();
        assert_eq!(first_batch, ["chat-1", "shell-1"]);
        second_taken_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        let started = Instant::now();
        consumer.stop();
        let report = dispatcher.join().unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "stop() must wake stagger wait immediately"
        );
        assert!(consumer.wait_for_workers(Duration::from_secs(2)));
        let ran = dispatched.lock().unwrap().clone();
        assert!(ran.contains(&"chat-1".to_string()));
        assert!(ran.contains(&"shell-1".to_string()));
        assert!(!ran.contains(&"chat-2".to_string()));
        assert!(!ran.contains(&"chat-3".to_string()));
        assert!(!report.resumed.contains(&"chat-2".to_string()));
        assert!(settled.lock().unwrap().is_empty());
    }

    #[test]
    fn bounded_concurrency_limits_in_flight_and_reclaims_stalled_slots() {
        let consumer = Arc::new(ResumeConsumer::with_manual_expiry());
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak_in_flight = Arc::new(AtomicUsize::new(0));
        let worker_in_flight = Arc::clone(&in_flight);
        let worker_peak = Arc::clone(&peak_in_flight);

        let claims = Mutex::new(VecDeque::from([
            claim("stalled-1", false),
            claim("stalled-2", false),
            claim("healthy-3", false),
        ]));
        let worker_consumer = Arc::clone(&consumer);

        let dispatcher = std::thread::spawn(move || {
            consume_launch_claims_concurrent_until(
                true,
                || Ok(()),
                || Ok(claims.lock().unwrap().pop_front()),
                |_| (),
                Arc::new(move |id, _, permit, _| {
                    if id.starts_with("stalled-") {
                        let current = worker_in_flight.fetch_add(1, Ordering::AcqRel) + 1;
                        worker_peak.fetch_max(current, Ordering::AcqRel);
                        let _ = entered_tx.send(id);
                        let _ = release_rx.lock().unwrap().recv();
                        worker_in_flight.fetch_sub(1, Ordering::AcqRel);
                        assert!(!permit.try_publish());
                        Err("launch resume timed out".into())
                    } else {
                        assert!(permit.try_publish());
                        Ok(())
                    }
                }),
                Arc::new(|_| {}),
                spawn_launch_resume_thread,
                &worker_consumer,
                LaunchResumeConfig {
                    max_concurrency: 2,
                    max_detached: 4,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(30),
                },
            )
            .unwrap()
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(peak_in_flight.load(Ordering::Acquire), 2);
        consumer.expire_session("stalled-1");
        consumer.expire_session("stalled-2");

        let report = dispatcher.join().unwrap();
        assert_eq!(report.resumed, ["healthy-3"]);
        assert_eq!(report.errors.len(), 2);
        assert!(report.errors[0].contains("stalled-1"));
        assert!(report.errors[1].contains("stalled-2"));

        release_tx.send(()).unwrap();
        release_tx.send(()).unwrap();
        assert!(consumer.wait_for_workers(Duration::from_secs(5)));
    }

    #[test]
    fn saturation_waits_for_capacity_and_resumes_queued_healthy_session_when_worker_returns() {
        let consumer = Arc::new(ResumeConsumer::with_manual_expiry());
        let (entered1_tx, entered1_rx) = mpsc::channel();
        let (release1_tx, release1_rx) = mpsc::channel();
        let release1_rx = Arc::new(Mutex::new(release1_rx));
        let (entered2_tx, entered2_rx) = mpsc::channel();
        let (release2_tx, release2_rx) = mpsc::channel();
        let release2_rx = Arc::new(Mutex::new(release2_rx));
        let (healthy_tx, healthy_rx) = mpsc::channel();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak_in_flight = Arc::new(AtomicUsize::new(0));
        let settled = Arc::new(Mutex::new(Vec::new()));
        let worker_in_flight = Arc::clone(&in_flight);
        let worker_peak = Arc::clone(&peak_in_flight);
        let worker_settled = Arc::clone(&settled);

        let claims = Mutex::new(VecDeque::from([
            claim("stalled-1", false),
            claim("stalled-2", false),
            claim("healthy-3", false),
        ]));
        let worker_consumer = Arc::clone(&consumer);

        let dispatcher = std::thread::spawn(move || {
            consume_launch_claims_concurrent_until(
                true,
                || Ok(()),
                || Ok(claims.lock().unwrap().pop_front()),
                |_| (),
                Arc::new(move |id, _, permit, _| {
                    let current = worker_in_flight.fetch_add(1, Ordering::AcqRel) + 1;
                    worker_peak.fetch_max(current, Ordering::AcqRel);
                    let result = match id.as_str() {
                        "stalled-1" => {
                            let _ = entered1_tx.send(());
                            let _ = release1_rx.lock().unwrap().recv();
                            assert!(!permit.try_publish());
                            Err("launch resume timed out".into())
                        }
                        "stalled-2" => {
                            let _ = entered2_tx.send(());
                            let _ = release2_rx.lock().unwrap().recv();
                            assert!(!permit.try_publish());
                            Err("launch resume timed out".into())
                        }
                        "healthy-3" => {
                            assert!(permit.try_publish());
                            let _ = healthy_tx.send(());
                            Ok(())
                        }
                        other => panic!("unexpected session {other}"),
                    };
                    worker_in_flight.fetch_sub(1, Ordering::AcqRel);
                    result
                }),
                Arc::new(move |id| worker_settled.lock().unwrap().push(id.to_owned())),
                spawn_launch_resume_thread,
                &worker_consumer,
                LaunchResumeConfig {
                    max_concurrency: 1,
                    max_detached: 1,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(30),
                },
            )
            .unwrap()
        });

        // Expire stalled-1 after entry so it detaches, then expire stalled-2
        // after entry so the dispatcher enters saturation wait at
        // max_concurrency (1) + max_detached (1) = 2 workers.
        entered1_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        consumer.expire_session("stalled-1");
        entered2_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        consumer.expire_session("stalled-2");
        assert!(
            consumer.wait_for_saturation(Duration::from_secs(5)),
            "dispatcher must enter saturation wait while active + detached are full"
        );
        assert!(
            healthy_rx.try_recv().is_err(),
            "healthy-3 must stay queued while saturated"
        );
        assert_eq!(peak_in_flight.load(Ordering::Acquire), 2);

        // Releasing the detached worker frees a detached slot so stalled-2 can
        // detach and healthy-3 resumes instead of staying PENDING forever.
        release1_tx.send(()).unwrap();
        healthy_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("healthy-3 must resume once saturated capacity returns");

        let report = dispatcher.join().unwrap();
        assert_eq!(report.resumed, ["healthy-3"]);
        assert_eq!(report.errors.len(), 2);
        assert!(report.errors[0].contains("stalled-1"));
        assert!(report.errors[1].contains("stalled-2"));
        assert_eq!(peak_in_flight.load(Ordering::Acquire), 2);
        assert_eq!(*settled.lock().unwrap(), vec!["stalled-1", "stalled-2"]);

        release2_tx.send(()).unwrap();
        assert!(consumer.wait_for_workers(Duration::from_secs(5)));
    }

    #[test]
    fn wall_clock_stall_timeout_expires_stalled_worker() {
        let consumer = Arc::new(ResumeConsumer::default());
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let settled = Arc::new(Mutex::new(Vec::new()));
        let worker_settled = Arc::clone(&settled);
        let claims = Mutex::new(VecDeque::from([claim("stalled", false)]));
        let worker_consumer = Arc::clone(&consumer);

        let dispatcher = std::thread::spawn(move || {
            consume_launch_claims_concurrent_until(
                true,
                || Ok(()),
                || Ok(claims.lock().unwrap().pop_front()),
                |_| (),
                Arc::new(move |_, _, permit, _| {
                    let _ = release_rx.lock().unwrap().recv();
                    assert!(!permit.try_publish());
                    Err("launch resume timed out".into())
                }),
                Arc::new(move |id| worker_settled.lock().unwrap().push(id.to_owned())),
                spawn_launch_resume_thread,
                &worker_consumer,
                LaunchResumeConfig {
                    max_concurrency: 1,
                    max_detached: 1,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_millis(20),
                },
            )
            .unwrap()
        });

        let report = dispatcher.join().unwrap();
        assert!(report.resumed.is_empty());
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("stalled"));
        assert!(report.errors[0].contains("timed out"));
        assert_eq!(*settled.lock().unwrap(), vec!["stalled"]);

        release_tx.send(()).unwrap();
        assert!(consumer.wait_for_workers(Duration::from_secs(5)));
    }

    #[test]
    fn thread_spawn_failure_and_worker_panic_settle_claims_and_keep_dispatching() {
        let consumer = Arc::new(ResumeConsumer::default());
        let settled = Arc::new(Mutex::new(Vec::new()));
        let worker_settled = Arc::clone(&settled);
        let spawn_attempts = Arc::new(AtomicUsize::new(0));
        let worker_spawns = Arc::clone(&spawn_attempts);

        let claims = Mutex::new(VecDeque::from([
            claim("spawn-fail", false),
            claim("panicking", false),
            claim("healthy", false),
        ]));

        let report = consume_launch_claims_concurrent_until(
            true,
            || Ok(()),
            || Ok(claims.lock().unwrap().pop_front()),
            |_| (),
            Arc::new(|id, _, permit, _| {
                if id == "panicking" {
                    panic!("simulated worker panic");
                }
                assert!(permit.try_publish());
                Ok(())
            }),
            Arc::new(move |id| worker_settled.lock().unwrap().push(id.to_owned())),
            move |job| {
                if worker_spawns.fetch_add(1, Ordering::AcqRel) == 0 {
                    Err(std::io::Error::other("simulated thread spawn failure"))
                } else {
                    spawn_launch_resume_thread(job)
                }
            },
            &consumer,
            LaunchResumeConfig {
                max_concurrency: 2,
                max_detached: 2,
                stagger: Duration::ZERO,
                stall_timeout: Duration::from_secs(2),
            },
        )
        .unwrap();

        assert!(consumer.wait_for_workers(Duration::from_secs(2)));
        assert_eq!(report.resumed, ["healthy"]);
        assert_eq!(report.errors.len(), 2);
        assert!(report.errors[0].contains("spawn-fail"));
        assert!(report.errors[0].contains("spawn launch-resume worker"));
        assert!(report.errors[1].contains("panicking"));
        assert!(report.errors[1].contains("panicked"));

        let mut settled_ids = settled.lock().unwrap().clone();
        settled_ids.sort();
        assert_eq!(settled_ids, ["panicking", "spawn-fail"]);
    }

    #[test]
    fn stop_before_start_prevents_clear_and_take() {
        let consumer = ResumeConsumer::default();
        consumer.stop();
        let report = consume_launch_claims_concurrent_until(
            false,
            || panic!("stopped consumer must not run clear"),
            || panic!("stopped consumer must not run take"),
            |_| (),
            Arc::new(|_, _, _, _| panic!("stopped consumer must not run resume")),
            Arc::new(|_| panic!("stopped consumer must not settle claims")),
            spawn_launch_resume_thread,
            &consumer,
            LaunchResumeConfig::default(),
        )
        .unwrap();
        assert!(report.resumed.is_empty());
        assert!(report.errors.is_empty());
    }
}
