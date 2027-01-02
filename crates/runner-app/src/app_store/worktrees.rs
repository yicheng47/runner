use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use gpui::Context;
use runner_core::app_paths::{
    checkout_alias_lookup_key, is_existing_dir, normalize_checkout_path,
    normalize_checkout_path_lexical, normalize_checkout_path_preserve_parents,
    normalized_checkout_starts_with, path_contains_parent_dir, same_normalized_checkout_path,
};
use runner_core::protocol::changes::ChangesCommits;
use runner_core::protocol::node::NodeType;
use runner_core::protocol::project::{deepest_folder_of, ProjectRow};
use runner_core::protocol::worktree::WorktreeCheckout;
use runner_core::protocol::{ClientResult, DaemonClient};

use super::AppStore;
use crate::surfaces::files::LogicalRootKey;
use crate::PaneLayout;

/// Keep concurrent worktree/base/watch RPCs strictly below the daemon's
/// 8-in-flight per-connection cap so foreground calls (such as `window_register`
/// and store refreshes) always retain connection capacity.
const MAX_WORKTREE_IN_FLIGHT: usize = 4;
const MAX_WORKTREE_IN_FLIGHT_PER_DOMAIN: usize = 1;

/// Physical storage volume identity probed off-thread so separate projects on
/// the same external/network volume (including via symlinks or nonstandard
/// mount points) share one scheduling domain without relying on mount spelling.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum VolumeIdentity {
    #[cfg(unix)]
    Device(u64),
    #[cfg(windows)]
    Prefix(String),
}

/// Cache key identifying a working directory and optional project context for
/// derived git worktree queries.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct WorktreeQueryKey {
    pub(crate) cwd: String,
    pub(crate) project_id: Option<String>,
}

/// Isolation domain for fair, bounded worktree RPC scheduling so multiple
/// checkouts on one stalled volume/symlink/project share at most one in-flight slot.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum WorktreeRpcDomain {
    Volume(VolumeIdentity),
    Mount(PathBuf),
    SymlinkRoot(PathBuf),
    Project(String),
    Repo(PathBuf),
    Path(PathBuf),
}

#[derive(Clone)]
struct WatchedWorktreeRoot {
    root: PathBuf,
    conn_gen: u64,
    client: DaemonClient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WatchInFlight {
    op_id: u64,
    conn_gen: u64,
}

enum WatchOpOutcome {
    Registered,
    NotExisting,
    SkippedStale,
}

enum WatchDispatchDecision {
    Run,
    Skip { needs_reconcile: bool },
}

enum WorktreeJob {
    Checkout {
        key: WorktreeQueryKey,
    },
    AutoBase {
        lookup_key: PathBuf,
        requested_path: PathBuf,
    },
    Watch {
        key: LogicalRootKey,
        root: PathBuf,
        op_id: u64,
        conn_gen: u64,
        client: DaemonClient,
    },
    Unwatch {
        key: LogicalRootKey,
        watched: WatchedWorktreeRoot,
        op_id: u64,
    },
}

/// Off-thread-populated path canonicalization and storage-domain cache shared by
/// worktree queries and watches so UI-thread reads do zero filesystem syscalls.
#[derive(Default)]
struct WorktreePathDomains {
    canonical_paths: BTreeMap<PathBuf, PathBuf>,
    rpc_domains: BTreeMap<PathBuf, WorktreeRpcDomain>,
    local_volume: Option<VolumeIdentity>,
    local_app_data_canonical: PathBuf,
}

impl WorktreePathDomains {
    fn new(local_volume: Option<VolumeIdentity>, local_app_data_canonical: PathBuf) -> Self {
        Self {
            local_volume,
            local_app_data_canonical,
            ..Self::default()
        }
    }

    fn cached_domain(&self, alias_key: &Path) -> Option<WorktreeRpcDomain> {
        self.rpc_domains.get(alias_key).cloned()
    }

    fn cached_canonical(&self, alias_key: &Path) -> Option<&PathBuf> {
        self.canonical_paths.get(alias_key)
    }

    fn resolve_cached_checkout_path(&self, path: &Path) -> PathBuf {
        let lookup = checkout_alias_lookup_key(path);
        if let Some(canonical) = self.canonical_paths.get(&lookup) {
            return canonical.clone();
        }
        if path_contains_parent_dir(path) {
            normalize_checkout_path_preserve_parents(path)
        } else {
            normalize_checkout_path_lexical(path)
        }
    }

    fn record_canonical_path(&mut self, raw: &Path, canonical: PathBuf) -> bool {
        let key = checkout_alias_lookup_key(raw);
        if self
            .canonical_paths
            .get(&key)
            .is_some_and(|existing| existing == &canonical)
        {
            return false;
        }
        self.canonical_paths.insert(key, canonical);
        true
    }

    fn record_domain(&mut self, raw: &Path, domain: WorktreeRpcDomain) {
        self.rpc_domains
            .insert(checkout_alias_lookup_key(raw), domain);
    }

    fn record_probe_outcome(
        &mut self,
        raw_path: &Path,
        canonical: PathBuf,
        domain: WorktreeRpcDomain,
    ) {
        self.record_canonical_path(raw_path, canonical.clone());
        self.record_canonical_path(&canonical, canonical.clone());
        self.record_domain(raw_path, domain.clone());
        self.record_domain(&canonical, domain);
    }

    fn rpc_domain(
        &self,
        path: &Path,
        project_id: Option<&str>,
        projects: &[ProjectRow],
    ) -> WorktreeRpcDomain {
        let alias_key = checkout_alias_lookup_key(path);
        if let Some(domain) = self.rpc_domains.get(&alias_key) {
            return domain.clone();
        }
        let resolved = self.resolve_cached_checkout_path(path);
        let resolved_key = checkout_alias_lookup_key(&resolved);
        if let Some(domain) = self.rpc_domains.get(&resolved_key) {
            return domain.clone();
        }
        if let Some(mount) = mount_domain_prefix(&resolved).or_else(|| mount_domain_prefix(path)) {
            return WorktreeRpcDomain::Mount(mount);
        }
        if let Some(project_id) = project_id {
            return WorktreeRpcDomain::Project(project_id.to_owned());
        }
        let raw = resolved.to_string_lossy();
        let bound: Vec<&ProjectRow> = projects
            .iter()
            .filter(|project| project.cwd.is_some())
            .collect();
        if let Some(index) = deepest_folder_of(
            bound.iter().map(|project| project.cwd.as_deref().unwrap()),
            &raw,
            false,
        ) {
            return WorktreeRpcDomain::Project(bound[index].id.clone());
        }
        if let Some(repo_prefix) =
            worktrees_repo_prefix(&resolved).or_else(|| worktrees_repo_prefix(path))
        {
            return WorktreeRpcDomain::Repo(repo_prefix);
        }
        WorktreeRpcDomain::Path(resolved_key)
    }
}

/// Desired-key and in-flight rerun tracking for `WorktreeJob::Checkout`.
/// Checkout completions are validated against `desired_keys`, independent of
/// watch connection generations.
#[derive(Default)]
struct CheckoutQueryState {
    extra_keys: BTreeSet<WorktreeQueryKey>,
    desired_keys: BTreeSet<WorktreeQueryKey>,
    in_flight: BTreeSet<WorktreeQueryKey>,
    refresh_needed: BTreeSet<WorktreeQueryKey>,
}

struct CheckoutFetchOutcome {
    result: ClientResult<WorktreeCheckout>,
    canonical_mappings: Vec<(PathBuf, PathBuf)>,
}

struct CheckoutCompletion {
    checkout_changed: bool,
    canonical_changed: bool,
    should_rerun: bool,
}

impl CheckoutQueryState {
    fn add_extra_key(&mut self, key: WorktreeQueryKey) -> bool {
        self.extra_keys.insert(key)
    }

    fn is_desired(&self, key: &WorktreeQueryKey) -> bool {
        self.desired_keys.contains(key)
    }

    fn replace_desired(
        &mut self,
        desired: BTreeSet<WorktreeQueryKey>,
        cache: &mut BTreeMap<WorktreeQueryKey, WorktreeCheckout>,
    ) -> (bool, Vec<WorktreeQueryKey>) {
        self.desired_keys = desired;
        let removed_any = cache.keys().any(|key| !self.desired_keys.contains(key));
        if removed_any {
            let desired = &self.desired_keys;
            cache.retain(|key, _| desired.contains(key));
        }
        let missing = self
            .desired_keys
            .iter()
            .filter(|key| !cache.contains_key(*key))
            .cloned()
            .collect();
        (removed_any, missing)
    }

    fn begin_fetch(&mut self, key: &WorktreeQueryKey, mark_refresh_if_busy: bool) -> bool {
        if self.in_flight.contains(key) {
            if mark_refresh_if_busy {
                self.refresh_needed.insert(key.clone());
            }
            false
        } else {
            self.in_flight.insert(key.clone());
            true
        }
    }

    fn cancel_undesired(&mut self, key: &WorktreeQueryKey) {
        self.in_flight.remove(key);
        self.refresh_needed.remove(key);
    }

    fn finish_fetch(&mut self, key: &WorktreeQueryKey) -> (bool, bool) {
        self.in_flight.remove(key);
        let needs_rerun = self.refresh_needed.remove(key);
        let still_desired = self.desired_keys.contains(key);
        (still_desired, needs_rerun)
    }
}

/// In-flight and rerun tracking for `WorktreeJob::AutoBase`.
/// AutoBase results cache by canonical path and are neither desired-key nor
/// watch-connection-generation gated.
#[derive(Default)]
struct AutoBaseQueryState {
    in_flight: BTreeSet<PathBuf>,
    refresh_needed: BTreeMap<PathBuf, PathBuf>,
}

impl AutoBaseQueryState {
    fn begin_fetch(&mut self, lookup_key: &Path, path: &Path, mark_refresh_if_busy: bool) -> bool {
        if self.in_flight.contains(lookup_key) {
            if mark_refresh_if_busy {
                self.refresh_needed
                    .insert(lookup_key.to_path_buf(), path.to_path_buf());
            }
            false
        } else {
            self.in_flight.insert(lookup_key.to_path_buf());
            true
        }
    }

    fn finish_fetch(&mut self, lookup_key: &Path) -> Option<PathBuf> {
        self.in_flight.remove(lookup_key);
        self.refresh_needed.remove(lookup_key)
    }
}

/// Connection-pinned watch lifecycle for `WorktreeJob::Watch` and
/// `WorktreeJob::Unwatch`. Generations isolate watches across daemon reconnects
/// so stale replies never drop or duplicate subscriptions on a replacement socket.
#[derive(Default)]
struct WorktreeWatchState {
    desired_roots: BTreeMap<LogicalRootKey, PathBuf>,
    watched_roots: BTreeMap<LogicalRootKey, WatchedWorktreeRoot>,
    in_flight: BTreeMap<LogicalRootKey, WatchInFlight>,
    op_seq: u64,
    fallback_gen: Arc<AtomicU64>,
    consumers: usize,
    sync_scheduled: bool,
    #[cfg(test)]
    pre_watch_gate: super::TestGateSlot,
}

impl WorktreeWatchState {
    fn next_op_id(&mut self) -> u64 {
        self.op_seq = self.op_seq.wrapping_add(1);
        self.op_seq
    }

    fn pinned_connection(
        &self,
        pin: Option<&Arc<dyn runner_app::bootstrap::ConnectionPin>>,
        client: &DaemonClient,
    ) -> (u64, DaemonClient) {
        match pin {
            Some(pin) => pin.pinned_connection(),
            None => (self.fallback_gen.load(Ordering::Acquire), client.clone()),
        }
    }

    fn current_generation(
        &self,
        pin: Option<&Arc<dyn runner_app::bootstrap::ConnectionPin>>,
    ) -> u64 {
        match pin {
            Some(pin) => pin.generation(),
            None => self.fallback_gen.load(Ordering::Acquire),
        }
    }

    fn generation_reader(
        &self,
        pin: Option<&Arc<dyn runner_app::bootstrap::ConnectionPin>>,
    ) -> Arc<dyn Fn() -> u64 + Send + Sync> {
        match pin {
            Some(pin) => {
                let pin = Arc::clone(pin);
                Arc::new(move || pin.generation())
            }
            None => {
                let fallback = Arc::clone(&self.fallback_gen);
                Arc::new(move || fallback.load(Ordering::Acquire))
            }
        }
    }

    fn on_reconnect(&mut self, pin: Option<&Arc<dyn runner_app::bootstrap::ConnectionPin>>) {
        if pin.is_none() {
            self.fallback_gen.fetch_add(1, Ordering::AcqRel);
        }
        let current_conn_gen = self.current_generation(pin);
        self.retain_generation(current_conn_gen);
    }

    fn retain_generation(&mut self, conn_gen: u64) {
        self.watched_roots
            .retain(|_, watched| watched.conn_gen == conn_gen);
        self.in_flight
            .retain(|_, flight| flight.conn_gen == conn_gen);
    }

    fn add_consumer(&mut self) -> bool {
        self.consumers = self.consumers.saturating_add(1);
        self.consumers == 1
    }

    fn remove_consumer(&mut self) -> bool {
        self.consumers = self.consumers.saturating_sub(1);
        self.consumers == 0
    }

    fn has_consumers(&self) -> bool {
        self.consumers > 0
    }

    fn mark_sync_scheduled(&mut self) -> bool {
        if self.sync_scheduled {
            return false;
        }
        self.sync_scheduled = true;
        true
    }

    fn take_sync_scheduled(&mut self) -> bool {
        std::mem::replace(&mut self.sync_scheduled, false)
    }

    fn replace_desired_roots(&mut self, desired: BTreeMap<LogicalRootKey, PathBuf>) {
        self.sync_scheduled = false;
        self.desired_roots = desired;
    }

    fn prepare_watch_dispatch(
        &mut self,
        key: &LogicalRootKey,
        op_id: u64,
        conn_gen: u64,
        current_conn_gen: u64,
    ) -> WatchDispatchDecision {
        let is_current_flight = self
            .in_flight
            .get(key)
            .is_some_and(|flight| flight.op_id == op_id);
        if conn_gen != current_conn_gen
            || !is_current_flight
            || !self.desired_roots.contains_key(key)
            || self
                .watched_roots
                .get(key)
                .is_some_and(|watched| watched.conn_gen == current_conn_gen)
        {
            if is_current_flight {
                self.in_flight.remove(key);
            }
            let needs_reconcile = conn_gen != current_conn_gen
                && self.desired_roots.contains_key(key)
                && !self.in_flight.contains_key(key);
            return WatchDispatchDecision::Skip { needs_reconcile };
        }
        WatchDispatchDecision::Run
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_watch(
        &mut self,
        key: LogicalRootKey,
        root: PathBuf,
        op_id: u64,
        conn_gen: u64,
        client: DaemonClient,
        registered: bool,
        current_conn_gen: u64,
    ) -> bool {
        if self
            .in_flight
            .get(&key)
            .is_some_and(|flight| flight.op_id == op_id)
        {
            self.in_flight.remove(&key);
        }
        if conn_gen == current_conn_gen {
            if registered {
                self.watched_roots.insert(
                    key.clone(),
                    WatchedWorktreeRoot {
                        root,
                        conn_gen,
                        client,
                    },
                );
                return !self.desired_roots.contains_key(&key);
            }
            false
        } else {
            // `client` was pinned to a superseded physical connection.
            // Never issue a compensating `files_unwatch` on the replacement
            // connection (which could drop another surface's watch on that
            // socket); discard the old connection's ownership and reconcile.
            self.desired_roots.contains_key(&key)
        }
    }

    fn prepare_unwatch_dispatch(
        &mut self,
        key: &LogicalRootKey,
        op_id: u64,
        watched_conn_gen: u64,
        current_conn_gen: u64,
    ) -> WatchDispatchDecision {
        let is_current_flight = self
            .in_flight
            .get(key)
            .is_some_and(|flight| flight.op_id == op_id);
        if watched_conn_gen != current_conn_gen
            || !is_current_flight
            || self.desired_roots.contains_key(key)
            || self
                .watched_roots
                .get(key)
                .is_none_or(|entry| entry.conn_gen != watched_conn_gen)
        {
            if is_current_flight {
                self.in_flight.remove(key);
            }
            let mut needs_reconcile = false;
            if watched_conn_gen != current_conn_gen {
                if self
                    .watched_roots
                    .get(key)
                    .is_some_and(|entry| entry.conn_gen == watched_conn_gen)
                {
                    self.watched_roots.remove(key);
                }
                if self.desired_roots.contains_key(key) && !self.in_flight.contains_key(key) {
                    needs_reconcile = true;
                }
            }
            return WatchDispatchDecision::Skip { needs_reconcile };
        }
        WatchDispatchDecision::Run
    }

    fn finish_unwatch(
        &mut self,
        key: &LogicalRootKey,
        op_id: u64,
        watched_conn_gen: u64,
        unwatched: bool,
        current_conn_gen: u64,
    ) -> bool {
        if self
            .in_flight
            .get(key)
            .is_some_and(|flight| flight.op_id == op_id)
        {
            self.in_flight.remove(key);
        }
        if unwatched || watched_conn_gen != current_conn_gen {
            if self
                .watched_roots
                .get(key)
                .is_some_and(|entry| entry.conn_gen == watched_conn_gen)
            {
                self.watched_roots.remove(key);
            }
            return self.desired_roots.contains_key(key);
        }
        false
    }
}

#[derive(Default)]
pub(super) struct WorktreeScheduler {
    total_in_flight: usize,
    domain_in_flight: BTreeMap<WorktreeRpcDomain, usize>,
    queues: BTreeMap<WorktreeRpcDomain, VecDeque<WorktreeJob>>,
    ring: VecDeque<WorktreeRpcDomain>,
    queued_domains: BTreeSet<WorktreeRpcDomain>,
    paths: WorktreePathDomains,
    checkouts: CheckoutQueryState,
    auto_bases: AutoBaseQueryState,
    watches: WorktreeWatchState,
}

impl WorktreeScheduler {
    pub(super) fn new(
        local_volume: Option<VolumeIdentity>,
        local_app_data_canonical: PathBuf,
    ) -> Self {
        Self {
            paths: WorktreePathDomains::new(local_volume, local_app_data_canonical),
            ..Self::default()
        }
    }

    fn enqueue(&mut self, domain: WorktreeRpcDomain, job: WorktreeJob) {
        self.queues
            .entry(domain.clone())
            .or_default()
            .push_back(job);
        if self.queued_domains.insert(domain.clone()) {
            self.ring.push_back(domain);
        }
    }

    fn pop_next(&mut self) -> Option<(WorktreeRpcDomain, WorktreeJob)> {
        if self.total_in_flight >= MAX_WORKTREE_IN_FLIGHT {
            return None;
        }
        let len = self.ring.len();
        for _ in 0..len {
            let domain = self.ring.pop_front()?;
            let busy = self.domain_in_flight.get(&domain).copied().unwrap_or(0)
                >= MAX_WORKTREE_IN_FLIGHT_PER_DOMAIN;
            if busy {
                self.ring.push_back(domain);
                continue;
            }
            let job = self.queues.get_mut(&domain).and_then(VecDeque::pop_front);
            let has_more = self
                .queues
                .get(&domain)
                .is_some_and(|queue| !queue.is_empty());
            if has_more {
                self.ring.push_back(domain.clone());
            } else {
                self.queues.remove(&domain);
                self.queued_domains.remove(&domain);
            }
            if let Some(job) = job {
                return Some((domain, job));
            }
        }
        None
    }

    fn start_domain(&mut self, domain: &WorktreeRpcDomain) {
        self.total_in_flight = self.total_in_flight.saturating_add(1);
        *self.domain_in_flight.entry(domain.clone()).or_insert(0) += 1;
    }

    fn finish_domain(&mut self, domain: &WorktreeRpcDomain) {
        self.total_in_flight = self.total_in_flight.saturating_sub(1);
        if let Some(count) = self.domain_in_flight.get_mut(domain) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.domain_in_flight.remove(domain);
            }
        }
    }

    fn finish_checkout(
        &mut self,
        domain: &WorktreeRpcDomain,
        key: &WorktreeQueryKey,
        outcome: Option<CheckoutFetchOutcome>,
        cache: &mut BTreeMap<WorktreeQueryKey, WorktreeCheckout>,
    ) -> CheckoutCompletion {
        self.finish_domain(domain);
        let (still_desired, needs_rerun) = self.checkouts.finish_fetch(key);
        let mut checkout_changed = false;
        let mut canonical_changed = false;
        if let Some(CheckoutFetchOutcome {
            result,
            canonical_mappings,
        }) = outcome
            && still_desired
        {
            for (raw, canonical) in canonical_mappings {
                self.paths.record_domain(&raw, domain.clone());
                self.paths.record_domain(&canonical, domain.clone());
                canonical_changed |= self.paths.record_canonical_path(&raw, canonical);
            }
            if let Ok(state) = result
                && cache.get(key) != Some(&state)
            {
                cache.insert(key.clone(), state);
                checkout_changed = true;
            }
        }
        CheckoutCompletion {
            checkout_changed,
            canonical_changed,
            should_rerun: needs_rerun && still_desired,
        }
    }

    fn finish_auto_base(
        &mut self,
        domain: &WorktreeRpcDomain,
        lookup_key: &Path,
        requested_path: &Path,
        outcome: Result<
            (PathBuf, ClientResult<ChangesCommits>),
            futures::channel::oneshot::Canceled,
        >,
        cache: &mut BTreeMap<PathBuf, Option<String>>,
    ) -> (bool, Option<PathBuf>) {
        self.finish_domain(domain);
        let rerun = self.auto_bases.finish_fetch(lookup_key);
        let mut changed = false;
        if let Ok((canonical, result)) = outcome {
            changed |= self
                .paths
                .record_canonical_path(requested_path, canonical.clone());
            changed |= self
                .paths
                .record_canonical_path(&canonical, canonical.clone());
            let next: Option<String> = match result {
                Ok(ChangesCommits { auto_base, .. }) => auto_base,
                Err(_) => None,
            };
            let existing_key = cache
                .keys()
                .find(|existing| {
                    same_normalized_checkout_path(
                        &self.paths.resolve_cached_checkout_path(existing),
                        &canonical,
                    )
                })
                .cloned();
            let prev_value = existing_key
                .as_ref()
                .and_then(|key| cache.get(key))
                .cloned();
            if existing_key.as_ref() != Some(&canonical) {
                if let Some(old_key) = existing_key {
                    cache.remove(&old_key);
                }
                cache.insert(canonical, next);
                changed = true;
            } else if prev_value.as_ref() != Some(&next) {
                cache.insert(canonical, next);
                changed = true;
            }
        }
        (changed, rerun)
    }

    fn reconcile_watches(
        &mut self,
        pin: Option<&Arc<dyn runner_app::bootstrap::ConnectionPin>>,
        client: &DaemonClient,
        projects: &[ProjectRow],
    ) -> bool {
        let (conn_gen, pinned_client) = self.watches.pinned_connection(pin, client);
        self.watches.retain_generation(conn_gen);
        let to_unwatch = self
            .watches
            .watched_roots
            .iter()
            .filter(|(key, _)| {
                !self.watches.desired_roots.contains_key(*key)
                    && !self.watches.in_flight.contains_key(*key)
            })
            .map(|(key, watched)| (key.clone(), watched.clone()))
            .collect::<Vec<_>>();
        let to_watch = self
            .watches
            .desired_roots
            .iter()
            .filter(|(key, _)| {
                !self.watches.watched_roots.contains_key(*key)
                    && !self.watches.in_flight.contains_key(*key)
            })
            .map(|(key, root)| (key.clone(), root.clone()))
            .collect::<Vec<_>>();
        if to_unwatch.is_empty() && to_watch.is_empty() {
            return false;
        }
        for (key, watched) in to_unwatch {
            let op_id = self.watches.next_op_id();
            self.watches.in_flight.insert(
                key.clone(),
                WatchInFlight {
                    op_id,
                    conn_gen: watched.conn_gen,
                },
            );
            let domain = self.paths.rpc_domain(&watched.root, None, projects);
            self.enqueue(
                domain,
                WorktreeJob::Unwatch {
                    key,
                    watched,
                    op_id,
                },
            );
        }
        for (key, root) in to_watch {
            let op_id = self.watches.next_op_id();
            self.watches
                .in_flight
                .insert(key.clone(), WatchInFlight { op_id, conn_gen });
            let domain = self.paths.rpc_domain(&root, None, projects);
            self.enqueue(
                domain,
                WorktreeJob::Watch {
                    key,
                    root,
                    op_id,
                    conn_gen,
                    client: pinned_client.clone(),
                },
            );
        }
        true
    }

    #[cfg(test)]
    pub(super) fn is_idle(&self) -> bool {
        self.total_in_flight == 0 && self.queued_domains.is_empty()
    }
}

/// Runs a blocking worktree/filesystem RPC on a dedicated short-lived OS thread
/// rather than GPUI's shared background executor pool, so one stalled volume
/// cannot starve unrelated local checkouts or daemon event delivery.
pub(super) fn spawn_isolated_blocking<T: Send + 'static>(
    name: &'static str,
    f: impl FnOnce() -> T + Send + 'static,
) -> futures::channel::oneshot::Receiver<T> {
    let (tx, rx) = futures::channel::oneshot::channel();
    if let Err(error) = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let value = f();
            let _ = tx.send(value);
        })
    {
        tracing::warn!("failed to spawn {name} thread: {error}");
    }
    rx
}

/// Resolves the physical storage volume identity for `canonical` off-thread.
pub(super) fn probe_volume_identity(canonical: &Path) -> Option<VolumeIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        for ancestor in canonical.ancestors() {
            if let Ok(meta) = std::fs::metadata(ancestor) {
                return Some(VolumeIdentity::Device(meta.dev()));
            }
        }
        None
    }
    #[cfg(windows)]
    {
        if let Some(Component::Prefix(prefix)) = canonical.components().next() {
            let key = match prefix.kind() {
                std::path::Prefix::Disk(drive) | std::path::Prefix::VerbatimDisk(drive) => {
                    format!("{}:", char::from(drive).to_ascii_lowercase())
                }
                std::path::Prefix::UNC(server, share)
                | std::path::Prefix::VerbatimUNC(server, share) => format!(
                    r"\\{}\{}",
                    server.to_string_lossy().to_ascii_lowercase(),
                    share.to_string_lossy().to_ascii_lowercase()
                ),
                _ => return None,
            };
            return Some(VolumeIdentity::Prefix(key));
        }
        None
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = canonical;
        None
    }
}

/// Finds the canonical target of the first non-system symlink ancestor along
/// `raw_path`, skipping OS root symlinks (macOS `/var`, `/tmp`, `/etc`) and any
/// symlink target that is an ancestor of the local app-data directory.
fn non_system_symlink_target(raw_path: &Path, local_app_data_canonical: &Path) -> Option<PathBuf> {
    let mut prefix = PathBuf::new();
    for component in raw_path.components() {
        prefix.push(component);
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if prefix == Path::new("/var") || prefix == Path::new("/tmp") || prefix == Path::new("/etc")
        {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&prefix) else {
            break;
        };
        if !meta.file_type().is_symlink() {
            continue;
        }
        let target = normalize_checkout_path(&prefix);
        if !local_app_data_canonical.as_os_str().is_empty()
            && normalized_checkout_starts_with(local_app_data_canonical, &target)
        {
            continue;
        }
        return Some(checkout_alias_lookup_key(&target));
    }
    None
}

fn resolve_storage_domain(
    raw_path: &Path,
    canonical: &Path,
    volume: Option<VolumeIdentity>,
    local_volume: Option<&VolumeIdentity>,
    symlink_root: Option<PathBuf>,
    project_id: Option<&str>,
    projects: &[(String, String)],
) -> WorktreeRpcDomain {
    if let (Some(volume), Some(local_volume)) = (volume, local_volume)
        && &volume != local_volume
    {
        return WorktreeRpcDomain::Volume(volume);
    }
    if let Some(mount) = mount_domain_prefix(canonical).or_else(|| mount_domain_prefix(raw_path)) {
        return WorktreeRpcDomain::Mount(mount);
    }
    if let Some(target) = symlink_root {
        return WorktreeRpcDomain::SymlinkRoot(target);
    }
    if let Some(project_id) = project_id {
        return WorktreeRpcDomain::Project(project_id.to_owned());
    }
    let canonical_raw = canonical.to_string_lossy();
    if let Some(index) = deepest_folder_of(
        projects.iter().map(|(_, cwd)| cwd.as_str()),
        &canonical_raw,
        false,
    ) {
        return WorktreeRpcDomain::Project(projects[index].0.clone());
    }
    let raw_str = raw_path.to_string_lossy();
    if let Some(index) = deepest_folder_of(
        projects.iter().map(|(_, cwd)| cwd.as_str()),
        &raw_str,
        false,
    ) {
        return WorktreeRpcDomain::Project(projects[index].0.clone());
    }
    if let Some(repo_prefix) =
        worktrees_repo_prefix(canonical).or_else(|| worktrees_repo_prefix(raw_path))
    {
        return WorktreeRpcDomain::Repo(repo_prefix);
    }
    WorktreeRpcDomain::Path(checkout_alias_lookup_key(canonical))
}

fn probe_worktree_storage(
    raw_path: &Path,
    project_id: Option<&str>,
    local_volume: Option<&VolumeIdentity>,
    local_app_data_canonical: &Path,
    projects: &[(String, String)],
) -> (PathBuf, WorktreeRpcDomain) {
    let canonical = normalize_checkout_path(raw_path);
    let is_wsl = runner_core::wsl_paths::parse_wsl_unc(&raw_path.to_string_lossy()).is_some();
    // Never walk WSL UNC path components with `symlink_metadata` (or Unix stat)
    // on startup/refresh: traversing `\\wsl.localhost\<distro>\…` over P9NP
    // cold-boots stopped WSL2 distros (#988).
    let volume = if is_wsl && !cfg!(windows) {
        None
    } else {
        probe_volume_identity(&canonical)
    };
    let symlink_root = if is_wsl {
        None
    } else {
        non_system_symlink_target(raw_path, local_app_data_canonical)
    };
    let domain = resolve_storage_domain(
        raw_path,
        &canonical,
        volume,
        local_volume,
        symlink_root,
        project_id,
        projects,
    );
    (canonical, domain)
}

fn mount_domain_prefix(path: &Path) -> Option<PathBuf> {
    let normalized = normalize_checkout_path_preserve_parents(path);
    #[cfg(target_os = "macos")]
    {
        let mut components = normalized.components();
        if matches!(components.next(), Some(Component::RootDir))
            && matches!(components.next(), Some(Component::Normal(v)) if v == "Volumes")
            && let Some(Component::Normal(volume)) = components.next()
        {
            return Some(PathBuf::from("/Volumes").join(volume));
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut components = normalized.components();
        if matches!(components.next(), Some(Component::RootDir))
            && let Some(Component::Normal(root)) = components.next()
        {
            if (root == "mnt" || root == "net")
                && let Some(Component::Normal(volume)) = components.next()
            {
                return Some(PathBuf::from("/").join(root).join(volume));
            }
            if root == "media"
                && let (Some(Component::Normal(user)), Some(Component::Normal(volume))) =
                    (components.next(), components.next())
            {
                return Some(PathBuf::from("/media").join(user).join(volume));
            }
            if root == "run"
                && matches!(components.next(), Some(Component::Normal(m)) if m == "media")
                && let (Some(Component::Normal(user)), Some(Component::Normal(volume))) =
                    (components.next(), components.next())
            {
                return Some(PathBuf::from("/run/media").join(user).join(volume));
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(Component::Prefix(prefix)) = normalized.components().next()
            && let std::path::Prefix::UNC(server, share)
            | std::path::Prefix::VerbatimUNC(server, share) = prefix.kind()
        {
            let unc = PathBuf::from(format!(
                r"\\{}\{}",
                server.to_string_lossy(),
                share.to_string_lossy()
            ));
            return Some(checkout_alias_lookup_key(&unc));
        }
    }
    let _ = normalized;
    None
}

fn worktrees_repo_prefix(path: &Path) -> Option<PathBuf> {
    let normalized = normalize_checkout_path_preserve_parents(path);
    let mut prefix = PathBuf::new();
    for component in normalized.components() {
        if matches!(component, Component::Normal(name) if name == ".worktrees") {
            return (!prefix.as_os_str().is_empty()).then(|| checkout_alias_lookup_key(&prefix));
        }
        prefix.push(component);
    }
    None
}

fn strip_trailing_components(path: &Path, suffix: &Path) -> Option<PathBuf> {
    let mut path_components = path.components().collect::<Vec<_>>();
    let suffix_components = suffix.components().collect::<Vec<_>>();
    if suffix_components.is_empty() || suffix_components.len() >= path_components.len() {
        return None;
    }
    let split_at = path_components.len() - suffix_components.len();
    let tail = &path_components[split_at..];
    let matches = tail.iter().zip(suffix_components.iter()).all(|(a, b)| {
        #[cfg(windows)]
        {
            a.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        }
        #[cfg(not(windows))]
        {
            a == b
        }
    });
    if !matches {
        return None;
    }
    path_components.truncate(split_at);
    Some(path_components.into_iter().collect())
}

impl AppStore {
    fn projects_domain_snapshot(&self) -> Vec<(String, String)> {
        self.projects
            .iter()
            .filter_map(|project| {
                project
                    .cwd
                    .as_ref()
                    .map(|cwd| (project.id.clone(), cwd.clone()))
            })
            .collect()
    }

    /// Resolves `path` via the off-thread-populated canonical path cache,
    /// falling back to pure lexical normalization with zero filesystem syscalls.
    ///
    /// Paths containing `..` keep their parent-dir segments until off-thread
    /// canonicalization runs so symlink-parent paths (`a/link/../wt`) never
    /// conflate with `a/wt`.
    pub(crate) fn resolve_cached_checkout_path(&self, path: &Path) -> PathBuf {
        self.worktree_scheduler
            .paths
            .resolve_cached_checkout_path(path)
    }

    /// Cached worktree checkout state for `(cwd, project_id)`, falling back to any
    /// cached entry for the same `cwd` when callers supply differing project hints.
    pub(crate) fn worktree_checkout_for(
        &self,
        cwd: &str,
        project_id: Option<&str>,
    ) -> Option<&WorktreeCheckout> {
        let exact = WorktreeQueryKey {
            cwd: cwd.to_owned(),
            project_id: project_id.map(str::to_owned),
        };
        if let Some(found) = self.worktree_checkouts.get(&exact) {
            return Some(found);
        }
        let target = self.resolve_cached_checkout_path(Path::new(cwd));
        self.worktree_checkouts
            .iter()
            .find(|(key, _)| {
                key.cwd == cwd
                    || same_normalized_checkout_path(
                        &self.resolve_cached_checkout_path(Path::new(&key.cwd)),
                        &target,
                    )
            })
            .map(|(_, value)| value)
    }

    /// Cached `auto_base` for a linked worktree root, used by Info panels.
    pub(crate) fn worktree_auto_base_for(&self, top: &Path) -> Option<Option<&str>> {
        let resolved = self.resolve_cached_checkout_path(top);
        self.worktree_auto_bases
            .iter()
            .find(|(path, _)| {
                same_normalized_checkout_path(&self.resolve_cached_checkout_path(path), &resolved)
            })
            .map(|(_, base)| base.as_deref())
    }

    /// Ensures `(cwd, project_id)` is tracked and watched if not yet in cache.
    pub(crate) fn ensure_worktree_checkout(
        &mut self,
        cwd: &str,
        project_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if cwd.trim().is_empty() {
            return;
        }
        let key = WorktreeQueryKey {
            cwd: cwd.to_owned(),
            project_id: project_id.map(str::to_owned),
        };
        if !self.worktree_scheduler.checkouts.add_extra_key(key) {
            return;
        }
        self.sync_worktree_checkouts(cx);
    }

    /// Ensures `auto_base` is loaded (or refreshed via watcher) for a linked worktree root.
    pub(crate) fn ensure_worktree_auto_base(&mut self, top: &Path, cx: &mut Context<Self>) {
        if self.worktree_auto_base_for(top).is_some() {
            return;
        }
        let fetch_target = self
            .worktree_scheduler
            .paths
            .cached_canonical(&checkout_alias_lookup_key(top))
            .cloned()
            .unwrap_or_else(|| top.to_path_buf());
        self.fetch_worktree_auto_bases(vec![fetch_target], false, cx);
    }

    /// Recomputes active local checkout keys from sessions, tabs, and missions,
    /// fetching any newly visible keys and synchronizing `#634` watches.
    pub(crate) fn sync_worktree_checkouts(&mut self, cx: &mut Context<Self>) {
        let desired = self.recompute_desired_worktree_keys();
        let (removed_any, missing) = self
            .worktree_scheduler
            .checkouts
            .replace_desired(desired, &mut self.worktree_checkouts);
        if removed_any {
            self.revisions.worktrees = self.revisions.worktrees.wrapping_add(1);
            self.sync_worktree_watches(cx);
        }
        self.fetch_worktree_keys(missing, false, cx);
    }

    /// Handles a daemon `daemon/reconnected` notice: daemon watches were reset, so
    /// bump the watch epoch, clear confirmed watches (keeping in-flight workers
    /// tracked so stale workers cannot double-register on the replacement socket),
    /// and re-resolve all active checkouts.
    pub(crate) fn rewatch_worktrees_after_reconnect(&mut self, cx: &mut Context<Self>) {
        self.worktree_scheduler
            .watches
            .on_reconnect(self.watch_connection_pin.as_ref());
        self.sync_worktree_watches(cx);
        self.refresh_all_worktrees_after_lag(cx);
    }

    fn current_watch_connection_generation(&self) -> u64 {
        self.worktree_scheduler
            .watches
            .current_generation(self.watch_connection_pin.as_ref())
    }

    fn watch_connection_gen_reader(&self) -> Arc<dyn Fn() -> u64 + Send + Sync> {
        self.worktree_scheduler
            .watches
            .generation_reader(self.watch_connection_pin.as_ref())
    }

    /// Refreshes cached checkout states and bases after broadcast lag without
    /// re-subscribing file watches on an intact daemon connection.
    pub(crate) fn refresh_all_worktrees_after_lag(&mut self, cx: &mut Context<Self>) {
        let keys = self
            .worktree_scheduler
            .checkouts
            .desired_keys
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        self.fetch_worktree_keys(keys, true, cx);
        let bases = self.worktree_auto_bases.keys().cloned().collect::<Vec<_>>();
        self.fetch_worktree_auto_bases(bases, true, cx);
    }

    /// Refreshes cached local checkout states whose repo or worktree root
    /// matches `root_key` when a target-qualified `#634` watcher notification
    /// arrives. Non-local target keys are ignored without touching local state.
    pub(crate) fn refresh_worktrees_for_target_root(
        &mut self,
        root_key: &LogicalRootKey,
        cx: &mut Context<Self>,
    ) {
        if !root_key.is_local() {
            return;
        }
        let Some(root) = root_key.local_path() else {
            return;
        };
        let resolved_root = self.resolve_cached_checkout_path(root);
        let keys = self
            .worktree_scheduler
            .checkouts
            .desired_keys
            .iter()
            .filter(|key| {
                if let Some(state) = self.worktree_checkouts.get(*key) {
                    self.worktree_checkout_matches_root(state, Path::new(&key.cwd), &resolved_root)
                } else {
                    same_normalized_checkout_path(
                        &self.resolve_cached_checkout_path(Path::new(&key.cwd)),
                        &resolved_root,
                    )
                }
            })
            .cloned()
            .collect::<Vec<_>>();
        self.fetch_worktree_keys(keys, true, cx);

        let bases = self
            .worktree_auto_bases
            .keys()
            .filter(|path| {
                same_normalized_checkout_path(
                    &self.resolve_cached_checkout_path(path),
                    &resolved_root,
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        self.fetch_worktree_auto_bases(bases, true, cx);
    }

    /// Refreshes cached local checkout states for `root` on `FilesTarget::Local`.
    #[cfg(test)]
    pub(crate) fn refresh_worktrees_for_root(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.refresh_worktrees_for_target_root(&LogicalRootKey::local_lexical(root), cx);
    }

    fn recompute_desired_worktree_keys(&self) -> BTreeSet<WorktreeQueryKey> {
        let mut keys = self.worktree_scheduler.checkouts.extra_keys.clone();
        let project_by_node_id = self
            .nodes
            .iter()
            .filter(|node| node.node_type == NodeType::Project)
            .filter_map(|node| Some((node.id.as_str(), node.ref_id.as_deref()?)))
            .collect::<HashMap<_, _>>();
        let parent_project = |parent_id: Option<&str>| -> Option<String> {
            parent_id
                .and_then(|id| project_by_node_id.get(id))
                .map(|project_id| (*project_id).to_owned())
        };
        let sessions_by_id = self
            .sessions
            .iter()
            .filter(|session| session.archived_at.is_none())
            .map(|session| (session.session_id.as_str(), session))
            .collect::<BTreeMap<_, _>>();

        for node in &self.nodes {
            if node.node_type != NodeType::Tab {
                continue;
            }
            let node_project = parent_project(node.parent_id.as_deref());
            let Ok(layout) = PaneLayout::from_node_row(node) else {
                continue;
            };
            for session_id in layout.session_ids() {
                if let Some(session) = sessions_by_id.get(session_id.as_str())
                    && let Some(cwd) = session.cwd.as_deref().filter(|c| !c.trim().is_empty())
                {
                    keys.insert(WorktreeQueryKey {
                        cwd: cwd.to_owned(),
                        project_id: node_project.clone().or_else(|| session.project_id.clone()),
                    });
                }
            }
        }

        for session in &self.sessions {
            if session.archived_at.is_some() || self.mission_agent_ids.contains(&session.session_id)
            {
                continue;
            }
            if let Some(cwd) = session.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
                keys.insert(WorktreeQueryKey {
                    cwd: cwd.to_owned(),
                    project_id: session.project_id.clone(),
                });
            }
        }

        let mission_project_by_id = self
            .nodes
            .iter()
            .filter(|node| node.node_type == NodeType::Mission)
            .filter_map(|node| {
                let mission_id = node.ref_id.as_deref()?;
                let project_id = parent_project(node.parent_id.as_deref())?;
                Some((mission_id, project_id))
            })
            .collect::<HashMap<_, _>>();

        for summary in &self.missions {
            if summary.mission.archived_at.is_some() {
                continue;
            }
            let project_id = mission_project_by_id
                .get(summary.mission.id.as_str())
                .cloned()
                .or_else(|| summary.mission.project_id.clone());
            if let Some(cwd) = summary
                .mission
                .cwd
                .as_deref()
                .filter(|c| !c.trim().is_empty())
            {
                keys.insert(WorktreeQueryKey {
                    cwd: cwd.to_owned(),
                    project_id: project_id.clone(),
                });
            }
            if let Some(slots) = self.mission_sessions.get(&summary.mission.id) {
                for slot in slots {
                    if let Some(cwd) = slot.session.cwd.as_deref().filter(|c| !c.trim().is_empty())
                    {
                        keys.insert(WorktreeQueryKey {
                            cwd: cwd.to_owned(),
                            project_id: project_id.clone(),
                        });
                    }
                }
            }
        }

        keys
    }

    fn fetch_worktree_keys(
        &mut self,
        keys: Vec<WorktreeQueryKey>,
        mark_refresh_if_busy: bool,
        cx: &mut Context<Self>,
    ) {
        let mut enqueued = false;
        let mut to_probe = Vec::new();
        for key in keys {
            if !self
                .worktree_scheduler
                .checkouts
                .begin_fetch(&key, mark_refresh_if_busy)
            {
                continue;
            }
            let raw_key = checkout_alias_lookup_key(Path::new(&key.cwd));
            if let Some(domain) = self.worktree_scheduler.paths.cached_domain(&raw_key) {
                self.worktree_scheduler
                    .enqueue(domain, WorktreeJob::Checkout { key });
                enqueued = true;
            } else {
                to_probe.push(key);
            }
        }
        if enqueued {
            self.pump_worktree_scheduler(cx);
        }
        if to_probe.is_empty() {
            return;
        }

        let local_volume = self.worktree_scheduler.paths.local_volume.clone();
        let local_app_data = self
            .worktree_scheduler
            .paths
            .local_app_data_canonical
            .clone();
        let projects = self.projects_domain_snapshot();
        for key in to_probe {
            let probe_key = key.clone();
            let local_volume = local_volume.clone();
            let local_app_data = local_app_data.clone();
            let projects = projects.clone();
            // Probe physical storage identity off-thread BEFORE taking a daemon RPC slot:
            // OS-stalled mounts block here with zero daemon slots consumed, and symlinked
            // or nonstandard-mounted projects map to their shared volume/symlink domain.
            let rx = spawn_isolated_blocking("worktree-probe", move || {
                probe_worktree_storage(
                    Path::new(&probe_key.cwd),
                    probe_key.project_id.as_deref(),
                    local_volume.as_ref(),
                    &local_app_data,
                    &projects,
                )
            });
            cx.spawn(async move |weak, cx| {
                let outcome = rx.await;
                let _ = weak.update(cx, |this, cx| {
                    if !this.worktree_scheduler.checkouts.is_desired(&key) {
                        this.worktree_scheduler.checkouts.cancel_undesired(&key);
                        return;
                    }
                    let domain = match outcome {
                        Ok((canonical, domain)) => {
                            this.worktree_scheduler.paths.record_probe_outcome(
                                Path::new(&key.cwd),
                                canonical,
                                domain.clone(),
                            );
                            domain
                        }
                        Err(_) => this.worktree_scheduler.paths.rpc_domain(
                            Path::new(&key.cwd),
                            key.project_id.as_deref(),
                            &this.projects,
                        ),
                    };
                    this.worktree_scheduler
                        .enqueue(domain, WorktreeJob::Checkout { key });
                    this.pump_worktree_scheduler(cx);
                });
            })
            .detach();
        }
    }

    fn fetch_worktree_auto_bases(
        &mut self,
        paths: Vec<PathBuf>,
        mark_refresh_if_busy: bool,
        cx: &mut Context<Self>,
    ) {
        let mut enqueued = false;
        let mut to_probe = Vec::new();
        for path in paths {
            let lookup_key = checkout_alias_lookup_key(&path);
            if !self.worktree_scheduler.auto_bases.begin_fetch(
                &lookup_key,
                &path,
                mark_refresh_if_busy,
            ) {
                continue;
            }
            if let Some(domain) = self.worktree_scheduler.paths.cached_domain(&lookup_key) {
                self.worktree_scheduler.enqueue(
                    domain,
                    WorktreeJob::AutoBase {
                        lookup_key,
                        requested_path: path,
                    },
                );
                enqueued = true;
            } else {
                to_probe.push((lookup_key, path));
            }
        }
        if enqueued {
            self.pump_worktree_scheduler(cx);
        }
        if to_probe.is_empty() {
            return;
        }

        let local_volume = self.worktree_scheduler.paths.local_volume.clone();
        let local_app_data = self
            .worktree_scheduler
            .paths
            .local_app_data_canonical
            .clone();
        let projects = self.projects_domain_snapshot();
        for (lookup_key, requested_path) in to_probe {
            let probe_path = requested_path.clone();
            let local_volume = local_volume.clone();
            let local_app_data = local_app_data.clone();
            let projects = projects.clone();
            let rx = spawn_isolated_blocking("worktree-probe", move || {
                probe_worktree_storage(
                    &probe_path,
                    None,
                    local_volume.as_ref(),
                    &local_app_data,
                    &projects,
                )
            });
            cx.spawn(async move |weak, cx| {
                let outcome = rx.await;
                let _ = weak.update(cx, |this, cx| {
                    let domain = match outcome {
                        Ok((canonical, domain)) => {
                            this.worktree_scheduler.paths.record_probe_outcome(
                                &requested_path,
                                canonical,
                                domain.clone(),
                            );
                            domain
                        }
                        Err(_) => this.worktree_scheduler.paths.rpc_domain(
                            &requested_path,
                            None,
                            &this.projects,
                        ),
                    };
                    this.worktree_scheduler.enqueue(
                        domain,
                        WorktreeJob::AutoBase {
                            lookup_key,
                            requested_path,
                        },
                    );
                    this.pump_worktree_scheduler(cx);
                });
            })
            .detach();
        }
    }

    fn schedule_worktree_watch_sync(&mut self, cx: &mut Context<Self>) {
        if !self.worktree_scheduler.watches.mark_sync_scheduled() {
            return;
        }
        cx.spawn(async move |weak, cx| {
            let _ = weak.update(cx, |this, cx| {
                if this.worktree_scheduler.watches.take_sync_scheduled() {
                    this.sync_worktree_watches(cx);
                }
            });
        })
        .detach();
    }

    fn pump_worktree_scheduler(&mut self, cx: &mut Context<Self>) {
        let mut needs_reconcile = false;
        while let Some((domain, job)) = self.worktree_scheduler.pop_next() {
            match job {
                WorktreeJob::Checkout { key } => {
                    if !self.worktree_scheduler.checkouts.is_desired(&key) {
                        self.worktree_scheduler.checkouts.cancel_undesired(&key);
                        continue;
                    }
                    self.worktree_scheduler.start_domain(&domain);
                    let client = self.client.clone();
                    let fetch_key = key.clone();
                    let rx = spawn_isolated_blocking("worktree-fetch", move || {
                        let cwd_path = Path::new(&fetch_key.cwd);
                        let result =
                            client.worktree_checkout(cwd_path, fetch_key.project_id.as_deref());
                        let mut canonical_mappings = Vec::new();
                        if let Ok(state) = &result {
                            let canonical_cwd = normalize_checkout_path(cwd_path);
                            canonical_mappings
                                .push((cwd_path.to_path_buf(), canonical_cwd.clone()));
                            if let WorktreeCheckout::Git {
                                top, main_checkout, ..
                            } = state
                            {
                                if let Ok(rel) = canonical_cwd.strip_prefix(top)
                                    && !rel.as_os_str().is_empty()
                                {
                                    let preserved_cwd =
                                        normalize_checkout_path_preserve_parents(cwd_path);
                                    if let Some(alias_top) =
                                        strip_trailing_components(&preserved_cwd, rel)
                                        && same_normalized_checkout_path(
                                            &normalize_checkout_path(&alias_top),
                                            top,
                                        )
                                    {
                                        canonical_mappings.push((alias_top, top.clone()));
                                    }
                                }
                                canonical_mappings.push((top.clone(), top.clone()));
                                canonical_mappings
                                    .push((main_checkout.clone(), main_checkout.clone()));
                            }
                        }
                        CheckoutFetchOutcome {
                            result,
                            canonical_mappings,
                        }
                    });
                    cx.spawn(async move |weak, cx| {
                        let outcome = rx.await.ok();
                        let _ = weak.update(cx, |this, cx| {
                            let completion = this.worktree_scheduler.finish_checkout(
                                &domain,
                                &key,
                                outcome,
                                &mut this.worktree_checkouts,
                            );
                            if completion.checkout_changed || completion.canonical_changed {
                                this.revisions.worktrees = this.revisions.worktrees.wrapping_add(1);
                                if completion.checkout_changed {
                                    this.schedule_worktree_watch_sync(cx);
                                }
                                cx.notify();
                            }
                            if completion.should_rerun {
                                this.fetch_worktree_keys(vec![key], true, cx);
                            } else {
                                this.pump_worktree_scheduler(cx);
                            }
                        });
                    })
                    .detach();
                }
                WorktreeJob::AutoBase {
                    lookup_key,
                    requested_path,
                } => {
                    self.worktree_scheduler.start_domain(&domain);
                    let client = self.client.clone();
                    let fetch_path = requested_path.clone();
                    let rx = spawn_isolated_blocking("worktree-base", move || {
                        let canonical = normalize_checkout_path(&fetch_path);
                        let result = client.changes_commits(&canonical, None);
                        (canonical, result)
                    });
                    cx.spawn(async move |weak, cx| {
                        let outcome = rx.await;
                        let _ = weak.update(cx, |this, cx| {
                            let (changed, rerun) = this.worktree_scheduler.finish_auto_base(
                                &domain,
                                &lookup_key,
                                &requested_path,
                                outcome,
                                &mut this.worktree_auto_bases,
                            );
                            if changed {
                                this.revisions.worktrees = this.revisions.worktrees.wrapping_add(1);
                                cx.notify();
                            }
                            if let Some(rerun_path) = rerun {
                                this.fetch_worktree_auto_bases(vec![rerun_path], true, cx);
                            } else {
                                this.pump_worktree_scheduler(cx);
                            }
                        });
                    })
                    .detach();
                }
                WorktreeJob::Watch {
                    key,
                    root,
                    op_id,
                    conn_gen,
                    client,
                } => {
                    let current_conn_gen = self.current_watch_connection_generation();
                    match self.worktree_scheduler.watches.prepare_watch_dispatch(
                        &key,
                        op_id,
                        conn_gen,
                        current_conn_gen,
                    ) {
                        WatchDispatchDecision::Skip {
                            needs_reconcile: reconcile,
                        } => {
                            needs_reconcile |= reconcile;
                            continue;
                        }
                        WatchDispatchDecision::Run => {}
                    }
                    self.worktree_scheduler.start_domain(&domain);
                    let watch_root = root.clone();
                    let watch_client = client.clone();
                    let read_conn_gen = self.watch_connection_gen_reader();
                    let drop_conn_gen = Arc::clone(&read_conn_gen);
                    let drop_root = root.clone();
                    let drop_client = client.clone();
                    #[cfg(test)]
                    let pre_watch_gate =
                        Arc::clone(&self.worktree_scheduler.watches.pre_watch_gate);
                    let rx = spawn_isolated_blocking("worktree-watch", move || {
                        if runner_core::wsl_paths::parse_wsl_unc(&watch_root.to_string_lossy())
                            .is_none()
                            && !is_existing_dir(&watch_root)
                        {
                            return Ok(WatchOpOutcome::NotExisting);
                        }
                        #[cfg(test)]
                        if let Some((entered, release)) = pre_watch_gate.lock().unwrap().take() {
                            let _ = entered.send(());
                            let _ = release.recv();
                        }
                        if read_conn_gen() != conn_gen {
                            return Ok(WatchOpOutcome::SkippedStale);
                        }
                        watch_client
                            .files_watch(&watch_root)
                            .map(|_| WatchOpOutcome::Registered)
                    });
                    cx.spawn(async move |weak, cx| {
                        let outcome = rx.await;
                        let registered = matches!(outcome, Ok(Ok(WatchOpOutcome::Registered)));
                        let updated = weak.update(cx, |this, cx| {
                            this.worktree_scheduler.finish_domain(&domain);
                            let current_conn_gen = this.current_watch_connection_generation();
                            if this.worktree_scheduler.watches.finish_watch(
                                key,
                                root,
                                op_id,
                                conn_gen,
                                client,
                                registered,
                                current_conn_gen,
                            ) {
                                this.reconcile_worktree_watches(cx);
                            }
                            this.pump_worktree_scheduler(cx);
                        });
                        if updated.is_err() && registered && drop_conn_gen() == conn_gen {
                            let _ = spawn_isolated_blocking("worktree-unwatch-drop", move || {
                                let _ = drop_client.files_unwatch(&drop_root);
                            })
                            .await;
                        }
                    })
                    .detach();
                }
                WorktreeJob::Unwatch {
                    key,
                    watched,
                    op_id,
                } => {
                    let current_conn_gen = self.current_watch_connection_generation();
                    match self.worktree_scheduler.watches.prepare_unwatch_dispatch(
                        &key,
                        op_id,
                        watched.conn_gen,
                        current_conn_gen,
                    ) {
                        WatchDispatchDecision::Skip {
                            needs_reconcile: reconcile,
                        } => {
                            needs_reconcile |= reconcile;
                            continue;
                        }
                        WatchDispatchDecision::Run => {}
                    }
                    self.worktree_scheduler.start_domain(&domain);
                    let unwatch_root = watched.root.clone();
                    let unwatch_client = watched.client.clone();
                    let watched_conn_gen = watched.conn_gen;
                    let rx = spawn_isolated_blocking("worktree-unwatch", move || {
                        unwatch_client.files_unwatch(&unwatch_root)
                    });
                    cx.spawn(async move |weak, cx| {
                        let outcome = rx.await;
                        let _ = weak.update(cx, |this, cx| {
                            this.worktree_scheduler.finish_domain(&domain);
                            let current_conn_gen = this.current_watch_connection_generation();
                            let unwatched = matches!(outcome, Ok(Ok(())));
                            if this.worktree_scheduler.watches.finish_unwatch(
                                &key,
                                op_id,
                                watched_conn_gen,
                                unwatched,
                                current_conn_gen,
                            ) {
                                this.reconcile_worktree_watches(cx);
                            }
                            this.pump_worktree_scheduler(cx);
                        });
                    })
                    .detach();
                }
            }
        }
        if needs_reconcile {
            self.reconcile_worktree_watches(cx);
        }
    }

    /// Registers an active sidebar consumer that needs live `#634` watcher
    /// updates for linked worktree checkouts.
    pub(crate) fn add_worktree_watch_consumer(&mut self, cx: &mut Context<Self>) {
        if self.worktree_scheduler.watches.add_consumer() {
            self.sync_worktree_watches(cx);
        }
    }

    /// Releases a sidebar consumer and drops background worktree watches once
    /// no sidebar views remain active.
    pub(crate) fn remove_worktree_watch_consumer(&mut self, cx: &mut Context<Self>) {
        if self.worktree_scheduler.watches.remove_consumer() {
            self.sync_worktree_watches(cx);
        }
    }

    pub(crate) fn sync_worktree_watches(&mut self, cx: &mut Context<Self>) {
        let mut desired: BTreeMap<LogicalRootKey, PathBuf> = BTreeMap::new();
        if self.worktree_scheduler.watches.has_consumers() {
            for state in self.worktree_checkouts.values() {
                if let WorktreeCheckout::Git {
                    top,
                    main_checkout,
                    kind: runner_core::protocol::files::WorktreeKind::Linked,
                    missing,
                    ..
                } = state
                {
                    let raw = if *missing { main_checkout } else { top };
                    let resolved = self.resolve_cached_checkout_path(raw);
                    let key = LogicalRootKey::local_lexical(&resolved);
                    desired.entry(key).or_insert(resolved);
                }
            }
        }
        self.worktree_scheduler
            .watches
            .replace_desired_roots(desired);
        self.reconcile_worktree_watches(cx);
    }

    fn reconcile_worktree_watches(&mut self, cx: &mut Context<Self>) {
        if self.worktree_scheduler.reconcile_watches(
            self.watch_connection_pin.as_ref(),
            &self.client,
            &self.projects,
        ) {
            self.pump_worktree_scheduler(cx);
        }
    }

    fn worktree_checkout_matches_root(
        &self,
        state: &WorktreeCheckout,
        cwd: &Path,
        resolved_root: &Path,
    ) -> bool {
        match state {
            WorktreeCheckout::Git {
                top, main_checkout, ..
            } => {
                same_normalized_checkout_path(
                    &self.resolve_cached_checkout_path(top),
                    resolved_root,
                ) || same_normalized_checkout_path(
                    &self.resolve_cached_checkout_path(main_checkout),
                    resolved_root,
                )
            }
            WorktreeCheckout::Plain { .. } => same_normalized_checkout_path(
                &self.resolve_cached_checkout_path(cwd),
                resolved_root,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runner_core::protocol::DaemonClient;
    use std::process::Command;

    #[test]
    fn lagged_event_stream_refreshes_worktrees_and_drops_watches_on_sidebar_release() {
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let temp = tempfile::Builder::new()
                .prefix("1213-m2-r6-")
                .tempdir()
                .unwrap();
            let repo = temp.path().join("repo");
            let wt = repo.join(".worktrees/feat-alpha");
            std::fs::create_dir_all(&repo).unwrap();
            let git = |dir: &Path, args: &[&str]| {
                let out = Command::new("git")
                    .args(args)
                    .current_dir(dir)
                    .env("GIT_AUTHOR_NAME", "T")
                    .env("GIT_AUTHOR_EMAIL", "t@e")
                    .env("GIT_COMMITTER_NAME", "T")
                    .env("GIT_COMMITTER_EMAIL", "t@e")
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{args:?}");
            };
            git(&repo, &["init", "-q", "-b", "main"]);
            std::fs::write(repo.join("README.md"), "base\n").unwrap();
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-q", "-m", "init"]);
            git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat/alpha",
                    wt.to_str().unwrap(),
                ],
            );
            git(&wt, &["branch", "feat/beta"]);

            let mut cx = gpui::TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let core = store.read_with(&cx, |s, _| s.test_core.clone());
            let project = runner_daemon::ops::project::project_create_checked(
                &core,
                "R6 Repo".into(),
                Some(repo.to_string_lossy().into_owned()),
            )
            .unwrap();
            let wt_str = wt.to_string_lossy().into_owned();
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                     VALUES ('s-r6', 'stopped', 'codex', 'codex', ?1, ?2)",
                    [project.id.as_str(), wt_str.as_str()],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
            let (sidebar, visual) = cx.add_window_view(|_, cx| {
                crate::surfaces::sidebar::Sidebar::new(
                    gpui::WeakEntity::new_invalid(),
                    store.clone(),
                    None,
                    cx,
                )
            });
            let norm_wt = normalize_checkout_path(&wt);

            let wait_until =
                |visual: &mut gpui::VisualTestContext,
                 label: &str,
                 mut pred: Box<dyn FnMut(&AppStore) -> bool>| {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        visual.run_until_parked();
                        let ok = store.read_with(visual, |s, _| pred(s));
                        if ok {
                            return;
                        }
                        assert!(std::time::Instant::now() < deadline, "timed out: {label}");
                        std::thread::yield_now();
                    }
                };

            wait_until(
                visual,
                "initial feat/alpha and watch",
                Box::new({
                    let wt_str = wt_str.clone();
                    let core = core.clone();
                    let norm_wt = norm_wt.clone();
                    move |s| {
                        matches!(
                            s.worktree_checkout_for(&wt_str, None),
                            Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/alpha"
                        ) && core.files.watched_roots().contains(&norm_wt)
                    }
                }),
            );

            // Switch branch locally while saturating the event bus (> 8192 channel capacity) to trigger Lagged.
            git(&wt, &["switch", "-q", "feat/beta"]);
            for i in 0..8500u64 {
                core.events.emit("test/flood", &i);
            }

            wait_until(
                visual,
                "lagged stream refreshes to feat/beta",
                Box::new({
                    let wt_str = wt_str.clone();
                    let core = core.clone();
                    let norm_wt = norm_wt.clone();
                    move |s| {
                        matches!(
                            s.worktree_checkout_for(&wt_str, None),
                            Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/beta"
                        ) && core.files.watched_roots().contains(&norm_wt)
                    }
                }),
            );

            // Closing the window drops the Sidebar, releasing its consumer lease and unwatching all roots.
            let weak_sidebar = sidebar.downgrade();
            drop(sidebar);
            visual.update(|window, _| window.remove_window());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                visual.run_until_parked();
                if weak_sidebar.upgrade().is_none() && core.files.watched_roots().is_empty() {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for sidebar watches to drop: {:?}",
                    core.files.watched_roots()
                );
                std::thread::yield_now();
            }
        });
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@e")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@e")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_repo_with_worktree(repo: &Path, wt: &Path, branch: &str) {
        std::fs::create_dir_all(repo).unwrap();
        run_git(repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "base\n").unwrap();
        run_git(repo, &["add", "-A"]);
        run_git(repo, &["commit", "-q", "-m", "init"]);
        run_git(
            repo,
            &["worktree", "add", "-q", "-b", branch, wt.to_str().unwrap()],
        );
    }

    fn wait_store_until(
        cx: &mut gpui::TestAppContext,
        store: &gpui::Entity<AppStore>,
        label: &str,
        mut pred: impl FnMut(&AppStore) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            cx.run_until_parked();
            if store.read_with(cx, |s, _| pred(s)) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "timed out: {label}");
            std::thread::yield_now();
        }
    }

    #[test]
    fn worktree_lookups_sidebar_and_archive_do_zero_ui_fs_syscalls_and_match_symlink_aliases_1510()
    {
        use crate::surfaces::sidebar::{
            emptied_managed_worktrees_for_archive, resolve_row_location_with_resolver,
            LocationKind, LocationMode, PaneLocationInput,
        };
        use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;

        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let temp = tempfile::Builder::new()
                .prefix("1510-zero-fs-")
                .tempdir()
                .unwrap();
            let real_parent = temp.path().join("real");
            let repo = real_parent.join("repo");
            let real_wt = repo.join(".worktrees/feat-alias");
            init_repo_with_worktree(&repo, &real_wt, "feat/alias");
            run_git(&real_wt, &["branch", "feat/alias-v2"]);
            let real_sub = real_wt.join("crates/sub");
            std::fs::create_dir_all(&real_sub).unwrap();

            #[cfg(unix)]
            let alias_wt = {
                let alias_parent = temp.path().join("alias");
                std::os::unix::fs::symlink(&real_parent, &alias_parent).unwrap();
                alias_parent.join("repo/.worktrees/feat-alias")
            };
            #[cfg(not(unix))]
            let alias_wt = repo.join(".").join(".worktrees").join("feat-alias");
            let alias_sub = alias_wt.join("crates/sub");

            let norm_wt = normalize_checkout_path(&real_wt);
            let norm_repo = normalize_checkout_path(&repo);
            let alias_wt_str = alias_wt.to_string_lossy().into_owned();
            let alias_sub_str = alias_sub.to_string_lossy().into_owned();
            let real_wt_str = norm_wt.to_string_lossy().into_owned();

            let mut cx = gpui::TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let core = store.read_with(&cx, |s, _| s.test_core.clone());
            let project = runner_daemon::ops::project::project_create_checked(
                &core,
                "Alias Repo".into(),
                Some(repo.to_string_lossy().into_owned()),
            )
            .unwrap();
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                     VALUES ('s-alias', 'stopped', 'codex', 'codex', ?1, ?2),
                            ('s-real', 'stopped', 'codex', 'codex', ?1, ?3)",
                    [
                        project.id.as_str(),
                        alias_sub_str.as_str(),
                        real_wt_str.as_str(),
                    ],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });

            wait_store_until(
                &mut cx,
                &store,
                "initial symlink and canonical worktrees resolved",
                |s| {
                    matches!(
                        s.worktree_checkout_for(&alias_sub_str, Some(&project.id)),
                        Some(WorktreeCheckout::Git { branch: Some(b), managed: true, .. }) if b == "feat/alias"
                    ) && matches!(
                        s.worktree_checkout_for(&real_wt_str, Some(&project.id)),
                        Some(WorktreeCheckout::Git { branch: Some(b), managed: true, .. }) if b == "feat/alias"
                    )
                },
            );

            store.update(&mut cx, |store, cx| {
                assert_no_fs_syscalls(|| {
                    store.ensure_worktree_auto_base(&alias_wt, cx);
                });
            });
            wait_store_until(&mut cx, &store, "auto_base resolved via alias", |s| {
                s.worktree_auto_base_for(&norm_wt) == Some(Some("main"))
            });

            // Every UI-thread query, watch sync, sidebar location calculation, and archive
            // check must perform ZERO synchronous filesystem syscalls while matching aliases.
            store.update(&mut cx, |store, cx| {
                assert_no_fs_syscalls(|| {
                    let alias_dotted = format!("{alias_wt_str}/./");
                    assert!(matches!(
                        store.worktree_checkout_for(&alias_sub_str, None),
                        Some(WorktreeCheckout::Git { branch: Some(b), top, main_checkout, .. })
                            if b == "feat/alias" && top == &norm_wt && main_checkout == &norm_repo
                    ));
                    assert!(matches!(
                        store.worktree_checkout_for(&real_wt_str, None),
                        Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/alias"
                    ));
                    assert!(matches!(
                        store.worktree_checkout_for(&alias_wt_str, None),
                        Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/alias"
                    ));
                    assert!(matches!(
                        store.worktree_checkout_for(&alias_dotted, None),
                        Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/alias"
                    ));

                    assert_eq!(store.worktree_auto_base_for(&alias_wt), Some(Some("main")));
                    assert_eq!(store.worktree_auto_base_for(&norm_wt), Some(Some("main")));
                    store.ensure_worktree_auto_base(&alias_wt, cx);
                    store.sync_worktree_watches(cx);

                    let checkout_alias = store.worktree_checkout_for(&alias_sub_str, None);
                    let checkout_real = store.worktree_checkout_for(&real_wt_str, None);
                    let git_split = resolve_row_location_with_resolver(
                        Some(&project),
                        &[
                            PaneLocationInput {
                                label: "Alias",
                                cwd: Some(&alias_sub_str),
                                checkout: checkout_alias,
                            },
                            PaneLocationInput {
                                label: "Real",
                                cwd: Some(&real_wt_str),
                                checkout: checkout_real,
                            },
                        ],
                        None,
                        LocationMode::Local,
                        |path| store.resolve_cached_checkout_path(path),
                    );
                    assert_eq!(git_split.kind, LocationKind::Branch);
                    assert_eq!(git_split.projects_line.as_deref(), Some("feat/alias"));

                    let plain = WorktreeCheckout::Plain { missing: false };
                    let plain_split = resolve_row_location_with_resolver(
                        Some(&project),
                        &[
                            PaneLocationInput {
                                label: "Alias",
                                cwd: Some(&alias_wt_str),
                                checkout: Some(&plain),
                            },
                            PaneLocationInput {
                                label: "Real",
                                cwd: Some(&real_wt_str),
                                checkout: Some(&plain),
                            },
                        ],
                        None,
                        LocationMode::Local,
                        |path| store.resolve_cached_checkout_path(path),
                    );
                    assert_eq!(plain_split.kind, LocationKind::Folder);
                    assert_eq!(plain_split.projects_line, None);

                    // Archiving only `s-alias` leaves `s-real` on the same worktree -> no option.
                    assert!(
                        emptied_managed_worktrees_for_archive(store, &["s-alias".into()], &[])
                            .is_empty()
                    );
                    // Archiving both sessions empties the managed worktree -> 1 option.
                    let emptied = emptied_managed_worktrees_for_archive(
                        store,
                        &["s-alias".into(), "s-real".into()],
                        &[],
                    );
                    assert_eq!(emptied.len(), 1);
                    assert_eq!(emptied[0].branch, "feat/alias");
                    assert_eq!(emptied[0].top, norm_wt);
                    assert_eq!(emptied[0].main_checkout, norm_repo);
                });
            });

            // Switching branch while ZERO file watchers are registered isolates manual
            // `refresh_worktrees_for_root(&alias_wt)` from the real daemon watcher.
            assert!(core.files.watched_roots().is_empty());
            run_git(&real_wt, &["switch", "-q", "feat/alias-v2"]);
            store.update(&mut cx, |store, cx| {
                assert_no_fs_syscalls(|| {
                    store.refresh_worktrees_for_root(&alias_wt, cx);
                });
            });
            wait_store_until(&mut cx, &store, "branch refreshed via alias root", |s| {
                matches!(
                    s.worktree_checkout_for(&real_wt_str, None),
                    Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/alias-v2"
                ) && matches!(
                    s.worktree_checkout_for(&alias_sub_str, None),
                    Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/alias-v2"
                )
            });

            // Enabling and releasing watch consumers performs zero UI-thread FS syscalls.
            store.update(&mut cx, |store, cx| {
                assert_no_fs_syscalls(|| store.add_worktree_watch_consumer(cx));
            });
            wait_store_until(&mut cx, &store, "worktree watch registered", |_| {
                core.files.watched_roots().contains(&norm_wt)
            });
            store.update(&mut cx, |store, cx| {
                assert_no_fs_syscalls(|| store.remove_worktree_watch_consumer(cx));
            });
            wait_store_until(&mut cx, &store, "watches unwatched cleanly", |_| {
                core.files.watched_roots().is_empty()
            });
        });
    }

    #[test]
    fn slow_worktree_fetch_base_and_watch_do_not_block_unrelated_local_project_1510() {
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::{Arc, Mutex};

        struct Gate {
            entered: std::sync::mpsc::Sender<()>,
            release: std::sync::mpsc::Receiver<()>,
        }

        struct StalledMountTransport {
            inner: runner_daemon::daemon::InProcessTransport,
            stalled_prefix: PathBuf,
            checkout_gate: Mutex<Option<Gate>>,
            base_gate: Mutex<Option<Gate>>,
            watch_gate: Mutex<Option<Gate>>,
        }

        impl StalledMountTransport {
            fn matches_stalled(&self, path: &Path) -> bool {
                same_normalized_checkout_path(
                    &normalize_checkout_path_lexical(path),
                    &self.stalled_prefix,
                ) || path.to_string_lossy().contains("wt-stalled")
            }

            fn maybe_wait(gate: &Mutex<Option<Gate>>) {
                if let Some(gate) = gate.lock().unwrap().take() {
                    let _ = gate.entered.send(());
                    let _ = gate.release.recv();
                }
            }
        }

        impl Transport for StalledMountTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                match &request {
                    Request::worktree_checkout { cwd, .. } if self.matches_stalled(cwd) => {
                        Self::maybe_wait(&self.checkout_gate);
                    }
                    Request::changes_commits { root, .. } if self.matches_stalled(root) => {
                        Self::maybe_wait(&self.base_gate);
                    }
                    Request::files_watch { root } if self.matches_stalled(root) => {
                        Self::maybe_wait(&self.watch_gate);
                    }
                    _ => {}
                }
                self.inner.call(request)
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                self.inner.subscribe()
            }
        }

        let temp = tempfile::Builder::new()
            .prefix("1510-isolated-")
            .tempdir()
            .unwrap();
        let stalled_repo = temp.path().join("stalled-repo");
        let stalled_wt = stalled_repo.join(".worktrees/wt-stalled");
        init_repo_with_worktree(&stalled_repo, &stalled_wt, "feat/stalled");

        let local_repo = temp.path().join("local-repo");
        let local_wt = local_repo.join(".worktrees/wt-local");
        init_repo_with_worktree(&local_repo, &local_wt, "feat/local");
        let local_wt_2 = local_repo.join(".worktrees/wt-local-2");
        run_git(
            &local_repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/local-2",
                local_wt_2.to_str().unwrap(),
            ],
        );

        let norm_stalled_wt = normalize_checkout_path(&stalled_wt);
        let norm_local_wt = normalize_checkout_path(&local_wt);
        let norm_local_wt_2 = normalize_checkout_path(&local_wt_2);
        let stalled_str = stalled_wt.to_string_lossy().into_owned();
        let local_str = local_wt.to_string_lossy().into_owned();
        let local_2_str = local_wt_2.to_string_lossy().into_owned();

        let (checkout_entered_tx, checkout_entered_rx) = std::sync::mpsc::channel();
        let (checkout_release_tx, checkout_release_rx) = std::sync::mpsc::channel();
        let (base_entered_tx, base_entered_rx) = std::sync::mpsc::channel();
        let (base_release_tx, base_release_rx) = std::sync::mpsc::channel();
        let (watch_entered_tx, watch_entered_rx) = std::sync::mpsc::channel();
        let (watch_release_tx, watch_release_rx) = std::sync::mpsc::channel();

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |s, _| s.test_core.clone());

        let transport = Arc::new(StalledMountTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            stalled_prefix: norm_stalled_wt.clone(),
            checkout_gate: Mutex::new(Some(Gate {
                entered: checkout_entered_tx,
                release: checkout_release_rx,
            })),
            base_gate: Mutex::new(Some(Gate {
                entered: base_entered_tx,
                release: base_release_rx,
            })),
            watch_gate: Mutex::new(Some(Gate {
                entered: watch_entered_tx,
                release: watch_release_rx,
            })),
        });
        store.update(&mut cx, |store, cx| {
            store.client = DaemonClient::new(transport);
            store.add_worktree_watch_consumer(cx);
        });

        {
            let conn = core.db.get().unwrap();
            // Register a stalled project so unbound (`project_id = None`) local queries
            // also prove they never stall on unrelated registered project roots.
            runner_daemon::repo::project::create(
                &conn,
                "Stalled Repo",
                Some(&stalled_repo.to_string_lossy()),
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('s-stalled', 'stopped', 'codex', 'codex', ?1),
                        ('s-local', 'stopped', 'codex', 'codex', ?2)",
                [stalled_str.as_str(), local_str.as_str()],
            )
            .unwrap();
        }
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });

        // 1. Wait until stalled checkout fetch is actively blocked, then prove local checkout
        //    AND local file watch complete while stalled checkout remains blocked.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if checkout_entered_rx.try_recv().is_ok() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for stalled worktree_checkout to enter gate"
            );
            std::thread::yield_now();
        }
        wait_store_until(
            &mut cx,
            &store,
            "local checkout and watch complete while stalled checkout is blocked",
            |s| {
                matches!(
                    s.worktree_checkout_for(&local_str, None),
                    Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/local"
                ) && s.worktree_checkout_for(&stalled_str, None).is_none()
                    && core.files.watched_roots().contains(&norm_local_wt)
            },
        );

        // 2. Release stalled checkout so the stalled domain advances to `auto_base`,
        //    then prove local `auto_base` resolves while stalled `auto_base` is blocked.
        store.update(&mut cx, |store, cx| {
            store.ensure_worktree_auto_base(&norm_stalled_wt, cx);
            store.ensure_worktree_auto_base(&norm_local_wt, cx);
        });
        wait_store_until(
            &mut cx,
            &store,
            "local auto_base resolves while stalled domain is still blocked",
            |s| {
                s.worktree_auto_base_for(&norm_local_wt) == Some(Some("main"))
                    && s.worktree_auto_base_for(&norm_stalled_wt).is_none()
            },
        );
        let _ = checkout_release_tx.send(());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if base_entered_rx.try_recv().is_ok() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for stalled auto_base to enter gate"
            );
            std::thread::yield_now();
        }

        // 3. Release stalled auto_base so the stalled domain enters `files_watch`; while
        //    stalled watch is blocked, adding a second local worktree still watches immediately.
        let _ = base_release_tx.send(());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if watch_entered_rx.try_recv().is_ok() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for stalled files_watch to enter gate"
            );
            std::thread::yield_now();
        }
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('s-local-2', 'stopped', 'codex', 'codex', ?1)",
                [local_2_str.as_str()],
            )
            .unwrap();
        }
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        wait_store_until(
            &mut cx,
            &store,
            "second local watch completes while stalled watch is blocked",
            |s| {
                matches!(
                    s.worktree_checkout_for(&local_2_str, None),
                    Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/local-2"
                ) && core.files.watched_roots().contains(&norm_local_wt_2)
                    && !core.files.watched_roots().contains(&norm_stalled_wt)
            },
        );

        // Release remaining stalled watch gate and clean up watches before teardown.
        let _ = watch_release_tx.send(());
        wait_store_until(
            &mut cx,
            &store,
            "stalled entries finish after release",
            |s| {
                s.worktree_auto_base_for(&norm_stalled_wt) == Some(Some("main"))
                    && core.files.watched_roots().contains(&norm_stalled_wt)
            },
        );
        store.update(&mut cx, |store, cx| {
            store.remove_worktree_watch_consumer(cx);
        });
        wait_store_until(&mut cx, &store, "all watches dropped on cleanup", |_| {
            core.files.watched_roots().is_empty()
        });
    }

    #[test]
    fn events_bg_task_handles_files_changed_without_fs_syscalls_or_stalling_events_1510() {
        use runner_core::protocol::files::{FilesChanged, FILES_CHANGED_EVENT};
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        struct CountingTransport {
            inner: runner_daemon::daemon::InProcessTransport,
            worktree_checkouts: Arc<AtomicUsize>,
        }

        impl Transport for CountingTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                if matches!(request, Request::worktree_checkout { .. }) {
                    self.worktree_checkouts.fetch_add(1, Ordering::AcqRel);
                }
                self.inner.call(request)
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                self.inner.subscribe()
            }
        }

        let temp = tempfile::Builder::new()
            .prefix("1510-events-")
            .tempdir()
            .unwrap();
        let repo = temp.path().join("repo");
        let wt = repo.join(".worktrees/feat-ev");
        init_repo_with_worktree(&repo, &wt, "feat/ev");
        let norm_wt = normalize_checkout_path(&wt);
        let wt_str = wt.to_string_lossy().into_owned();

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |s, _| s.test_core.clone());
        let checkout_calls = Arc::new(AtomicUsize::new(0));
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(Arc::new(CountingTransport {
                inner: runner_daemon::daemon::InProcessTransport(core.clone()),
                worktree_checkouts: Arc::clone(&checkout_calls),
            }));
        });
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('s-ev', 'stopped', 'codex', 'codex', ?1)",
                [wt_str.as_str()],
            )
            .unwrap();
        }
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        wait_store_until(&mut cx, &store, "initial feat/ev cached", |s| {
            matches!(
                s.worktree_checkout_for(&wt_str, None),
                Some(WorktreeCheckout::Git { branch: Some(b), missing: false, .. }) if b == "feat/ev"
            )
        });

        // 1. Normal `FilesChanged` (`root_missing: false`) and legacy payloads without
        //    `root_missing` (even when the root is absent on disk!) must NOT invoke
        //    `is_existing_dir` or trigger worktree refreshes, and must not stall
        //    subsequent unrelated daemon events.
        let calls_before = checkout_calls.load(Ordering::Acquire);
        let activity_before = store.read_with(&cx, |s, _| s.revisions.activity);
        std::fs::remove_dir_all(&wt).unwrap();
        core.events.emit(
            FILES_CHANGED_EVENT,
            &FilesChanged {
                root: norm_wt.clone(),
                folders: vec![String::new()],
                paths: vec!["README.md".into()],
                root_missing: false,
                watch_id: 0,
                flush_seq: None,
            },
        );
        core.events.emit(
            FILES_CHANGED_EVENT,
            &serde_json::json!({
                "root": norm_wt,
                "folders": [""],
                "paths": []
            }),
        );
        core.events
            .emit("window_focus_map", &serde_json::Value::Null);
        wait_store_until(
            &mut cx,
            &store,
            "unrelated window_focus_map delivered without stall",
            |s| s.revisions.activity > activity_before,
        );
        assert_eq!(
            checkout_calls.load(Ordering::Acquire),
            calls_before,
            "root_missing=false and legacy FilesChanged must not trigger worktree refresh"
        );

        // 2. `FilesChanged` with `root_missing: true` refreshes the removed worktree to
        //    `missing: true` while unrelated daemon events continue flowing immediately.
        let activity_before_missing = store.read_with(&cx, |s, _| s.revisions.activity);
        core.events.emit(
            FILES_CHANGED_EVENT,
            &FilesChanged {
                root: norm_wt,
                folders: vec![String::new()],
                paths: Vec::new(),
                root_missing: true,
                watch_id: 0,
                flush_seq: None,
            },
        );
        core.events
            .emit("window_focus_map", &serde_json::Value::Null);
        wait_store_until(
            &mut cx,
            &store,
            "root_missing=true refreshes removed worktree and delivers unrelated events",
            |s| {
                s.revisions.activity > activity_before_missing
                    && matches!(
                        s.worktree_checkout_for(&wt_str, None),
                        Some(WorktreeCheckout::Git { missing: true, branch: Some(b), .. }) if b == "feat/ev"
                    )
            },
        );
    }

    #[test]
    fn finite_capacity_transport_preserves_local_and_foreground_rpcs_and_retries_failed_watch_1510()
    {
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Arc, Condvar, Mutex};

        const MAX_RUNNING: usize = 8;
        const MAX_QUEUED: usize = 64;

        struct FiniteCapacityTransport {
            inner: runner_daemon::daemon::InProcessTransport,
            stalled_marker: String,
            slots: (Mutex<(usize, usize)>, Condvar),
            stalled_release: (Mutex<bool>, Condvar),
            stalled_active: AtomicUsize,
            stalled_peak: AtomicUsize,
            total_peak: AtomicUsize,
            fail_next_local_watch: AtomicBool,
            local_watch_attempts: AtomicUsize,
        }

        impl FiniteCapacityTransport {
            fn acquire_slot(&self) -> Result<(), ClientError> {
                let (lock, cvar) = &self.slots;
                let mut guard = lock.lock().unwrap();
                if guard.0 >= MAX_RUNNING {
                    if guard.1 >= MAX_QUEUED {
                        return Err(ClientError::msg("connection queue saturated"));
                    }
                    guard.1 += 1;
                    while guard.0 >= MAX_RUNNING {
                        guard = cvar.wait(guard).unwrap();
                    }
                    guard.1 -= 1;
                }
                guard.0 += 1;
                self.total_peak.fetch_max(guard.0, Ordering::AcqRel);
                Ok(())
            }

            fn release_slot(&self) {
                let (lock, cvar) = &self.slots;
                let mut guard = lock.lock().unwrap();
                guard.0 -= 1;
                cvar.notify_one();
            }
        }

        impl Transport for FiniteCapacityTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                self.acquire_slot()?;
                struct SlotGuard<'a>(&'a FiniteCapacityTransport);
                impl Drop for SlotGuard<'_> {
                    fn drop(&mut self) {
                        self.0.release_slot();
                    }
                }
                let _slot = SlotGuard(self);

                match &request {
                    Request::worktree_checkout { cwd, .. }
                        if cwd.to_string_lossy().contains(&self.stalled_marker) =>
                    {
                        let active = self.stalled_active.fetch_add(1, Ordering::AcqRel) + 1;
                        self.stalled_peak.fetch_max(active, Ordering::AcqRel);
                        let (lock, cvar) = &self.stalled_release;
                        let mut released = lock.lock().unwrap();
                        while !*released {
                            released = cvar.wait(released).unwrap();
                        }
                        self.stalled_active.fetch_sub(1, Ordering::AcqRel);
                    }
                    Request::files_watch { root }
                        if !root.to_string_lossy().contains(&self.stalled_marker) =>
                    {
                        self.local_watch_attempts.fetch_add(1, Ordering::AcqRel);
                        if self.fail_next_local_watch.swap(false, Ordering::AcqRel) {
                            return Err(ClientError::msg("injected watch failure"));
                        }
                    }
                    _ => {}
                }
                self.inner.call(request)
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                self.inner.subscribe()
            }
        }

        let temp = tempfile::Builder::new()
            .prefix("1510-finite-cap-")
            .tempdir()
            .unwrap();
        let stalled_repo = temp.path().join("stalled-repo");
        let stalled_wt_0 = stalled_repo.join(".worktrees/wt-stalled-0");
        init_repo_with_worktree(&stalled_repo, &stalled_wt_0, "feat/stalled-0");
        let mut stalled_wts = vec![stalled_wt_0];
        for i in 1..10usize {
            let wt = stalled_repo.join(format!(".worktrees/wt-stalled-{i}"));
            run_git(
                &stalled_repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    &format!("feat/stalled-{i}"),
                    wt.to_str().unwrap(),
                ],
            );
            stalled_wts.push(wt);
        }

        let local_repo = temp.path().join("local-repo");
        let local_wt = local_repo.join(".worktrees/wt-local");
        init_repo_with_worktree(&local_repo, &local_wt, "feat/local");
        let norm_local_wt = normalize_checkout_path(&local_wt);
        let local_str = local_wt.to_string_lossy().into_owned();

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |s, _| s.test_core.clone());

        let transport = Arc::new(FiniteCapacityTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            stalled_marker: "wt-stalled-".into(),
            slots: (Mutex::new((0, 0)), Condvar::new()),
            stalled_release: (Mutex::new(false), Condvar::new()),
            stalled_active: AtomicUsize::new(0),
            stalled_peak: AtomicUsize::new(0),
            total_peak: AtomicUsize::new(0),
            fail_next_local_watch: AtomicBool::new(true),
            local_watch_attempts: AtomicUsize::new(0),
        });
        let client = DaemonClient::new(Arc::clone(&transport) as Arc<dyn Transport>);
        store.update(&mut cx, |store, cx| {
            store.client = client.clone();
            store.add_worktree_watch_consumer(cx);
        });

        {
            let conn = core.db.get().unwrap();
            runner_daemon::repo::project::create(
                &conn,
                "Stalled Project",
                Some(&stalled_repo.to_string_lossy()),
            )
            .unwrap();
            for (i, wt) in stalled_wts.iter().enumerate() {
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                     VALUES (?1, 'stopped', 'codex', 'codex', ?2)",
                    [format!("s-stalled-{i}"), wt.to_string_lossy().into_owned()],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('s-local', 'stopped', 'codex', 'codex', ?1)",
                [local_str.as_str()],
            )
            .unwrap();
        }
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });

        // 1. Wait until one stalled key is actively blocked and the unrelated local key resolves,
        //    proving 10 blocked keys on one stalled mount occupy at most 1 slot and never starve
        //    either local checkouts or foreground RPCs (`window_register`).
        wait_store_until(
            &mut cx,
            &store,
            "stalled mount blocked on 1 slot while local checkout resolves and watch attempt fails",
            |s| {
                transport.stalled_active.load(Ordering::Acquire) == 1
                    && matches!(
                        s.worktree_checkout_for(&local_str, None),
                        Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/local"
                    )
                    && transport.local_watch_attempts.load(Ordering::Acquire) >= 1
                    && s.worktree_scheduler.watches.in_flight.is_empty()
            },
        );
        assert_eq!(
            transport.stalled_peak.load(Ordering::Acquire),
            1,
            "ten stalled keys on one mount must use at most 1 in-flight slot"
        );
        assert!(
            transport.total_peak.load(Ordering::Acquire) <= MAX_WORKTREE_IN_FLIGHT + 1,
            "worktree traffic must preserve connection capacity for foreground RPCs"
        );

        // Foreground `window_register` succeeds immediately while stalled keys stay blocked.
        client.window_register("win-1510-fg").unwrap();

        // 2. The injected `files_watch` failure must NOT have recorded the root as watched,
        //    so a subsequent `sync_worktree_watches` retries and succeeds.
        store.read_with(&cx, |s, _| {
            assert!(
                s.worktree_scheduler.watches.watched_roots.is_empty(),
                "failed watch registration must not be recorded as watched"
            );
        });
        assert!(!core.files.watched_roots().contains(&norm_local_wt));
        store.update(&mut cx, |store, cx| {
            store.sync_worktree_watches(cx);
        });
        wait_store_until(
            &mut cx,
            &store,
            "failed watch recovers on retry while stalled mount stays blocked",
            |s| {
                core.files.watched_roots().contains(&norm_local_wt)
                    && s.worktree_scheduler
                        .watches
                        .watched_roots
                        .contains_key(&LogicalRootKey::local_normalized(&norm_local_wt))
            },
        );

        // Release stalled mount and clean up watches before teardown.
        {
            let (lock, cvar) = &transport.stalled_release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        wait_store_until(
            &mut cx,
            &store,
            "all stalled checkouts resolve after release",
            |s| {
                stalled_wts.iter().all(|wt| {
                    s.worktree_checkout_for(&wt.to_string_lossy(), None)
                        .is_some()
                })
            },
        );
        store.update(&mut cx, |store, cx| {
            store.remove_worktree_watch_consumer(cx);
        });
        wait_store_until(&mut cx, &store, "watches released on cleanup", |_| {
            core.files.watched_roots().is_empty()
        });
    }

    #[cfg(unix)]
    #[test]
    fn canonical_cache_preserves_parent_dir_across_symlink_in_both_completion_orders_1510() {
        use crate::surfaces::sidebar::{
            emptied_managed_worktrees_for_archive, resolve_row_location_with_resolver,
            LocationKind, LocationMode, PaneLocationInput,
        };
        use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::{Arc, Mutex};

        struct OneShotGate {
            entered: std::sync::mpsc::Sender<()>,
            release: std::sync::mpsc::Receiver<()>,
        }

        struct OrderedPathTransport {
            inner: runner_daemon::daemon::InProcessTransport,
            gated_cwd: String,
            gate: Mutex<Option<OneShotGate>>,
        }

        impl Transport for OrderedPathTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                if let Request::worktree_checkout { cwd, .. } = &request
                    && cwd.to_string_lossy() == self.gated_cwd
                    && let Some(gate) = self.gate.lock().unwrap().take()
                {
                    let _ = gate.entered.send(());
                    let _ = gate.release.recv();
                }
                self.inner.call(request)
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                self.inner.subscribe()
            }
        }

        for delay_symlink_parent in [false, true] {
            let temp = tempfile::Builder::new()
                .prefix("1510-symlink-parent-")
                .tempdir()
                .unwrap();
            let dir_a = temp.path().join("a");
            let dir_b = temp.path().join("b");
            let repo_a = dir_a.join("repo-a");
            let repo_b = dir_b.join("repo-b");
            let wt_a = dir_a.join("wt");
            let wt_b = dir_b.join("wt");
            let sub_b = dir_b.join("sub");
            std::fs::create_dir_all(&sub_b).unwrap();

            init_repo_with_worktree(&repo_a, &wt_a, "feat/a-wt");
            // Initialize `repo_b` on `master` (no `main` branch) so `wt_a` and `wt_b`
            // resolve distinct `auto_base` values ("main" vs "master").
            std::fs::create_dir_all(&repo_b).unwrap();
            run_git(&repo_b, &["init", "-q", "-b", "master"]);
            std::fs::write(repo_b.join("README.md"), "base\n").unwrap();
            run_git(&repo_b, &["add", "-A"]);
            run_git(&repo_b, &["commit", "-q", "-m", "init"]);
            run_git(
                &repo_b,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat/b-wt",
                    wt_b.to_str().unwrap(),
                ],
            );
            run_git(&wt_a, &["commit", "--allow-empty", "-q", "-m", "a-commit"]);
            run_git(&wt_b, &["commit", "--allow-empty", "-q", "-m", "b-commit"]);

            // `a/link` -> `b/sub`, so `a/link/../wt` resolves to `b/wt` (NOT `a/wt`!).
            std::os::unix::fs::symlink(&sub_b, dir_a.join("link")).unwrap();
            let symlink_parent_wt = dir_a.join("link").join("..").join("wt");
            let symlink_parent_str = symlink_parent_wt.to_string_lossy().into_owned();
            let direct_a_str = wt_a.to_string_lossy().into_owned();

            let norm_wt_a = normalize_checkout_path(&wt_a);
            let norm_wt_b = normalize_checkout_path(&wt_b);
            assert_ne!(norm_wt_a, norm_wt_b);
            assert_eq!(normalize_checkout_path(&symlink_parent_wt), norm_wt_b);

            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let gated_cwd = if delay_symlink_parent {
                symlink_parent_str.clone()
            } else {
                direct_a_str.clone()
            };

            let mut cx = gpui::TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let core = store.read_with(&cx, |s, _| s.test_core.clone());
            store.update(&mut cx, |store, cx| {
                store.client = DaemonClient::new(Arc::new(OrderedPathTransport {
                    inner: runner_daemon::daemon::InProcessTransport(core.clone()),
                    gated_cwd: gated_cwd.clone(),
                    gate: Mutex::new(Some(OneShotGate {
                        entered: entered_tx,
                        release: release_rx,
                    })),
                }));
                store.add_worktree_watch_consumer(cx);
            });
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                     VALUES ('s-a', 'stopped', 'codex', 'codex', ?1),
                            ('s-b', 'stopped', 'codex', 'codex', ?2)",
                    [direct_a_str.as_str(), symlink_parent_str.as_str()],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });

            // Wait until the gated key is blocked and the first key has already completed.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                cx.run_until_parked();
                if entered_rx.try_recv().is_ok() {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for gated path (delay_symlink_parent={delay_symlink_parent})"
                );
                std::thread::yield_now();
            }
            let first_cwd = if delay_symlink_parent {
                &direct_a_str
            } else {
                &symlink_parent_str
            };
            wait_store_until(
                &mut cx,
                &store,
                "first path completes before gated path is released",
                |s| s.worktree_checkout_for(first_cwd, None).is_some(),
            );

            // Release the second path so completion order is strictly deterministic.
            let _ = release_tx.send(());
            wait_store_until(
                &mut cx,
                &store,
                "both distinct worktrees resolved and watched",
                |s| {
                    s.worktree_checkout_for(&direct_a_str, None).is_some()
                        && s.worktree_checkout_for(&symlink_parent_str, None).is_some()
                        && core.files.watched_roots().contains(&norm_wt_a)
                        && core.files.watched_roots().contains(&norm_wt_b)
                },
            );

            // Clear the cached canonical alias before requesting auto_base with the raw
            // `a/link/../wt` spelling to prove `ensure_worktree_auto_base` never collapses `..`
            // prior to off-thread canonicalization.
            store.update(&mut cx, |store, cx| {
                store
                    .worktree_scheduler
                    .paths
                    .canonical_paths
                    .remove(&checkout_alias_lookup_key(&symlink_parent_wt));
                assert_no_fs_syscalls(|| {
                    store.ensure_worktree_auto_base(&symlink_parent_wt, cx);
                    store.ensure_worktree_auto_base(&wt_a, cx);
                });
            });
            wait_store_until(
                &mut cx,
                &store,
                "auto_base resolved for both distinct worktrees",
                |s| {
                    s.worktree_auto_base_for(&symlink_parent_wt).is_some()
                        && s.worktree_auto_base_for(&wt_a).is_some()
                },
            );

            store.read_with(&cx, |store, _| {
                assert_no_fs_syscalls(|| {
                    assert_eq!(store.resolve_cached_checkout_path(&wt_a), norm_wt_a);
                    assert_eq!(
                        store.resolve_cached_checkout_path(&symlink_parent_wt),
                        norm_wt_b
                    );
                    assert_eq!(store.worktree_auto_base_for(&wt_a), Some(Some("main")));
                    assert_eq!(
                        store.worktree_auto_base_for(&symlink_parent_wt),
                        Some(Some("master"))
                    );
                    assert_eq!(
                        store.worktree_auto_base_for(&norm_wt_b),
                        Some(Some("master"))
                    );
                    assert!(matches!(
                        store.worktree_checkout_for(&direct_a_str, None),
                        Some(WorktreeCheckout::Git { top, branch: Some(b), .. })
                            if top == &norm_wt_a && b == "feat/a-wt"
                    ));
                    assert!(matches!(
                        store.worktree_checkout_for(&symlink_parent_str, None),
                        Some(WorktreeCheckout::Git { top, branch: Some(b), .. })
                            if top == &norm_wt_b && b == "feat/b-wt"
                    ));

                    let checkout_a = store.worktree_checkout_for(&direct_a_str, None);
                    let checkout_b = store.worktree_checkout_for(&symlink_parent_str, None);
                    let loc = resolve_row_location_with_resolver(
                        None,
                        &[
                            PaneLocationInput {
                                label: "A",
                                cwd: Some(&direct_a_str),
                                checkout: checkout_a,
                            },
                            PaneLocationInput {
                                label: "B",
                                cwd: Some(&symlink_parent_str),
                                checkout: checkout_b,
                            },
                        ],
                        None,
                        LocationMode::Local,
                        |path| store.resolve_cached_checkout_path(path),
                    );
                    assert_eq!(loc.kind, LocationKind::MultipleCheckouts);

                    // Unmanaged external worktrees shouldn't trigger managed cleanup,
                    // and archive occupancy checks stay zero-syscall and conflate nothing.
                    assert!(
                        emptied_managed_worktrees_for_archive(store, &["s-a".into()], &[])
                            .is_empty()
                    );
                });
            });

            store.update(&mut cx, |store, cx| {
                store.remove_worktree_watch_consumer(cx);
            });
            wait_store_until(&mut cx, &store, "watches cleared", |_| {
                core.files.watched_roots().is_empty()
            });
        }
    }

    #[test]
    fn archive_suppresses_cleanup_while_surviving_checkout_is_pending_1510() {
        use crate::surfaces::sidebar::emptied_managed_worktrees_for_archive;
        use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::{Arc, Mutex};

        struct PendingGate {
            entered: std::sync::mpsc::Sender<()>,
            release: std::sync::mpsc::Receiver<()>,
        }

        struct GateSingleCwdTransport {
            inner: runner_daemon::daemon::InProcessTransport,
            gated_cwd: String,
            gate: Mutex<Option<PendingGate>>,
        }

        impl Transport for GateSingleCwdTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                if let Request::worktree_checkout { cwd, .. } = &request
                    && cwd.to_string_lossy() == self.gated_cwd
                    && let Some(gate) = self.gate.lock().unwrap().take()
                {
                    let _ = gate.entered.send(());
                    let _ = gate.release.recv();
                }
                self.inner.call(request)
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                self.inner.subscribe()
            }
        }

        let temp = tempfile::Builder::new()
            .prefix("1510-archive-pending-")
            .tempdir()
            .unwrap();
        let repo = temp.path().join("repo");
        let wt = repo.join(".worktrees/feat-shared");
        init_repo_with_worktree(&repo, &wt, "feat/shared");
        let wt_sub = wt.join("nested");
        std::fs::create_dir_all(&wt_sub).unwrap();
        let other_wt = repo.join(".worktrees/feat-other");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/other",
                other_wt.to_str().unwrap(),
            ],
        );

        let wt_str = wt.to_string_lossy().into_owned();
        let wt_sub_str = wt_sub.to_string_lossy().into_owned();
        let other_wt_str = other_wt.to_string_lossy().into_owned();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |s, _| s.test_core.clone());
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(Arc::new(GateSingleCwdTransport {
                inner: runner_daemon::daemon::InProcessTransport(core.clone()),
                gated_cwd: wt_sub_str.clone(),
                gate: Mutex::new(Some(PendingGate {
                    entered: entered_tx,
                    release: release_rx,
                })),
            }));
        });

        // Insert Chat A at linked root `wt` and surviving Chat B at subdirectory `wt/nested`.
        let (proj_a_id, proj_b_id) = {
            let conn = core.db.get().unwrap();
            let proj_a = runner_daemon::repo::project::create(
                &conn,
                "Proj A",
                Some(&repo.to_string_lossy()),
            )
            .unwrap();
            let proj_b =
                runner_daemon::repo::project::create(&conn, "Proj B", Some(&wt_sub_str)).unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                 VALUES ('chat-a', 'stopped', 'codex', 'codex', ?1, ?2),
                        ('chat-b', 'stopped', 'codex', 'codex', ?3, ?4)",
                [
                    proj_a.id.as_str(),
                    wt_str.as_str(),
                    proj_b.id.as_str(),
                    wt_sub_str.as_str(),
                ],
            )
            .unwrap();
            (proj_a.id, proj_b.id)
        };
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });

        // Wait until Chat A is resolved AND Chat B is actively pending inside the gate.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if entered_rx.try_recv().is_ok() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for chat-b checkout to enter gate"
            );
            std::thread::yield_now();
        }
        wait_store_until(
            &mut cx,
            &store,
            "chat-a resolved while chat-b remains pending",
            |s| {
                s.worktree_checkout_for(&wt_str, Some(&proj_a_id)).is_some()
                    && s.worktree_checkout_for(&wt_sub_str, Some(&proj_b_id))
                        .is_none()
            },
        );

        // While surviving Chat B is pending, archive MUST suppress cleanup options for Chat A.
        store.read_with(&cx, |store, _| {
            assert_no_fs_syscalls(|| {
                assert!(
                    emptied_managed_worktrees_for_archive(store, &["chat-a".into()], &[])
                        .is_empty(),
                    "must not offer worktree cleanup while a surviving checkout is pending"
                );
            });
        });

        // Once Chat B resolves to the same worktree, archiving Chat A still offers nothing.
        let _ = release_tx.send(());
        wait_store_until(&mut cx, &store, "chat-b resolved", |s| {
            s.worktree_checkout_for(&wt_sub_str, Some(&proj_b_id))
                .is_some()
        });
        store.read_with(&cx, |store, _| {
            assert_no_fs_syscalls(|| {
                assert!(
                    emptied_managed_worktrees_for_archive(store, &["chat-a".into()], &[])
                        .is_empty()
                );
                // Archiving both A and B empties `wt` -> offers cleanup cleanly.
                let emptied = emptied_managed_worktrees_for_archive(
                    store,
                    &["chat-a".into(), "chat-b".into()],
                    &[],
                );
                assert_eq!(emptied.len(), 1);
                assert_eq!(emptied[0].branch, "feat/shared");
            });
        });

        // Adding a surviving chat on an unrelated worktree still offers `feat/shared` once resolved.
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('chat-c', 'stopped', 'codex', 'codex', ?1)",
                [other_wt_str.as_str()],
            )
            .unwrap();
        }
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        wait_store_until(&mut cx, &store, "chat-c resolved", |s| {
            s.worktree_checkout_for(&other_wt_str, None).is_some()
        });
        store.read_with(&cx, |store, _| {
            assert_no_fs_syscalls(|| {
                let emptied = emptied_managed_worktrees_for_archive(
                    store,
                    &["chat-a".into(), "chat-b".into()],
                    &[],
                );
                assert_eq!(emptied.len(), 1);
                assert_eq!(emptied[0].branch, "feat/shared");
            });
        });
    }

    #[cfg(unix)]
    #[test]
    fn four_symlinked_external_projects_do_not_starve_local_checkout_1510() {
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Condvar, Mutex};

        // Also verify storage-identity domain grouping directly across nonstandard mounts
        // (distinct physical volume IDs collapse 4 different projects into 1 Volume domain).
        let local_vol = VolumeIdentity::Device(1);
        let external_vol = VolumeIdentity::Device(42);
        let projects_meta = (0..4)
            .map(|i| (format!("p-{i}"), format!("/data/custom-mount/proj-{i}")))
            .collect::<Vec<_>>();
        let domains = (0..4)
            .map(|i| {
                resolve_storage_domain(
                    Path::new(&format!("/home/dev/link/proj-{i}")),
                    Path::new(&format!("/data/custom-mount/proj-{i}")),
                    Some(external_vol.clone()),
                    Some(&local_vol),
                    None,
                    Some(&format!("p-{i}")),
                    &projects_meta,
                )
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(
            domains.len(),
            1,
            "four distinct projects on one external volume must share one Volume domain"
        );
        assert_eq!(
            domains.into_iter().next(),
            Some(WorktreeRpcDomain::Volume(external_vol))
        );

        struct GatedExternalTransport {
            inner: runner_daemon::daemon::InProcessTransport,
            external_marker: String,
            release: (Mutex<bool>, Condvar),
            external_active: AtomicUsize,
            external_peak: AtomicUsize,
        }

        impl Transport for GatedExternalTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                if let Request::worktree_checkout { cwd, .. } = &request
                    && cwd.to_string_lossy().contains(&self.external_marker)
                {
                    let active = self.external_active.fetch_add(1, Ordering::AcqRel) + 1;
                    self.external_peak.fetch_max(active, Ordering::AcqRel);
                    let (lock, cvar) = &self.release;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cvar.wait(released).unwrap();
                    }
                    self.external_active.fetch_sub(1, Ordering::AcqRel);
                }
                self.inner.call(request)
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                self.inner.subscribe()
            }
        }

        let temp = tempfile::Builder::new()
            .prefix("1510-four-alias-projects-")
            .tempdir()
            .unwrap();
        let external_root = temp.path().join("external-disk");
        std::fs::create_dir_all(&external_root).unwrap();
        let alias_root = temp.path().join("alias-repos");
        std::os::unix::fs::symlink(&external_root, &alias_root).unwrap();

        let mut alias_wts = Vec::new();
        for i in 0..4usize {
            let real_repo = external_root.join(format!("proj-{i}"));
            let real_wt = real_repo.join(format!(".worktrees/wt-{i}"));
            init_repo_with_worktree(&real_repo, &real_wt, &format!("feat/ext-{i}"));
            let alias_repo = alias_root.join(format!("proj-{i}"));
            let alias_wt = alias_repo.join(format!(".worktrees/wt-{i}"));
            alias_wts.push((alias_repo, alias_wt));
        }

        let local_repo = temp.path().join("local-only-repo");
        let local_wt = local_repo.join(".worktrees/wt-local");
        init_repo_with_worktree(&local_repo, &local_wt, "feat/local-fast");
        let local_wt_str = local_wt.to_string_lossy().into_owned();

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |s, _| s.test_core.clone());

        let transport = Arc::new(GatedExternalTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            external_marker: "alias-repos".into(),
            release: (Mutex::new(false), Condvar::new()),
            external_active: AtomicUsize::new(0),
            external_peak: AtomicUsize::new(0),
        });
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(Arc::clone(&transport) as Arc<dyn Transport>);
        });

        // Register 4 DISTINCT projects under the symlinked `alias-repos/proj-{0..3}`
        // (matching `MAX_WORKTREE_IN_FLIGHT == 4`) plus 1 unrelated local checkout outside it.
        {
            let conn = core.db.get().unwrap();
            for (i, (alias_repo, alias_wt)) in alias_wts.iter().enumerate() {
                let proj = runner_daemon::repo::project::create(
                    &conn,
                    &format!("Ext {i}"),
                    Some(&alias_repo.to_string_lossy()),
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                     VALUES (?1, 'stopped', 'codex', 'codex', ?2, ?3)",
                    [
                        format!("s-ext-{i}"),
                        proj.id,
                        alias_wt.to_string_lossy().into_owned(),
                    ],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('s-local', 'stopped', 'codex', 'codex', ?1)",
                [local_wt_str.as_str()],
            )
            .unwrap();
        }
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });

        // Cold startup (empty canonical cache): local checkout MUST arrive BEFORE releasing
        // the 4 symlinked external projects, and those 4 projects must occupy at most 1 slot.
        wait_store_until(
            &mut cx,
            &store,
            "local checkout resolves while 4 distinct symlinked external projects stay blocked",
            |s| {
                transport.external_active.load(Ordering::Acquire) == 1
                    && matches!(
                        s.worktree_checkout_for(&local_wt_str, None),
                        Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/local-fast"
                    )
            },
        );
        assert_eq!(
            transport.external_peak.load(Ordering::Acquire),
            1,
            "four symlinked projects on one backing root must occupy at most 1 RPC slot"
        );

        // Release the 4 external projects and verify all complete cleanly.
        {
            let (lock, cvar) = &transport.release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        wait_store_until(
            &mut cx,
            &store,
            "all four external projects resolve after release",
            |s| {
                alias_wts.iter().enumerate().all(|(i, (_, wt))| {
                    matches!(
                        s.worktree_checkout_for(&wt.to_string_lossy(), None),
                        Some(WorktreeCheckout::Git { branch: Some(b), .. })
                            if b == &format!("feat/ext-{i}")
                    )
                })
            },
        );
    }

    #[test]
    fn reconnect_during_in_flight_watch_never_leaks_subscription_on_replacement_daemon_1510() {
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        struct WatchGate {
            entered: std::sync::mpsc::Sender<()>,
            release: std::sync::mpsc::Receiver<()>,
        }

        struct PhysicalConnectionTransport {
            core: runner_daemon::AppCore,
            before_watch_gate: Mutex<Option<WatchGate>>,
            after_watch_gate: Mutex<Option<WatchGate>>,
            watch_calls: AtomicUsize,
            unwatch_calls: AtomicUsize,
        }

        impl PhysicalConnectionTransport {
            fn new(core: runner_daemon::AppCore) -> Arc<Self> {
                Arc::new(Self {
                    core,
                    before_watch_gate: Mutex::new(None),
                    after_watch_gate: Mutex::new(None),
                    watch_calls: AtomicUsize::new(0),
                    unwatch_calls: AtomicUsize::new(0),
                })
            }
        }

        impl Transport for PhysicalConnectionTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                let is_watch = matches!(request, Request::files_watch { .. });
                let is_unwatch = matches!(request, Request::files_unwatch { .. });
                if is_watch {
                    self.watch_calls.fetch_add(1, Ordering::AcqRel);
                    if let Some(gate) = self.before_watch_gate.lock().unwrap().take() {
                        let _ = gate.entered.send(());
                        let _ = gate.release.recv();
                    }
                } else if is_unwatch {
                    self.unwatch_calls.fetch_add(1, Ordering::AcqRel);
                }
                let result =
                    runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request);
                if is_watch
                    && result.is_ok()
                    && let Some(gate) = self.after_watch_gate.lock().unwrap().take()
                {
                    let _ = gate.entered.send(());
                    let _ = gate.release.recv();
                }
                result
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                runner_daemon::daemon::InProcessTransport(self.core.clone()).subscribe()
            }
        }

        struct SwappableDaemonTransport {
            active: Mutex<(u64, Arc<PhysicalConnectionTransport>)>,
        }

        impl SwappableDaemonTransport {
            fn new(initial: Arc<PhysicalConnectionTransport>) -> Arc<Self> {
                Arc::new(Self {
                    active: Mutex::new((0, initial)),
                })
            }

            fn swap_to(&self, next: Arc<PhysicalConnectionTransport>) -> u64 {
                let mut slot = self.active.lock().unwrap();
                slot.0 = slot.0.wrapping_add(1);
                slot.1 = next;
                slot.0
            }
        }

        impl Transport for SwappableDaemonTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                let active = Arc::clone(&self.active.lock().unwrap().1);
                active.call(request)
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                let active = Arc::clone(&self.active.lock().unwrap().1);
                active.subscribe()
            }
        }

        impl runner_app::bootstrap::ConnectionPin for SwappableDaemonTransport {
            fn generation(&self) -> u64 {
                self.active.lock().unwrap().0
            }

            fn pinned_connection(&self) -> (u64, DaemonClient) {
                let slot = self.active.lock().unwrap();
                (
                    slot.0,
                    DaemonClient::new(Arc::clone(&slot.1) as Arc<dyn Transport>),
                )
            }
        }

        let wait_gate = |cx: &mut gpui::TestAppContext,
                         entered_rx: &std::sync::mpsc::Receiver<()>,
                         label: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                cx.run_until_parked();
                if entered_rx.try_recv().is_ok() {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for {label}"
                );
                std::thread::yield_now();
            }
        };

        let new_replacement_core = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            let env = Arc::new(std::sync::RwLock::new(
                runner_daemon::shell_path::LoginShellEnv::default(),
            ));
            let discovery = Arc::new(std::sync::RwLock::new(
                runner_daemon::shell_path::DiscoveryState::startup(None, None),
            ));
            crate::test_support::core(
                Arc::new(runner_daemon::db::open_fixture_pool(&dir.join("runner.db")).unwrap()),
                dir.to_path_buf(),
                runner_daemon::session::SessionManager::new(
                    env.clone(),
                    discovery.clone(),
                    Arc::new(runner_daemon::session::pty_runtime::PtyRuntime::new()),
                ),
                env,
                discovery,
            )
        };

        let temp = tempfile::Builder::new()
            .prefix("1510-reconnect-watch-leak-")
            .tempdir()
            .unwrap();
        let repo = temp.path().join("repo");
        let wt = repo.join(".worktrees/feat-reconnect");
        init_repo_with_worktree(&repo, &wt, "feat/reconnect");
        let norm_wt = normalize_checkout_path(&wt);
        let wt_str = wt.to_string_lossy().into_owned();

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core_old = store.read_with(&cx, |s, _| s.test_core.clone());
        let core_replacement_1 = new_replacement_core(&temp.path().join("daemon-repl-1"));
        let core_replacement_2 = new_replacement_core(&temp.path().join("daemon-repl-2"));
        let core_replacement_3 = new_replacement_core(&temp.path().join("daemon-repl-3"));
        for core in [
            &core_old,
            &core_replacement_1,
            &core_replacement_2,
            &core_replacement_3,
        ] {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('s-reconn', 'stopped', 'codex', 'codex', ?1)",
                [wt_str.as_str()],
            )
            .unwrap();
        }

        let conn_old = PhysicalConnectionTransport::new(core_old.clone());
        let conn_repl_1 = PhysicalConnectionTransport::new(core_replacement_1.clone());
        let conn_repl_2 = PhysicalConnectionTransport::new(core_replacement_2.clone());
        let conn_repl_3 = PhysicalConnectionTransport::new(core_replacement_3.clone());
        let transport = SwappableDaemonTransport::new(Arc::clone(&conn_old));

        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(Arc::clone(&transport) as Arc<dyn Transport>);
            store.watch_connection_pin =
                Some(Arc::clone(&transport) as Arc<dyn runner_app::bootstrap::ConnectionPin>);
        });
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        wait_store_until(&mut cx, &store, "initial checkout cached", |s| {
            s.worktree_checkout_for(&wt_str, None).is_some()
        });

        // Case A: Worker pinned `conn_old` (gen 0) and stalled BEFORE the generation check
        // (`is_existing_dir` phase) when reconnect swaps to `conn_repl_1` (gen 1). Must skip
        // the stale `files_watch`, register once on `conn_repl_1`, and leave zero watches on
        // `core_replacement_1` after releasing the last sidebar consumer.
        let (pre_entered_tx, pre_entered_rx) = std::sync::mpsc::channel();
        let (pre_release_tx, pre_release_rx) = std::sync::mpsc::channel();
        let pre_watch_gate = store.read_with(&cx, |s, _| {
            Arc::clone(&s.worktree_scheduler.watches.pre_watch_gate)
        });
        *pre_watch_gate.lock().unwrap() = Some((pre_entered_tx, pre_release_rx));

        store.update(&mut cx, |store, cx| {
            store.add_worktree_watch_consumer(cx);
        });
        wait_gate(&mut cx, &pre_entered_rx, "Case A pre-watch gate");

        transport.swap_to(Arc::clone(&conn_repl_1));
        store.update(&mut cx, |store, cx| {
            store.rewatch_worktrees_after_reconnect(cx);
        });
        let _ = pre_release_tx.send(());

        wait_store_until(
            &mut cx,
            &store,
            "replacement daemon 1 holds active watch after pre-RPC reconnect",
            |s| {
                core_replacement_1.files.watched_roots().contains(&norm_wt)
                    && s.worktree_scheduler
                        .watches
                        .watched_roots
                        .get(&LogicalRootKey::local_normalized(&norm_wt))
                        .is_some_and(|w| w.conn_gen == 1)
                    && s.worktree_scheduler.watches.in_flight.is_empty()
            },
        );
        assert!(
            core_old.files.watched_roots().is_empty(),
            "stale pre-RPC worker must not subscribe on the old connection"
        );
        assert_eq!(conn_repl_1.watch_calls.load(Ordering::Acquire), 1);
        store.update(&mut cx, |store, cx| {
            store.remove_worktree_watch_consumer(cx);
        });
        wait_store_until(
            &mut cx,
            &store,
            "replacement daemon 1 has ZERO subscriptions after releasing last consumer (Case A)",
            |s| {
                core_replacement_1.files.watched_roots().is_empty()
                    && s.worktree_scheduler.watches.in_flight.is_empty()
            },
        );

        // Case B: Transport already swapped to `conn_repl_2` (gen 2) BEFORE `daemon/reconnected`
        // reaches GPUI. The sidebar watch pins `(gen 2, conn_repl_2)` and is in flight when
        // `rewatch_worktrees_after_reconnect` arrives; reconnect must recognize it already targets
        // gen 2 (no duplicate `files_watch`, no compensating `files_unwatch`), and releasing the
        // last consumer must leave ZERO subscriptions on `core_replacement_2`.
        let (b_entered_tx, b_entered_rx) = std::sync::mpsc::channel();
        let (b_release_tx, b_release_rx) = std::sync::mpsc::channel();
        *conn_repl_2.before_watch_gate.lock().unwrap() = Some(WatchGate {
            entered: b_entered_tx,
            release: b_release_rx,
        });
        transport.swap_to(Arc::clone(&conn_repl_2));

        store.update(&mut cx, |store, cx| {
            store.add_worktree_watch_consumer(cx);
        });
        wait_gate(&mut cx, &b_entered_rx, "Case B before-watch gate");

        store.update(&mut cx, |store, cx| {
            store.rewatch_worktrees_after_reconnect(cx);
        });
        let _ = b_release_tx.send(());

        wait_store_until(
            &mut cx,
            &store,
            "replacement daemon 2 settled with single watch after delayed reconnect notice",
            |s| {
                core_replacement_2.files.watched_roots().contains(&norm_wt)
                    && s.worktree_scheduler
                        .watches
                        .watched_roots
                        .get(&LogicalRootKey::local_normalized(&norm_wt))
                        .is_some_and(|w| w.conn_gen == 2)
                    && s.worktree_scheduler.watches.in_flight.is_empty()
            },
        );
        assert_eq!(
            conn_repl_2.watch_calls.load(Ordering::Acquire),
            1,
            "reconnect must not double-subscribe an in-flight watch already pinned to gen 2"
        );
        assert_eq!(
            conn_repl_2.unwatch_calls.load(Ordering::Acquire),
            0,
            "pinned connection must not emit compensating unwatch"
        );
        store.update(&mut cx, |store, cx| {
            store.remove_worktree_watch_consumer(cx);
        });
        wait_store_until(
            &mut cx,
            &store,
            "replacement daemon 2 has ZERO subscriptions after releasing last consumer (Case B)",
            |s| {
                core_replacement_2.files.watched_roots().is_empty()
                    && s.worktree_scheduler.watches.in_flight.is_empty()
            },
        );

        // Case C: Old daemon (`conn_repl_2`, gen 2) accepts `files_watch` and holds its `Ok`
        // response while reconnect swaps to `conn_repl_3` (gen 3) AND an independent `Files`
        // surface registers a watch on `core_replacement_3` over the shared client. Delivering
        // the stale `Ok` from gen 2 must NOT unwatch on `conn_repl_3`; after the sidebar
        // rewatches and releases its last consumer, `core_replacement_3` must KEEP the
        // independent `Files` subscription until `Files` explicitly unwatches.
        let (c_entered_tx, c_entered_rx) = std::sync::mpsc::channel();
        let (c_release_tx, c_release_rx) = std::sync::mpsc::channel();
        *conn_repl_2.after_watch_gate.lock().unwrap() = Some(WatchGate {
            entered: c_entered_tx,
            release: c_release_rx,
        });

        store.update(&mut cx, |store, cx| {
            store.add_worktree_watch_consumer(cx);
        });
        wait_gate(&mut cx, &c_entered_rx, "Case C after-watch gate");
        assert!(
            core_replacement_2.files.watched_roots().contains(&norm_wt),
            "old daemon must have accepted the watch before holding its response"
        );

        // Swap to replacement daemon 3 and subscribe an independent `Files` surface on it.
        transport.swap_to(Arc::clone(&conn_repl_3));
        let shared_client = store.read_with(&cx, |s, _| s.client.clone());
        shared_client.files_watch(&norm_wt).unwrap();
        assert!(core_replacement_3.files.watched_roots().contains(&norm_wt));

        store.update(&mut cx, |store, cx| {
            store.rewatch_worktrees_after_reconnect(cx);
        });
        let _ = c_release_tx.send(());

        wait_store_until(
            &mut cx,
            &store,
            "sidebar watch settled on replacement daemon 3 after stale gen-2 Ok delivered",
            |s| {
                core_replacement_3.files.watched_roots().contains(&norm_wt)
                    && s.worktree_scheduler
                        .watches
                        .watched_roots
                        .get(&LogicalRootKey::local_normalized(&norm_wt))
                        .is_some_and(|w| w.conn_gen == 3)
                    && s.worktree_scheduler.watches.in_flight.is_empty()
            },
        );
        assert_eq!(
            conn_repl_3.unwatch_calls.load(Ordering::Acquire),
            0,
            "stale gen-2 Ok must never emit a compensating files_unwatch on replacement daemon 3"
        );

        // Releasing the sidebar consumer must decrement only the sidebar's own watch, leaving
        // the independent `Files` consumer's subscription intact on `core_replacement_3`.
        store.update(&mut cx, |store, cx| {
            store.remove_worktree_watch_consumer(cx);
        });
        wait_store_until(
            &mut cx,
            &store,
            "sidebar unwatch finished on replacement daemon 3",
            |s| {
                s.worktree_scheduler.watches.watched_roots.is_empty()
                    && s.worktree_scheduler.watches.in_flight.is_empty()
            },
        );
        assert_eq!(conn_repl_3.unwatch_calls.load(Ordering::Acquire), 1);
        assert!(
            core_replacement_3.files.watched_roots().contains(&norm_wt),
            "independent Files watch on replacement daemon 3 must survive sidebar release (Case C)"
        );

        // Explicitly releasing the independent `Files` consumer drops the final refcount to 0.
        shared_client.files_unwatch(&norm_wt).unwrap();
        assert!(
            core_replacement_3.files.watched_roots().is_empty(),
            "replacement daemon 3 must drop root watch once independent Files consumer unwatches"
        );
    }

    #[test]
    fn phase5_non_local_target_key_and_dropped_store_in_flight_watch_isolation() {
        use crate::surfaces::files::{FilesTarget, LogicalRootKey};
        use runner_core::app_paths::normalize_checkout_path;
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        struct GatedTransport {
            core: runner_daemon::AppCore,
            checkout_calls: AtomicUsize,
            unwatch_calls: AtomicUsize,
            after_watch_gate:
                Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
        }

        impl Transport for GatedTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                match &request {
                    Request::worktree_checkout { .. } => {
                        self.checkout_calls.fetch_add(1, Ordering::AcqRel);
                        runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request)
                    }
                    Request::files_watch { .. } => {
                        let res = runner_daemon::daemon::InProcessTransport(self.core.clone())
                            .call(request);
                        if matches!(res, Ok(Response::files_watch(Ok(()))))
                            && let Some((entered, release)) =
                                self.after_watch_gate.lock().unwrap().take()
                        {
                            let _ = entered.send(());
                            let _ = release.recv();
                        }
                        res
                    }
                    Request::files_unwatch { .. } => {
                        self.unwatch_calls.fetch_add(1, Ordering::AcqRel);
                        runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request)
                    }
                    _ => runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request),
                }
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                runner_daemon::daemon::InProcessTransport(self.core.clone()).subscribe()
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(&repo)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        git(&["init", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |s, _| s.test_core.clone());
        let wt = core
            .files
            .worktree_create(&repo, "feat/phase5-wt", None)
            .unwrap();
        let norm_wt = normalize_checkout_path(&wt.path);
        let wt_str = norm_wt.to_string_lossy().into_owned();
        let transport = Arc::new(GatedTransport {
            core: core.clone(),
            checkout_calls: AtomicUsize::new(0),
            unwatch_calls: AtomicUsize::new(0),
            after_watch_gate: Mutex::new(None),
        });
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('s-1', 'stopped', 'codex', 'codex', ?1)",
                [wt_str.as_str()],
            )
            .unwrap();
        }
        store.update(&mut cx, |store, cx| {
            store.set_watch_connection_for_test(
                DaemonClient::new(Arc::clone(&transport) as Arc<dyn Transport>),
                None,
            );
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        wait_store_until(&mut cx, &store, "initial checkout resolved", |s| {
            s.worktree_checkout_for(&wt_str, None).is_some()
        });

        // 1. Non-local key with the IDENTICAL path string must not refresh local worktrees.
        let calls_before = transport.checkout_calls.load(Ordering::Acquire);
        let remote_key = LogicalRootKey::opaque(FilesTarget::remote("peer-b"), wt_str.clone());
        store.update(&mut cx, |store, cx| {
            store.refresh_worktrees_for_target_root(&remote_key, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            transport.checkout_calls.load(Ordering::Acquire),
            calls_before,
            "non-local target root key must never refresh local worktrees"
        );

        // Local key DOES trigger a local worktree refresh.
        let local_key = LogicalRootKey::local_normalized(&norm_wt);
        store.update(&mut cx, |store, cx| {
            store.refresh_worktrees_for_target_root(&local_key, cx);
        });
        wait_store_until(&mut cx, &store, "local key refreshed worktrees", |_| {
            transport.checkout_calls.load(Ordering::Acquire) > calls_before
        });

        // 2. Dropping AppStore while WorktreeJob::Watch is held after daemon subscribe must
        //    release the confirmed watch cleanly on the still-current connection.
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *transport.after_watch_gate.lock().unwrap() = Some((entered_tx, release_rx));
        store.update(&mut cx, |store, cx| {
            store.add_worktree_watch_consumer(cx);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if entered_rx.try_recv().is_ok() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for after_watch_gate"
            );
            std::thread::yield_now();
        }
        assert!(core.files.watched_roots().contains(&norm_wt));

        cx.update(|cx| {
            let _ = cx.remove_global::<crate::app_store::GlobalAppStore>();
        });
        drop(store);
        cx.update(|_| {});
        let _ = release_tx.send(());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if core.files.watched_roots().is_empty()
                && transport.unwatch_calls.load(Ordering::Acquire) == 1
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "dropped AppStore must release in-flight confirmed worktree watch"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn worktree_scheduler_enforces_four_total_and_one_per_domain_limits_1954() {
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        // 1. Direct scheduler cap and round-robin invariant: 4 total, 1 per domain.
        let mut scheduler = WorktreeScheduler::default();
        let domains: Vec<WorktreeRpcDomain> = (0..6)
            .map(|i| WorktreeRpcDomain::Project(format!("proj-{i}")))
            .collect();
        let make_job = |name: &str| WorktreeJob::Checkout {
            key: WorktreeQueryKey {
                cwd: format!("/tmp/{name}"),
                project_id: None,
            },
        };
        scheduler.enqueue(domains[0].clone(), make_job("d0-a"));
        scheduler.enqueue(domains[0].clone(), make_job("d0-b"));
        for (i, domain) in domains.iter().enumerate().skip(1) {
            scheduler.enqueue(domain.clone(), make_job(&format!("d{i}")));
        }

        let mut popped_initial = Vec::new();
        while let Some((domain, job)) = scheduler.pop_next() {
            scheduler.start_domain(&domain);
            let WorktreeJob::Checkout { key } = job else {
                panic!("expected checkout job");
            };
            popped_initial.push((domain, key.cwd));
        }
        assert_eq!(popped_initial.len(), MAX_WORKTREE_IN_FLIGHT);
        assert_eq!(scheduler.total_in_flight, MAX_WORKTREE_IN_FLIGHT);
        assert_eq!(
            popped_initial
                .iter()
                .map(|(domain, _)| domain.clone())
                .collect::<BTreeSet<_>>()
                .len(),
            MAX_WORKTREE_IN_FLIGHT,
            "initial four slots must go to four distinct domains"
        );
        assert!(
            scheduler.pop_next().is_none(),
            "global cap of 4 must block remaining domains while 4 jobs are in flight"
        );

        // Free d1 -> d0 is still busy with d0-a, so d4 must run instead of d0-b.
        scheduler.finish_domain(&domains[1]);
        let (next_domain, next_job) = scheduler.pop_next().expect("d4 should pop");
        assert_eq!(next_domain, domains[4]);
        assert!(matches!(next_job, WorktreeJob::Checkout { key } if key.cwd == "/tmp/d4"));
        scheduler.start_domain(&next_domain);
        assert!(scheduler.pop_next().is_none());

        // Free d2 -> d5 runs.
        scheduler.finish_domain(&domains[2]);
        let (next_domain, next_job) = scheduler.pop_next().expect("d5 should pop");
        assert_eq!(next_domain, domains[5]);
        assert!(matches!(next_job, WorktreeJob::Checkout { key } if key.cwd == "/tmp/d5"));
        scheduler.start_domain(&next_domain);

        // Free d3 -> total_in_flight drops to 3 (< 4), yet d0-b must still wait on d0's 1-per-domain cap.
        scheduler.finish_domain(&domains[3]);
        assert_eq!(scheduler.total_in_flight, 3);
        assert!(
            scheduler.pop_next().is_none(),
            "per-domain cap of 1 must hold even with global capacity available"
        );

        // Free d0 -> d0-b finally runs.
        scheduler.finish_domain(&domains[0]);
        let (next_domain, next_job) = scheduler.pop_next().expect("d0-b should pop");
        assert_eq!(next_domain, domains[0]);
        assert!(matches!(next_job, WorktreeJob::Checkout { key } if key.cwd == "/tmp/d0-b"));
        scheduler.start_domain(&next_domain);

        for domain in [&domains[0], &domains[4], &domains[5]] {
            scheduler.finish_domain(domain);
        }
        assert!(scheduler.is_idle());

        // 2. End-to-end through AppStore with 5 distinct projects (2 checkouts in proj-0, 1 each in proj-1..4).
        struct PerCwdGateTransport {
            inner: runner_daemon::daemon::InProcessTransport,
            p0_marker: String,
            entered_tx: std::sync::mpsc::Sender<String>,
            releases: Mutex<HashMap<String, std::sync::mpsc::Receiver<()>>>,
            active_total: AtomicUsize,
            peak_total: AtomicUsize,
            active_p0: AtomicUsize,
            peak_p0: AtomicUsize,
        }

        impl Transport for PerCwdGateTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                if let Request::worktree_checkout { cwd, .. } = &request {
                    let cwd_str = cwd.to_string_lossy().into_owned();
                    let is_p0 = cwd_str.contains(&self.p0_marker);
                    let total = self.active_total.fetch_add(1, Ordering::AcqRel) + 1;
                    self.peak_total.fetch_max(total, Ordering::AcqRel);
                    if is_p0 {
                        let p0 = self.active_p0.fetch_add(1, Ordering::AcqRel) + 1;
                        self.peak_p0.fetch_max(p0, Ordering::AcqRel);
                    }
                    let rx = self.releases.lock().unwrap().remove(&cwd_str);
                    if let Some(rx) = rx {
                        let _ = self.entered_tx.send(cwd_str);
                        let _ = rx.recv();
                    }
                    let res = self.inner.call(request);
                    if is_p0 {
                        self.active_p0.fetch_sub(1, Ordering::AcqRel);
                    }
                    self.active_total.fetch_sub(1, Ordering::AcqRel);
                    return res;
                }
                self.inner.call(request)
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                self.inner.subscribe()
            }
        }

        let temp = tempfile::Builder::new()
            .prefix("1954-caps-")
            .tempdir()
            .unwrap();
        let mut proj_repos = Vec::new();
        let mut worktree_entries = Vec::new();
        for i in 0..5usize {
            let repo = temp.path().join(format!("cap-proj-{i}"));
            let wt_a = repo.join(format!(".worktrees/wt-{i}-a"));
            init_repo_with_worktree(&repo, &wt_a, &format!("feat/cap-{i}-a"));
            proj_repos.push(repo.clone());
            worktree_entries.push((i, wt_a));
            if i == 0 {
                let wt_b = repo.join(".worktrees/wt-0-b");
                run_git(
                    &repo,
                    &[
                        "worktree",
                        "add",
                        "-q",
                        "-b",
                        "feat/cap-0-b",
                        wt_b.to_str().unwrap(),
                    ],
                );
                worktree_entries.push((0, wt_b));
            }
        }

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let mut release_txs = HashMap::new();
        let mut release_rxs = HashMap::new();
        for (_, wt) in &worktree_entries {
            let key = wt.to_string_lossy().into_owned();
            let (tx, rx) = std::sync::mpsc::channel();
            release_txs.insert(key.clone(), tx);
            release_rxs.insert(key, rx);
        }

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |s, _| s.test_core.clone());
        let transport = Arc::new(PerCwdGateTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            p0_marker: "cap-proj-0".into(),
            entered_tx,
            releases: Mutex::new(release_rxs),
            active_total: AtomicUsize::new(0),
            peak_total: AtomicUsize::new(0),
            active_p0: AtomicUsize::new(0),
            peak_p0: AtomicUsize::new(0),
        });
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(Arc::clone(&transport) as Arc<dyn Transport>);
        });

        let project_ids = {
            let conn = core.db.get().unwrap();
            let ids: Vec<String> = proj_repos
                .iter()
                .enumerate()
                .map(|(i, repo)| {
                    runner_daemon::repo::project::create(
                        &conn,
                        &format!("Cap Proj {i}"),
                        Some(&repo.to_string_lossy()),
                    )
                    .unwrap()
                    .id
                })
                .collect();
            for (idx, (proj_idx, wt)) in worktree_entries.iter().enumerate() {
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                     VALUES (?1, 'stopped', 'codex', 'codex', ?2, ?3)",
                    [
                        format!("s-cap-{idx}"),
                        ids[*proj_idx].clone(),
                        wt.to_string_lossy().into_owned(),
                    ],
                )
                .unwrap();
            }
            ids
        };

        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });

        let mut entered = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            cx.run_until_parked();
            while let Ok(cwd) = entered_rx.try_recv() {
                entered.push(cwd);
            }
            let queued: usize = store.read_with(&cx, |s, _| {
                s.worktree_scheduler
                    .queues
                    .values()
                    .map(VecDeque::len)
                    .sum()
            });
            if entered.len() == MAX_WORKTREE_IN_FLIGHT && queued == 2 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for 4 active and 2 queued jobs (entered={}, queued={queued})",
                entered.len()
            );
            std::thread::yield_now();
        }
        assert_eq!(
            transport.peak_total.load(Ordering::Acquire),
            MAX_WORKTREE_IN_FLIGHT
        );
        assert!(transport.peak_p0.load(Ordering::Acquire) <= MAX_WORKTREE_IN_FLIGHT_PER_DOMAIN);
        store.read_with(&cx, |s, _| {
            assert_eq!(s.worktree_scheduler.total_in_flight, MAX_WORKTREE_IN_FLIGHT);
            assert!(s
                .worktree_scheduler
                .domain_in_flight
                .values()
                .all(|&count| count <= MAX_WORKTREE_IN_FLIGHT_PER_DOMAIN));
        });

        // Release one non-p0 job so a 5th job enters; peak_p0 must remain <= 1.
        let first_non_p0 = entered
            .iter()
            .position(|cwd| !cwd.contains("cap-proj-0"))
            .expect("at least three non-p0 jobs must be active");
        let released_1 = entered.remove(first_non_p0);
        let _ = release_txs.remove(&released_1).unwrap().send(());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            cx.run_until_parked();
            while let Ok(cwd) = entered_rx.try_recv() {
                entered.push(cwd);
            }
            let queued: usize = store.read_with(&cx, |s, _| {
                s.worktree_scheduler
                    .queues
                    .values()
                    .map(VecDeque::len)
                    .sum()
            });
            if entered.len() == MAX_WORKTREE_IN_FLIGHT && queued == 1 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for 5th job to enter"
            );
            std::thread::yield_now();
        }
        assert_eq!(
            transport.peak_p0.load(Ordering::Acquire),
            MAX_WORKTREE_IN_FLIGHT_PER_DOMAIN,
            "second proj-0 checkout must not enter while first proj-0 checkout is active"
        );

        // Release a second non-p0 job while proj-0's first checkout stays held:
        // global slots drop to 3 (< 4), yet proj-0's second checkout must remain queued!
        let second_non_p0 = entered
            .iter()
            .position(|cwd| !cwd.contains("cap-proj-0"))
            .expect("non-p0 job active");
        let released_2 = entered.remove(second_non_p0);
        let _ = release_txs.remove(&released_2).unwrap().send(());
        wait_store_until(
            &mut cx,
            &store,
            "second non-p0 completes while proj-0 second checkout stays queued at 3/4 slots",
            |s| {
                s.worktree_checkout_for(&released_2, None).is_some()
                    && s.worktree_scheduler.total_in_flight == 3
                    && s.worktree_scheduler
                        .queues
                        .values()
                        .map(VecDeque::len)
                        .sum::<usize>()
                        == 1
            },
        );
        assert_eq!(
            transport.peak_p0.load(Ordering::Acquire),
            MAX_WORKTREE_IN_FLIGHT_PER_DOMAIN
        );

        // Release proj-0's active checkout so its second checkout enters immediately.
        let p0_active_pos = entered
            .iter()
            .position(|cwd| cwd.contains("cap-proj-0"))
            .expect("proj-0 job active");
        let released_p0 = entered.remove(p0_active_pos);
        let _ = release_txs.remove(&released_p0).unwrap().send(());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            cx.run_until_parked();
            while let Ok(cwd) = entered_rx.try_recv() {
                entered.push(cwd);
            }
            if entered.iter().any(|cwd| cwd.contains("cap-proj-0")) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for second proj-0 job to enter"
            );
            std::thread::yield_now();
        }

        // Release all remaining jobs and confirm every checkout settles within the caps.
        for (_, tx) in release_txs {
            let _ = tx.send(());
        }
        wait_store_until(&mut cx, &store, "all 6 checkouts resolve and settle", |s| {
            s.refresh_idle()
                && worktree_entries.iter().all(|(proj_idx, wt)| {
                    s.worktree_checkout_for(&wt.to_string_lossy(), Some(&project_ids[*proj_idx]))
                        .is_some()
                })
        });
        assert_eq!(
            transport.peak_total.load(Ordering::Acquire),
            MAX_WORKTREE_IN_FLIGHT
        );
        assert_eq!(
            transport.peak_p0.load(Ordering::Acquire),
            MAX_WORKTREE_IN_FLIGHT_PER_DOMAIN
        );
    }

    #[test]
    fn watch_unwatch_generation_checks_are_distinct_from_checkout_and_autobase_1954() {
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        struct StepGate {
            entered: std::sync::mpsc::Sender<()>,
            release: std::sync::mpsc::Receiver<()>,
        }

        struct ConnTransport {
            core: runner_daemon::AppCore,
            watch_calls: AtomicUsize,
            unwatch_calls: AtomicUsize,
            unwatch_finished: AtomicUsize,
            before_unwatch_gate: Mutex<Option<StepGate>>,
            after_checkout_gates: Mutex<HashMap<String, VecDeque<StepGate>>>,
            after_autobase_gates: Mutex<VecDeque<StepGate>>,
        }

        impl ConnTransport {
            fn new(core: runner_daemon::AppCore) -> Arc<Self> {
                Arc::new(Self {
                    core,
                    watch_calls: AtomicUsize::new(0),
                    unwatch_calls: AtomicUsize::new(0),
                    unwatch_finished: AtomicUsize::new(0),
                    before_unwatch_gate: Mutex::new(None),
                    after_checkout_gates: Mutex::new(HashMap::new()),
                    after_autobase_gates: Mutex::new(VecDeque::new()),
                })
            }

            fn push_checkout_gate(
                &self,
                cwd: &str,
            ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
                let (entered_tx, entered_rx) = std::sync::mpsc::channel();
                let (release_tx, release_rx) = std::sync::mpsc::channel();
                self.after_checkout_gates
                    .lock()
                    .unwrap()
                    .entry(cwd.to_owned())
                    .or_default()
                    .push_back(StepGate {
                        entered: entered_tx,
                        release: release_rx,
                    });
                (entered_rx, release_tx)
            }
        }

        impl Transport for ConnTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                let checkout_cwd = match &request {
                    Request::worktree_checkout { cwd, .. } => {
                        Some(cwd.to_string_lossy().into_owned())
                    }
                    _ => None,
                };
                let is_autobase = matches!(request, Request::changes_commits { .. });
                let is_unwatch = matches!(request, Request::files_unwatch { .. });
                if matches!(request, Request::files_watch { .. }) {
                    self.watch_calls.fetch_add(1, Ordering::AcqRel);
                } else if is_unwatch {
                    self.unwatch_calls.fetch_add(1, Ordering::AcqRel);
                    if let Some(gate) = self.before_unwatch_gate.lock().unwrap().take() {
                        let _ = gate.entered.send(());
                        let _ = gate.release.recv();
                    }
                }
                let res =
                    runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request);
                if is_unwatch {
                    self.unwatch_finished.fetch_add(1, Ordering::AcqRel);
                } else if let Some(cwd) = checkout_cwd
                    && let Some(gate) = self
                        .after_checkout_gates
                        .lock()
                        .unwrap()
                        .get_mut(&cwd)
                        .and_then(VecDeque::pop_front)
                {
                    let _ = gate.entered.send(());
                    let _ = gate.release.recv();
                } else if is_autobase
                    && let Some(gate) = self.after_autobase_gates.lock().unwrap().pop_front()
                {
                    let _ = gate.entered.send(());
                    let _ = gate.release.recv();
                }
                res
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                runner_daemon::daemon::InProcessTransport(self.core.clone()).subscribe()
            }
        }

        struct SwappablePinTransport {
            active: Mutex<(u64, Arc<ConnTransport>)>,
        }

        impl SwappablePinTransport {
            fn new(initial: Arc<ConnTransport>) -> Arc<Self> {
                Arc::new(Self {
                    active: Mutex::new((0, initial)),
                })
            }

            fn swap_to(&self, next: Arc<ConnTransport>) -> u64 {
                let mut slot = self.active.lock().unwrap();
                slot.0 = slot.0.wrapping_add(1);
                slot.1 = next;
                slot.0
            }
        }

        impl Transport for SwappablePinTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                let active = Arc::clone(&self.active.lock().unwrap().1);
                active.call(request)
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                let active = Arc::clone(&self.active.lock().unwrap().1);
                active.subscribe()
            }
        }

        impl runner_app::bootstrap::ConnectionPin for SwappablePinTransport {
            fn generation(&self) -> u64 {
                self.active.lock().unwrap().0
            }

            fn pinned_connection(&self) -> (u64, DaemonClient) {
                let slot = self.active.lock().unwrap();
                (
                    slot.0,
                    DaemonClient::new(Arc::clone(&slot.1) as Arc<dyn Transport>),
                )
            }
        }

        let wait_gate =
            |cx: &mut gpui::TestAppContext, rx: &std::sync::mpsc::Receiver<()>, label: &str| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                loop {
                    cx.run_until_parked();
                    if rx.try_recv().is_ok() {
                        break;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed out waiting for {label}"
                    );
                    std::thread::yield_now();
                }
            };

        let new_core = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            let env = Arc::new(std::sync::RwLock::new(
                runner_daemon::shell_path::LoginShellEnv::default(),
            ));
            let discovery = Arc::new(std::sync::RwLock::new(
                runner_daemon::shell_path::DiscoveryState::startup(None, None),
            ));
            crate::test_support::core(
                Arc::new(runner_daemon::db::open_fixture_pool(&dir.join("runner.db")).unwrap()),
                dir.to_path_buf(),
                runner_daemon::session::SessionManager::new(
                    env.clone(),
                    discovery.clone(),
                    Arc::new(runner_daemon::session::pty_runtime::PtyRuntime::new()),
                ),
                env,
                discovery,
            )
        };

        let temp = tempfile::Builder::new()
            .prefix("1954-watch-gen-")
            .tempdir()
            .unwrap();
        let repo_w = temp.path().join("repo-watch");
        let wt_w = repo_w.join(".worktrees/wt-watch");
        init_repo_with_worktree(&repo_w, &wt_w, "feat/watch");
        let norm_wt_w = normalize_checkout_path(&wt_w);
        let wt_w_str = wt_w.to_string_lossy().into_owned();
        let wt_w_key = LogicalRootKey::local_normalized(&norm_wt_w);

        let repo_c = temp.path().join("repo-checkout");
        let wt_c = repo_c.join(".worktrees/wt-chk");
        init_repo_with_worktree(&repo_c, &wt_c, "feat/chk");
        let wt_c_str = wt_c.to_string_lossy().into_owned();

        let repo_b = temp.path().join("repo-autobase");
        let wt_b = repo_b.join(".worktrees/wt-base");
        init_repo_with_worktree(&repo_b, &wt_b, "feat/base");
        let norm_wt_b = normalize_checkout_path(&wt_b);

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core_0 = store.read_with(&cx, |s, _| s.test_core.clone());
        let core_1 = new_core(&temp.path().join("daemon-1"));
        let core_2 = new_core(&temp.path().join("daemon-2"));
        for core in [&core_0, &core_1, &core_2] {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('s-watch', 'stopped', 'codex', 'codex', ?1)",
                [wt_w_str.as_str()],
            )
            .unwrap();
        }

        let conn_0 = ConnTransport::new(core_0.clone());
        let conn_1 = ConnTransport::new(core_1.clone());
        let conn_2 = ConnTransport::new(core_2.clone());
        let pin_transport = SwappablePinTransport::new(Arc::clone(&conn_0));
        store.update(&mut cx, |store, cx| {
            store.set_watch_connection_for_test(
                DaemonClient::new(Arc::clone(&pin_transport) as Arc<dyn Transport>),
                Some(Arc::clone(&pin_transport) as Arc<dyn runner_app::bootstrap::ConnectionPin>),
            );
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            store.add_worktree_watch_consumer(cx);
        });
        wait_store_until(&mut cx, &store, "initial watch registered on gen 0", |s| {
            core_0.files.watched_roots().contains(&norm_wt_w)
                && s.worktree_scheduler
                    .watches
                    .watched_roots
                    .get(&wt_w_key)
                    .is_some_and(|w| w.conn_gen == 0)
                && s.worktree_scheduler.watches.in_flight.is_empty()
        });

        // 1. In-flight Unwatch pinned to gen 0 finishes after reconnect to gen 1:
        //    reconnect replaces `watch_in_flight` with gen 1 and queues Watch(gen 1) on the
        //    domain; releasing stale Unwatch(gen 0) must not clear gen 1's flight, duplicate
        //    Watch(gen 1), or issue an unwatch on conn_1.
        let (u_enter_tx, u_enter_rx) = std::sync::mpsc::channel();
        let (u_rel_tx, u_rel_rx) = std::sync::mpsc::channel();
        *conn_0.before_unwatch_gate.lock().unwrap() = Some(StepGate {
            entered: u_enter_tx,
            release: u_rel_rx,
        });
        store.update(&mut cx, |store, cx| {
            store.remove_worktree_watch_consumer(cx);
        });
        wait_gate(&mut cx, &u_enter_rx, "gen-0 in-flight unwatch gate");

        pin_transport.swap_to(Arc::clone(&conn_1));
        store.update(&mut cx, |store, cx| {
            store.add_worktree_watch_consumer(cx);
            store.rewatch_worktrees_after_reconnect(cx);
        });
        store.read_with(&cx, |s, _| {
            assert_eq!(
                s.worktree_scheduler
                    .watches
                    .in_flight
                    .get(&wt_w_key)
                    .map(|f| f.conn_gen),
                Some(1),
                "reconnect must track gen-1 Watch in flight while stale gen-0 Unwatch holds domain"
            );
        });

        let _ = u_rel_tx.send(());
        wait_store_until(
            &mut cx,
            &store,
            "stale gen-0 unwatch finishes and gen-1 watch registers cleanly",
            |s| {
                conn_0.unwatch_finished.load(Ordering::Acquire) == 1
                    && core_1.files.watched_roots().contains(&norm_wt_w)
                    && s.worktree_scheduler
                        .watches
                        .watched_roots
                        .get(&wt_w_key)
                        .is_some_and(|w| w.conn_gen == 1)
                    && s.worktree_scheduler.watches.in_flight.is_empty()
                    && s.refresh_idle()
            },
        );
        store.read_with(&cx, |s, _| {
            assert_eq!(
                s.worktree_scheduler
                    .watches
                    .watched_roots
                    .get(&wt_w_key)
                    .map(|w| w.conn_gen),
                Some(1),
                "stale gen-0 unwatch must not evict gen-1 watched root"
            );
        });
        assert!(core_1.files.watched_roots().contains(&norm_wt_w));
        assert_eq!(conn_1.watch_calls.load(Ordering::Acquire), 1);
        assert_eq!(conn_1.unwatch_calls.load(Ordering::Acquire), 0);

        // 2. Queued stale Unwatch pinned to gen 1 is skipped before RPC after reconnect to gen 2.
        let (hold_enter_rx, hold_rel_tx) = conn_1.push_checkout_gate(&wt_w_str);
        store.update(&mut cx, |store, cx| {
            store.refresh_worktrees_for_target_root(&wt_w_key, cx);
        });
        wait_gate(&mut cx, &hold_enter_rx, "domain hold for queued unwatch");
        // Removing consumer queues Unwatch(gen 1) behind the active Checkout on the same domain.
        store.update(&mut cx, |store, cx| {
            store.remove_worktree_watch_consumer(cx);
        });
        // Reconnect swaps to gen 2 before queued Unwatch(gen 1) pops.
        pin_transport.swap_to(Arc::clone(&conn_2));
        store.update(&mut cx, |store, cx| {
            store.rewatch_worktrees_after_reconnect(cx);
        });
        let _ = hold_rel_tx.send(());
        wait_store_until(
            &mut cx,
            &store,
            "queued stale gen-1 unwatch skipped cleanly",
            |s| {
                s.refresh_idle()
                    && s.worktree_scheduler.watches.watched_roots.is_empty()
                    && s.worktree_scheduler.watches.in_flight.is_empty()
            },
        );
        assert_eq!(
            conn_1.unwatch_calls.load(Ordering::Acquire),
            0,
            "queued stale Unwatch must be skipped before issuing files_unwatch"
        );

        // 3. Unpinned fallback watch generation (`watch_connection_pin == None`) bumps on reconnect.
        let conn_fallback = ConnTransport::new(core_2.clone());
        let (pre_enter_tx, pre_enter_rx) = std::sync::mpsc::channel();
        let (pre_rel_tx, pre_rel_rx) = std::sync::mpsc::channel();
        store.update(&mut cx, |store, cx| {
            store.set_watch_connection_for_test(
                DaemonClient::new(Arc::clone(&conn_fallback) as Arc<dyn Transport>),
                None,
            );
            *store
                .worktree_scheduler
                .watches
                .pre_watch_gate
                .lock()
                .unwrap() = Some((pre_enter_tx, pre_rel_rx));
            store.add_worktree_watch_consumer(cx);
        });
        wait_gate(&mut cx, &pre_enter_rx, "fallback-gen pre-watch gate");
        store.update(&mut cx, |store, cx| {
            store.rewatch_worktrees_after_reconnect(cx);
        });
        let _ = pre_rel_tx.send(());
        wait_store_until(
            &mut cx,
            &store,
            "fallback generation advances to 1 and skips stale gen-0 watch",
            |s| {
                core_2.files.watched_roots().contains(&norm_wt_w)
                    && s.worktree_scheduler
                        .watches
                        .watched_roots
                        .get(&wt_w_key)
                        .is_some_and(|w| w.conn_gen == 1)
                    && s.worktree_scheduler.watches.in_flight.is_empty()
                    && s.refresh_idle()
            },
        );
        assert_eq!(
            conn_fallback.watch_calls.load(Ordering::Acquire),
            1,
            "stale fallback gen-0 worker must skip files_watch before calling transport"
        );
        store.update(&mut cx, |store, cx| {
            store.remove_worktree_watch_consumer(cx);
        });
        wait_store_until(&mut cx, &store, "fallback watch released cleanly", |s| {
            core_2.files.watched_roots().is_empty()
                && s.worktree_scheduler.watches.watched_roots.is_empty()
                && s.refresh_idle()
        });

        // 4. Contrast: Checkout (desired-key check) and AutoBase (canonical-path cache)
        //    are NOT gated by watch connection generation bumps.
        let (chk1_enter_rx, chk1_rel_tx) = conn_fallback.push_checkout_gate(&wt_c_str);
        let (chk2_enter_rx, chk2_rel_tx) = conn_fallback.push_checkout_gate(&wt_c_str);
        let (base_enter_tx, base_enter_rx) = std::sync::mpsc::channel();
        let (base_rel_tx, base_rel_rx) = std::sync::mpsc::channel();
        conn_fallback
            .after_autobase_gates
            .lock()
            .unwrap()
            .push_back(StepGate {
                entered: base_enter_tx,
                release: base_rel_rx,
            });

        store.update(&mut cx, |store, cx| {
            store.ensure_worktree_checkout(&wt_c_str, None, cx);
            store.ensure_worktree_auto_base(&wt_b, cx);
        });
        wait_gate(&mut cx, &chk1_enter_rx, "pre-reconnect checkout gate");
        wait_gate(&mut cx, &base_enter_rx, "pre-reconnect autobase gate");

        // Bump watch fallback generation from 1 -> 2 while both Checkout and AutoBase are held.
        // Note: `rewatch_worktrees_after_reconnect` also triggers lag refresh, which queues a
        // rerun for `wt_c` (since `wt_c` is desired and in flight), while `wt_b` is not yet in
        // `worktree_auto_bases`.
        store.update(&mut cx, |store, cx| {
            store.rewatch_worktrees_after_reconnect(cx);
            assert_eq!(store.current_watch_connection_generation(), 2);
        });
        let _ = chk1_rel_tx.send(());
        let _ = base_rel_tx.send(());

        wait_gate(
            &mut cx,
            &chk2_enter_rx,
            "post-reconnect checkout follow-up gate",
        );
        wait_store_until(
            &mut cx,
            &store,
            "pre-reconnect Checkout and AutoBase results still populate cache across watch gen bump",
            |s| {
                matches!(
                    s.worktree_checkout_for(&wt_c_str, None),
                    Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/chk"
                ) && s.worktree_auto_base_for(&norm_wt_b) == Some(Some("main"))
            },
        );
        let _ = chk2_rel_tx.send(());
        wait_store_until(
            &mut cx,
            &store,
            "all jobs settled after watch gen bump",
            |s| core_2.files.watched_roots().is_empty() && s.refresh_idle(),
        );
    }

    #[test]
    fn delayed_checkout_characterizes_removal_readd_and_coalesced_refresh_1954() {
        use crate::surfaces::sidebar::{
            emptied_managed_worktrees_for_archive, resolve_row_location_with_resolver,
            LocationKind, LocationMode, PaneLocationInput,
        };
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        struct AfterGate {
            entered: std::sync::mpsc::Sender<()>,
            release: std::sync::mpsc::Receiver<()>,
        }

        struct GatedCheckoutTransport {
            inner: runner_daemon::daemon::InProcessTransport,
            checkout_calls: AtomicUsize,
            after_gates: Mutex<HashMap<String, VecDeque<AfterGate>>>,
        }

        impl GatedCheckoutTransport {
            fn push_gate(
                &self,
                cwd: &str,
            ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
                let (entered_tx, entered_rx) = std::sync::mpsc::channel();
                let (release_tx, release_rx) = std::sync::mpsc::channel();
                self.after_gates
                    .lock()
                    .unwrap()
                    .entry(cwd.to_owned())
                    .or_default()
                    .push_back(AfterGate {
                        entered: entered_tx,
                        release: release_rx,
                    });
                (entered_rx, release_tx)
            }
        }

        impl Transport for GatedCheckoutTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                let gated_cwd = match &request {
                    Request::worktree_checkout { cwd, .. } => {
                        self.checkout_calls.fetch_add(1, Ordering::AcqRel);
                        Some(cwd.to_string_lossy().into_owned())
                    }
                    _ => None,
                };
                let res = self.inner.call(request);
                if let Some(cwd_str) = gated_cwd
                    && let Some(gate) = self
                        .after_gates
                        .lock()
                        .unwrap()
                        .get_mut(&cwd_str)
                        .and_then(VecDeque::pop_front)
                {
                    let _ = gate.entered.send(());
                    let _ = gate.release.recv();
                }
                res
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                self.inner.subscribe()
            }
        }

        let wait_gate =
            |cx: &mut gpui::TestAppContext, rx: &std::sync::mpsc::Receiver<()>, label: &str| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                loop {
                    cx.run_until_parked();
                    if rx.try_recv().is_ok() {
                        break;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed out waiting for {label}"
                    );
                    std::thread::yield_now();
                }
            };

        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let temp = tempfile::Builder::new()
                .prefix("1954-delayed-checkout-")
                .tempdir()
                .unwrap();
            let repo = temp.path().join("repo");
            let wt_a = repo.join(".worktrees/wt-a");
            init_repo_with_worktree(&repo, &wt_a, "feat/alpha");
            run_git(&wt_a, &["branch", "feat/beta"]);
            let wt_c = repo.join(".worktrees/wt-c");
            run_git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat/gamma",
                    wt_c.to_str().unwrap(),
                ],
            );
            run_git(&wt_c, &["branch", "feat/delta"]);

            let wt_a_str = wt_a.to_string_lossy().into_owned();
            let wt_c_str = wt_c.to_string_lossy().into_owned();
            let norm_wt_c = normalize_checkout_path(&wt_c);

            let mut cx = gpui::TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let core = store.read_with(&cx, |s, _| s.test_core.clone());
            let transport = Arc::new(GatedCheckoutTransport {
                inner: runner_daemon::daemon::InProcessTransport(core.clone()),
                checkout_calls: AtomicUsize::new(0),
                after_gates: Mutex::new(HashMap::new()),
            });
            store.update(&mut cx, |store, _| {
                store.client = DaemonClient::new(Arc::clone(&transport) as Arc<dyn Transport>);
            });
            let project = runner_daemon::ops::project::project_create_checked(
                &core,
                "Delayed Repo".into(),
                Some(repo.to_string_lossy().into_owned()),
            )
            .unwrap();

            // Case A: Delayed Checkout for K finishes after K is removed (and not re-added) -> discarded.
            let (enter_a, release_a) = transport.push_gate(&wt_a_str);
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                     VALUES ('s-a', 'stopped', 'codex', 'codex', ?1, ?2)",
                    [project.id.as_str(), wt_a_str.as_str()],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
            wait_gate(&mut cx, &enter_a, "Case A checkout captured feat/alpha");

            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "UPDATE sessions SET archived_at = '2027-01-02T00:00:00Z' WHERE id = 's-a'",
                    [],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
            wait_store_until(
                &mut cx,
                &store,
                "Case A key removed from desired set",
                |s| {
                    !s.worktree_scheduler
                        .checkouts
                        .desired_keys
                        .contains(&WorktreeQueryKey {
                            cwd: wt_a_str.clone(),
                            project_id: Some(project.id.clone()),
                        })
                },
            );
            let calls_after_a = transport.checkout_calls.load(Ordering::Acquire);
            let _ = release_a.send(());
            wait_store_until(&mut cx, &store, "Case A delayed checkout discarded", |s| {
                s.refresh_idle()
            });
            store.read_with(&cx, |s, _| {
                assert_eq!(s.worktree_checkout_for(&wt_a_str, Some(&project.id)), None);
            });
            assert_eq!(
                transport.checkout_calls.load(Ordering::Acquire),
                calls_after_a
            );

            // Case B (baseline #1960 characterization): Delayed Checkout captures `feat/alpha`,
            // K is removed, branch switches to `feat/beta`, K is re-added via sync (mark_refresh_if_busy=false)
            // with NO intervening root refresh, then the original response is released.
            let (enter_b, release_b) = transport.push_gate(&wt_a_str);
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                     VALUES ('s-b1', 'stopped', 'codex', 'codex', ?1, ?2)",
                    [project.id.as_str(), wt_a_str.as_str()],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
            wait_gate(&mut cx, &enter_b, "Case B checkout captured feat/alpha");

            // Remove K, switch checkout to feat/beta, then re-add K with a new session.
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "UPDATE sessions SET archived_at = '2027-01-02T00:00:01Z' WHERE id = 's-b1'",
                    [],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
            wait_store_until(&mut cx, &store, "Case B key removed", |s| {
                !s.worktree_scheduler
                    .checkouts
                    .desired_keys
                    .contains(&WorktreeQueryKey {
                        cwd: wt_a_str.clone(),
                        project_id: Some(project.id.clone()),
                    })
            });
            run_git(&wt_a, &["switch", "-q", "feat/beta"]);
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                     VALUES ('s-b2', 'stopped', 'codex', 'codex', ?1, ?2)",
                    [project.id.as_str(), wt_a_str.as_str()],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
            wait_store_until(
                &mut cx,
                &store,
                "Case B key re-added while old RPC in flight",
                |s| {
                    s.worktree_scheduler
                        .checkouts
                        .desired_keys
                        .contains(&WorktreeQueryKey {
                            cwd: wt_a_str.clone(),
                            project_id: Some(project.id.clone()),
                        })
                        && s.sessions.iter().any(|sess| sess.session_id == "s-b2")
                },
            );

            // Intermediate state before releasing delayed reply: cache empty, archive suppressed.
            store.read_with(&cx, |s, _| {
                assert_eq!(s.worktree_checkout_for(&wt_a_str, Some(&project.id)), None);
                let loc = resolve_row_location_with_resolver(
                    Some(&project),
                    &[PaneLocationInput {
                        label: "B",
                        cwd: Some(&wt_a_str),
                        checkout: None,
                    }],
                    None,
                    LocationMode::Local,
                    |path| s.resolve_cached_checkout_path(path),
                );
                assert_eq!(loc.kind, LocationKind::Folder);
                assert!(emptied_managed_worktrees_for_archive(s, &["s-b2".into()], &[]).is_empty());
            });

            let calls_before_b_release = transport.checkout_calls.load(Ordering::Acquire);
            let _ = release_b.send(());
            wait_store_until(&mut cx, &store, "Case B settled after delayed reply", |s| {
                s.refresh_idle()
            });
            // Baseline behavior (#1960): re-add passed mark_refresh_if_busy=false while in-flight,
            // so no follow-up RPC ran and the delayed `feat/alpha` populates cache, label, and archive action.
            assert_eq!(
                transport.checkout_calls.load(Ordering::Acquire),
                calls_before_b_release
            );
            store.read_with(&cx, |s, _| {
                let checkout = s.worktree_checkout_for(&wt_a_str, Some(&project.id));
                assert!(matches!(
                    checkout,
                    Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/alpha"
                ));
                let loc = resolve_row_location_with_resolver(
                    Some(&project),
                    &[PaneLocationInput {
                        label: "B",
                        cwd: Some(&wt_a_str),
                        checkout,
                    }],
                    None,
                    LocationMode::Local,
                    |path| s.resolve_cached_checkout_path(path),
                );
                assert_eq!(loc.kind, LocationKind::Branch);
                assert_eq!(loc.projects_line.as_deref(), Some("feat/alpha"));
                let emptied = emptied_managed_worktrees_for_archive(s, &["s-b2".into()], &[]);
                assert_eq!(emptied.len(), 1);
                assert_eq!(emptied[0].branch, "feat/alpha");
            });

            // Case C: Delayed Checkout across removal + branch switch (`feat/gamma` -> `feat/delta`)
            // + re-addition WITH a coalesced root refresh (`mark_refresh_if_busy=true`):
            // intermediate state transiently exposes `feat/gamma`, then follow-up settles on `feat/delta`.
            let (enter_c1, release_c1) = transport.push_gate(&wt_c_str);
            let (enter_c2, release_c2) = transport.push_gate(&wt_c_str);
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "UPDATE sessions SET archived_at = '2027-01-02T00:00:02Z' WHERE id = 's-b2'",
                    [],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                     VALUES ('s-c1', 'stopped', 'codex', 'codex', ?1, ?2)",
                    [project.id.as_str(), wt_c_str.as_str()],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
            wait_gate(
                &mut cx,
                &enter_c1,
                "Case C initial checkout captured feat/gamma",
            );

            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "UPDATE sessions SET archived_at = '2027-01-02T00:00:03Z' WHERE id = 's-c1'",
                    [],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
            wait_store_until(&mut cx, &store, "Case C key removed", |s| {
                !s.worktree_scheduler
                    .checkouts
                    .desired_keys
                    .contains(&WorktreeQueryKey {
                        cwd: wt_c_str.clone(),
                        project_id: Some(project.id.clone()),
                    })
            });
            run_git(&wt_c, &["switch", "-q", "feat/delta"]);
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, project_id, cwd)
                     VALUES ('s-c2', 'stopped', 'codex', 'codex', ?1, ?2)",
                    [project.id.as_str(), wt_c_str.as_str()],
                )
                .unwrap();
            }
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
            wait_store_until(&mut cx, &store, "Case C key re-added", |s| {
                s.worktree_scheduler
                    .checkouts
                    .desired_keys
                    .contains(&WorktreeQueryKey {
                        cwd: wt_c_str.clone(),
                        project_id: Some(project.id.clone()),
                    })
                    && s.sessions.iter().any(|sess| sess.session_id == "s-c2")
            });
            // Watcher/root refresh queues a follow-up rerun for the in-flight key.
            store.update(&mut cx, |store, cx| {
                store.refresh_worktrees_for_target_root(
                    &LogicalRootKey::local_normalized(&norm_wt_c),
                    cx,
                );
            });

            let _ = release_c1.send(());
            wait_gate(
                &mut cx,
                &enter_c2,
                "Case C follow-up checkout captured feat/delta",
            );

            // Intermediate state: delayed `feat/gamma` is visible while follow-up is held at gate 2.
            store.read_with(&cx, |s, _| {
                let checkout = s.worktree_checkout_for(&wt_c_str, Some(&project.id));
                assert!(matches!(
                    checkout,
                    Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/gamma"
                ));
                let loc = resolve_row_location_with_resolver(
                    Some(&project),
                    &[PaneLocationInput {
                        label: "C",
                        cwd: Some(&wt_c_str),
                        checkout,
                    }],
                    None,
                    LocationMode::Local,
                    |path| s.resolve_cached_checkout_path(path),
                );
                assert_eq!(loc.projects_line.as_deref(), Some("feat/gamma"));
                let emptied = emptied_managed_worktrees_for_archive(s, &["s-c2".into()], &[]);
                assert_eq!(emptied.len(), 1);
                assert_eq!(emptied[0].branch, "feat/gamma");
            });

            // Final state: releasing gate 2 replaces transient state with `feat/delta`.
            let _ = release_c2.send(());
            wait_store_until(
                &mut cx,
                &store,
                "Case C follow-up settles on feat/delta",
                |s| {
                    s.refresh_idle()
                        && matches!(
                            s.worktree_checkout_for(&wt_c_str, Some(&project.id)),
                            Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/delta"
                        )
                },
            );
            store.read_with(&cx, |s, _| {
                let checkout = s.worktree_checkout_for(&wt_c_str, Some(&project.id));
                let loc = resolve_row_location_with_resolver(
                    Some(&project),
                    &[PaneLocationInput {
                        label: "C",
                        cwd: Some(&wt_c_str),
                        checkout,
                    }],
                    None,
                    LocationMode::Local,
                    |path| s.resolve_cached_checkout_path(path),
                );
                assert_eq!(loc.projects_line.as_deref(), Some("feat/delta"));
                let emptied = emptied_managed_worktrees_for_archive(s, &["s-c2".into()], &[]);
                assert_eq!(emptied.len(), 1);
                assert_eq!(emptied[0].branch, "feat/delta");
            });
        });
    }

    #[test]
    fn delayed_autobase_characterizes_branch_change_reruns_and_removal_1954() {
        use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        struct AfterGate {
            entered: std::sync::mpsc::Sender<()>,
            release: std::sync::mpsc::Receiver<()>,
        }

        struct GatedBaseTransport {
            inner: runner_daemon::daemon::InProcessTransport,
            base_calls: AtomicUsize,
            after_gates: Mutex<HashMap<PathBuf, VecDeque<AfterGate>>>,
        }

        impl GatedBaseTransport {
            fn push_gate(
                &self,
                canonical_root: &Path,
            ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
                let (entered_tx, entered_rx) = std::sync::mpsc::channel();
                let (release_tx, release_rx) = std::sync::mpsc::channel();
                self.after_gates
                    .lock()
                    .unwrap()
                    .entry(canonical_root.to_path_buf())
                    .or_default()
                    .push_back(AfterGate {
                        entered: entered_tx,
                        release: release_rx,
                    });
                (entered_rx, release_tx)
            }
        }

        impl Transport for GatedBaseTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                let gated_root = match &request {
                    Request::changes_commits { root, .. } => {
                        self.base_calls.fetch_add(1, Ordering::AcqRel);
                        Some(normalize_checkout_path(root))
                    }
                    _ => None,
                };
                let res = self.inner.call(request);
                if let Some(root) = gated_root
                    && let Some(gate) = self
                        .after_gates
                        .lock()
                        .unwrap()
                        .get_mut(&root)
                        .and_then(VecDeque::pop_front)
                {
                    let _ = gate.entered.send(());
                    let _ = gate.release.recv();
                }
                res
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                self.inner.subscribe()
            }
        }

        let wait_gate =
            |cx: &mut gpui::TestAppContext, rx: &std::sync::mpsc::Receiver<()>, label: &str| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                loop {
                    cx.run_until_parked();
                    if rx.try_recv().is_ok() {
                        break;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed out waiting for {label}"
                    );
                    std::thread::yield_now();
                }
            };

        let temp = tempfile::Builder::new()
            .prefix("1954-delayed-autobase-")
            .tempdir()
            .unwrap();

        let repo_a = temp.path().join("repo-a");
        let wt_a = repo_a.join(".worktrees/wt-a");
        init_repo_with_worktree(&repo_a, &wt_a, "feat/alpha");
        run_git(&wt_a, &["branch", "feat/beta"]);
        let norm_wt_a = normalize_checkout_path(&wt_a);
        let wt_a_str = wt_a.to_string_lossy().into_owned();

        let repo_b = temp.path().join("repo-b");
        let wt_b = repo_b.join(".worktrees/wt-b");
        init_repo_with_worktree(&repo_b, &wt_b, "feat/alpha");
        run_git(&wt_b, &["branch", "feat/beta"]);
        let norm_wt_b = normalize_checkout_path(&wt_b);
        let wt_b_str = wt_b.to_string_lossy().into_owned();

        let repo_c = temp.path().join("repo-c");
        let wt_c = repo_c.join(".worktrees/wt-c");
        init_repo_with_worktree(&repo_c, &wt_c, "feat/alpha");
        let norm_wt_c = normalize_checkout_path(&wt_c);
        let wt_c_str = wt_c.to_string_lossy().into_owned();

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |s, _| s.test_core.clone());
        let transport = Arc::new(GatedBaseTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            base_calls: AtomicUsize::new(0),
            after_gates: Mutex::new(HashMap::new()),
        });
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(Arc::clone(&transport) as Arc<dyn Transport>);
        });
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, cwd)
                 VALUES ('s-a', 'stopped', 'codex', 'codex', ?1),
                        ('s-b', 'stopped', 'codex', 'codex', ?2),
                        ('s-c', 'stopped', 'codex', 'codex', ?3)",
                [wt_a_str.as_str(), wt_b_str.as_str(), wt_c_str.as_str()],
            )
            .unwrap();
        }
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        wait_store_until(&mut cx, &store, "initial checkouts resolved", |s| {
            s.refresh_idle()
                && s.worktree_checkout_for(&wt_a_str, None).is_some()
                && s.worktree_checkout_for(&wt_b_str, None).is_some()
                && s.worktree_checkout_for(&wt_c_str, None).is_some()
        });

        // Case A: Warm AutoBase refresh delayed across branch/base change (`main` -> `master`)
        // with a queued follow-up refresh: intermediate state keeps `main`, follow-up settles `master`.
        store.update(&mut cx, |store, cx| {
            store.ensure_worktree_auto_base(&wt_a, cx);
        });
        wait_store_until(&mut cx, &store, "Case A initial auto_base cached", |s| {
            s.refresh_idle() && s.worktree_auto_base_for(&wt_a) == Some(Some("main"))
        });

        let (enter_a1, release_a1) = transport.push_gate(&norm_wt_a);
        let (enter_a2, release_a2) = transport.push_gate(&norm_wt_a);
        store.update(&mut cx, |store, cx| {
            store.refresh_worktrees_for_target_root(
                &LogicalRootKey::local_normalized(&norm_wt_a),
                cx,
            );
        });
        wait_gate(
            &mut cx,
            &enter_a1,
            "Case A warm AutoBase refresh captured main",
        );

        // Switch branch and default base ref, then queue a coalesced root refresh.
        run_git(&wt_a, &["switch", "-q", "feat/beta"]);
        run_git(&repo_a, &["branch", "-m", "main", "master"]);
        store.update(&mut cx, |store, cx| {
            store.refresh_worktrees_for_target_root(
                &LogicalRootKey::local_normalized(&norm_wt_a),
                cx,
            );
        });

        let _ = release_a1.send(());
        wait_gate(
            &mut cx,
            &enter_a2,
            "Case A follow-up AutoBase captured master",
        );
        // Intermediate state: checkout already reflects `feat/beta`, while cached auto_base still
        // shows delayed `main` until gate 2 releases.
        store.read_with(&cx, |s, _| {
            assert!(matches!(
                s.worktree_checkout_for(&wt_a_str, None),
                Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/beta"
            ));
            assert_eq!(s.worktree_auto_base_for(&wt_a), Some(Some("main")));
        });

        let _ = release_a2.send(());
        wait_store_until(
            &mut cx,
            &store,
            "Case A follow-up updates auto_base to master",
            |s| s.refresh_idle() && s.worktree_auto_base_for(&wt_a) == Some(Some("master")),
        );

        // Case B (baseline #1960 characterization): Cold first `ensure_worktree_auto_base` is held
        // across branch/base change while `refresh_worktrees_for_target_root` fires before cache
        // contains `wt_b` -> no AutoBase rerun is queued, so cache settles on stale `main`.
        let calls_before_b = transport.base_calls.load(Ordering::Acquire);
        let (enter_b, release_b) = transport.push_gate(&norm_wt_b);
        store.update(&mut cx, |store, cx| {
            store.ensure_worktree_auto_base(&wt_b, cx);
        });
        wait_gate(&mut cx, &enter_b, "Case B cold AutoBase captured main");

        run_git(&wt_b, &["switch", "-q", "feat/beta"]);
        run_git(&repo_b, &["branch", "-m", "main", "master"]);
        store.update(&mut cx, |store, cx| {
            store.refresh_worktrees_for_target_root(
                &LogicalRootKey::local_normalized(&norm_wt_b),
                cx,
            );
        });
        store.read_with(&cx, |s, _| {
            assert_eq!(
                s.worktree_auto_base_for(&wt_b),
                None,
                "cache remains empty before cold AutoBase completes"
            );
        });
        let _ = release_b.send(());
        wait_store_until(
            &mut cx,
            &store,
            "Case B settles after delayed cold AutoBase",
            |s| {
                s.refresh_idle()
                    && matches!(
                        s.worktree_checkout_for(&wt_b_str, None),
                        Some(WorktreeCheckout::Git { branch: Some(b), .. }) if b == "feat/beta"
                    )
            },
        );
        assert_eq!(
            transport.base_calls.load(Ordering::Acquire),
            calls_before_b + 1,
            "cold AutoBase missed by root refresh queues no follow-up RPC"
        );
        store.read_with(&cx, |s, _| {
            assert_eq!(
                s.worktree_auto_base_for(&wt_b),
                Some(Some("main")),
                "baseline settles on stale pre-switch auto_base when cache was empty at refresh time"
            );
        });

        // Case C: Delayed AutoBase finishes after the checkout key is removed ->
        // unlike Checkout, AutoBase caches by canonical path without checking desired keys.
        let (enter_c, release_c) = transport.push_gate(&norm_wt_c);
        store.update(&mut cx, |store, cx| {
            store.ensure_worktree_auto_base(&wt_c, cx);
        });
        wait_gate(&mut cx, &enter_c, "Case C AutoBase captured main");

        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "UPDATE sessions SET archived_at = '2027-01-02T00:00:05Z' WHERE id = 's-c'",
                [],
            )
            .unwrap();
        }
        store.update(&mut cx, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        wait_store_until(&mut cx, &store, "Case C checkout removed", |s| {
            s.worktree_checkout_for(&wt_c_str, None).is_none()
        });
        store.read_with(&cx, |s, _| {
            assert_eq!(s.worktree_auto_base_for(&wt_c), None);
        });

        let _ = release_c.send(());
        wait_store_until(&mut cx, &store, "Case C delayed AutoBase settles", |s| {
            s.refresh_idle() && s.worktree_auto_base_for(&norm_wt_c) == Some(Some("main"))
        });
        store.read_with(&cx, |s, _| {
            assert_eq!(
                s.worktree_checkout_for(&wt_c_str, None),
                None,
                "checkout remains absent after removal"
            );
            assert_eq!(
                s.worktree_auto_base_for(&norm_wt_c),
                Some(Some("main")),
                "AutoBase stores canonical-path cache entry even after checkout key removal"
            );
        });
    }
}
