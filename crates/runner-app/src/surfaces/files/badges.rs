//! Shared checkout status badge subscriptions across visible sources and
//! windows (#1817).
//!
//! One `CheckoutBadgeService` lives per app (matching [`super::FilesHub`]) and
//! holds at most one daemon watch per normalized Git checkout top, shared
//! across all visible session panes, split menus, and launchers. Plain folders,
//! dormant WSL2 distributions, and disabled Changes views skip badge watches
//! altogether. No filesystem I/O runs during paint.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, AppContext as _, BackgroundExecutor, Context, Entity, EntityId, Global, Subscription,
    WindowId,
};
use runner_core::app_paths::{
    checkout_alias_lookup_key, normalize_checkout_path, same_normalized_checkout_path,
};
use runner_core::protocol::files::FilesRootOutcome;
use runner_core::protocol::DaemonClient;

use super::identity::{FilesTarget, LogicalRootKey, WatchEventCursor, WatchTargetRoot};
use super::tree::PreparedStatus;
use super::watch::{WatchConnection, WatchOutcome, WatchRegistration, WatchSync};
use super::{hub, FilesEvent, FilesHub};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) enum BadgeConsumerKey {
    Pane {
        window_id: WindowId,
        tab_id: String,
        pane_id: String,
    },
    Launcher {
        window_id: WindowId,
        launcher_id: EntityId,
    },
}

impl BadgeConsumerKey {
    fn window_id(&self) -> WindowId {
        match self {
            Self::Pane { window_id, .. } | Self::Launcher { window_id, .. } => *window_id,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum BadgeRawKey {
    Local(PathBuf),
    /// Exact opaque string for non-local targets so distinct strings like
    /// `/a/./b` and `/a/b` never collapse under `PathBuf` component equality.
    Opaque(FilesTarget, String),
}

impl BadgeRawKey {
    fn new(target: &FilesTarget, raw_path: &Path) -> Self {
        if target.is_local() {
            Self::Local(raw_path.to_path_buf())
        } else {
            Self::Opaque(target.clone(), raw_path.to_string_lossy().into_owned())
        }
    }

    fn target_matches(&self, target: &FilesTarget) -> bool {
        match self {
            Self::Local(_) => target.is_local(),
            Self::Opaque(t, _) => t == target,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PathResolution {
    Git {
        target_root: WatchTargetRoot,
        /// `true` when the consumer's `raw_path` itself resolves to the checkout
        /// top (not a subfolder beneath it), so it can safely seed local event
        /// alias lookup without ever aliasing a subfolder to its parent checkout.
        raw_is_checkout_top: bool,
    },
    WslStopped,
    NonGit,
}

/// Off-thread translation of `files_root_path` into a badge `PathResolution`.
/// Keeps requested subfolders separate from `&git.top` and never probes local
/// filesystems for non-local targets or WSL UNC paths.
pub(crate) fn resolve_root_outcome_off_thread(
    target: &FilesTarget,
    raw_path: &Path,
    outcome: FilesRootOutcome,
) -> PathResolution {
    match outcome {
        FilesRootOutcome::Root(root) => {
            let Some(git) = root.git else {
                return PathResolution::NonGit;
            };
            if target.is_local() {
                // Watch the Git checkout top (never the requested subfolder);
                // normalize_checkout_path stays lexical for WSL UNC paths.
                let norm_top = normalize_checkout_path(&git.top);
                let raw_norm = normalize_checkout_path(raw_path);
                let raw_is_checkout_top = same_normalized_checkout_path(&raw_norm, &norm_top);
                let target_root = WatchTargetRoot::local(&norm_top, Some(&norm_top));
                PathResolution::Git {
                    target_root,
                    raw_is_checkout_top,
                }
            } else {
                let top_str = git.top.to_string_lossy().into_owned();
                let target_root = WatchTargetRoot {
                    key: LogicalRootKey::opaque(target.clone(), top_str.clone()),
                    path: PathBuf::from(top_str),
                };
                PathResolution::Git {
                    target_root,
                    raw_is_checkout_top: false,
                }
            }
        }
        FilesRootOutcome::WslStopped { .. } => PathResolution::WslStopped,
        FilesRootOutcome::Missing { .. } | FilesRootOutcome::ChooseFolder => PathResolution::NonGit,
    }
}

struct ConsumerEntry {
    owner: EntityId,
    target: FilesTarget,
    /// Exact target-qualified raw key (uses exact string spelling for non-local
    /// targets so `/a/./b` and `/a/b` never collapse).
    raw_key: BadgeRawKey,
    /// Requested folder/subfolder supplied by the pane or launcher, kept
    /// distinct from the watched Git checkout top (`checkout_top`).
    raw_path: PathBuf,
    checkout_top: Option<WatchTargetRoot>,
    /// Globally unique token allocated per resolution attempt across consumer
    /// lifetimes so a remove + re-add can never match an obsolete completion.
    resolve_token: u64,
    resolving: bool,
}

struct CheckoutWatchEntry {
    target_root: WatchTargetRoot,
    consumers: HashSet<BadgeConsumerKey>,
    review_count: Option<usize>,
    has_status: bool,
    watch_status_seq: u64,
    event_cursor: WatchEventCursor,
}

struct GlobalCheckoutBadges(Entity<CheckoutBadgeService>);

impl Global for GlobalCheckoutBadges {}

pub(crate) fn checkout_badges(client: &DaemonClient, cx: &mut App) -> Entity<CheckoutBadgeService> {
    if let Some(existing) = cx.try_global::<GlobalCheckoutBadges>() {
        return existing.0.clone();
    }
    let client = client.clone();
    let entity = cx.new(|cx| CheckoutBadgeService::new(client, cx));
    cx.set_global(GlobalCheckoutBadges(entity.clone()));
    entity
}

pub(crate) fn try_checkout_badges(cx: &App) -> Option<Entity<CheckoutBadgeService>> {
    cx.try_global::<GlobalCheckoutBadges>()
        .map(|global| global.0.clone())
}

pub(crate) struct CheckoutBadgeService {
    client: DaemonClient,
    connection_pin: Option<Arc<dyn runner_app::bootstrap::ConnectionPin>>,
    executor: BackgroundExecutor,
    consumers: HashMap<BadgeConsumerKey, ConsumerEntry>,
    resolved_paths: HashMap<BadgeRawKey, PathResolution>,
    /// Pure-memory map from pre-resolved lexical local checkout alias ->
    /// normalized checkout `LogicalRootKey` (populated off-thread only; never
    /// maps subfolders to a parent checkout top). Eliminates foreground
    /// `normalize_checkout_path` and avoids probing unknown paths.
    known_local_aliases: HashMap<PathBuf, LogicalRootKey>,
    watches: HashMap<LogicalRootKey, CheckoutWatchEntry>,
    registrations: HashMap<LogicalRootKey, WatchRegistration>,
    /// Monotonically increasing sequence shared across watch status fetches and
    /// consumer resolve attempts so stale replies or obsolete resolves can
    /// never match across remove/re-add lifetimes.
    next_seq: u64,
    _hub: Subscription,
    #[cfg(test)]
    target_connections: HashMap<FilesTarget, (DaemonClient, WatchConnection)>,
    #[cfg(test)]
    fail_next_resolve: bool,
    #[cfg(test)]
    completed_resolves: usize,
    #[cfg(test)]
    hold_next_resolve: Option<(
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        futures::channel::oneshot::Receiver<()>,
    )>,
    #[cfg(test)]
    hold_watched_status: bool,
    #[cfg(test)]
    held_watched_status: Vec<(
        futures::channel::oneshot::Sender<()>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    )>,
    #[cfg(test)]
    released_watched_status_done: Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl CheckoutBadgeService {
    fn new(client: DaemonClient, cx: &mut Context<Self>) -> Self {
        let connection_pin = cx
            .try_global::<crate::app_store::GlobalAppStore>()
            .and_then(|store| store.0.read(cx).watch_connection_pin());
        let hub = hub(&client, cx);
        let _hub = cx.subscribe(&hub, |this, _: Entity<FilesHub>, event, cx| {
            this.on_files_event(event, cx);
        });
        cx.on_release(|this: &mut Self, _| {
            for registration in this.registrations.values() {
                registration.release();
            }
        })
        .detach();
        Self {
            client,
            connection_pin,
            executor: cx.background_executor().clone(),
            consumers: HashMap::new(),
            resolved_paths: HashMap::new(),
            known_local_aliases: HashMap::new(),
            watches: HashMap::new(),
            registrations: HashMap::new(),
            next_seq: 0,
            _hub,
            #[cfg(test)]
            target_connections: HashMap::new(),
            #[cfg(test)]
            fail_next_resolve: false,
            #[cfg(test)]
            completed_resolves: 0,
            #[cfg(test)]
            hold_next_resolve: None,
            #[cfg(test)]
            hold_watched_status: false,
            #[cfg(test)]
            held_watched_status: Vec::new(),
            #[cfg(test)]
            released_watched_status_done: Vec::new(),
        }
    }

    fn client_for_target(&self, target: &FilesTarget) -> DaemonClient {
        #[cfg(test)]
        if let Some((client, _)) = self.target_connections.get(target) {
            return client.clone();
        }
        let _ = target;
        self.client.clone()
    }

    fn connection_for_target(&self, target: &FilesTarget) -> WatchConnection {
        #[cfg(test)]
        if let Some((_, connection)) = self.target_connections.get(target) {
            return connection.clone();
        }
        let _ = target;
        WatchConnection::new(self.client.clone(), self.connection_pin.clone())
    }

    fn registration_for(&mut self, checkout_key: &LogicalRootKey) -> &WatchRegistration {
        if !self.registrations.contains_key(checkout_key) {
            let connection = self.connection_for_target(checkout_key.target());
            self.registrations.insert(
                checkout_key.clone(),
                WatchRegistration::new(connection, self.executor.clone()),
            );
        }
        self.registrations
            .get(checkout_key)
            .expect("registration inserted")
    }

    fn allocate_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        self.next_seq
    }

    fn notify_owners(owners: HashSet<EntityId>, cx: &mut Context<Self>) {
        for owner in owners {
            cx.defer(move |cx| cx.notify(owner));
        }
    }

    fn owners_for_checkout(&self, checkout_key: &LogicalRootKey) -> HashSet<EntityId> {
        let Some(entry) = self.watches.get(checkout_key) else {
            return HashSet::new();
        };
        entry
            .consumers
            .iter()
            .filter_map(|key| self.consumers.get(key).map(|consumer| consumer.owner))
            .collect()
    }

    /// Synchronizes the exact set of visible badge consumers for `window_id`.
    /// Any prior consumers owned by `window_id` not present in `active` are
    /// released immediately; checkouts whose last consumer leaves are unwatched.
    pub(crate) fn sync_window_consumers(
        &mut self,
        window_id: WindowId,
        changes_enabled: bool,
        active: Vec<(BadgeConsumerKey, EntityId, PathBuf)>,
        cx: &mut Context<Self>,
    ) {
        if !changes_enabled {
            self.release_window(window_id, cx);
            return;
        }
        let wanted: HashSet<BadgeConsumerKey> =
            active.iter().map(|(key, _, _)| key.clone()).collect();
        let stale: Vec<BadgeConsumerKey> = self
            .consumers
            .keys()
            .filter(|key| key.window_id() == window_id && !wanted.contains(*key))
            .cloned()
            .collect();
        for key in stale {
            self.remove_consumer(&key, cx);
        }
        for (key, owner, raw_path) in active {
            self.set_consumer(key, owner, raw_path, cx);
        }
    }

    pub(crate) fn set_consumer(
        &mut self,
        key: BadgeConsumerKey,
        owner: EntityId,
        raw_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.set_consumer_for_target(key, owner, FilesTarget::Local, raw_path, cx);
    }

    pub(crate) fn set_consumer_for_target(
        &mut self,
        key: BadgeConsumerKey,
        owner: EntityId,
        target: FilesTarget,
        raw_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let raw_key = BadgeRawKey::new(&target, &raw_path);
        if let Some(existing) = self.consumers.get_mut(&key) {
            if existing.raw_key == raw_key {
                existing.owner = owner;
                let needs_retry = existing.checkout_top.is_none()
                    && !existing.resolving
                    && !self.resolved_paths.contains_key(&raw_key);
                if needs_retry {
                    let resolve_token = self.allocate_seq();
                    if let Some(existing) = self.consumers.get_mut(&key) {
                        existing.resolve_token = resolve_token;
                    }
                    self.resolve_or_bind(key, target, raw_key, raw_path, resolve_token, cx);
                }
                return;
            }
            let old_checkout = existing.checkout_top.take();
            existing.owner = owner;
            existing.target = target.clone();
            existing.raw_key = raw_key.clone();
            existing.raw_path = raw_path.clone();
            existing.resolving = false;
            let resolve_token = self.allocate_seq();
            if let Some(existing) = self.consumers.get_mut(&key) {
                existing.resolve_token = resolve_token;
            }
            if let Some(old_top) = old_checkout {
                self.detach_consumer_from_checkout(&key, &old_top.key, cx);
            }
            self.resolve_or_bind(key, target, raw_key, raw_path, resolve_token, cx);
            return;
        }
        let resolve_token = self.allocate_seq();
        self.consumers.insert(
            key.clone(),
            ConsumerEntry {
                owner,
                target: target.clone(),
                raw_key: raw_key.clone(),
                raw_path: raw_path.clone(),
                checkout_top: None,
                resolve_token,
                resolving: false,
            },
        );
        self.resolve_or_bind(key, target, raw_key, raw_path, resolve_token, cx);
    }

    pub(crate) fn remove_consumer(&mut self, key: &BadgeConsumerKey, cx: &mut Context<Self>) {
        if let Some(removed) = self.consumers.remove(key) {
            if let Some(top) = removed.checkout_top {
                self.detach_consumer_from_checkout(key, &top.key, cx);
            }
        }
    }

    pub(crate) fn has_consumers_for_window(&self, window_id: WindowId) -> bool {
        self.consumers
            .keys()
            .any(|key| key.window_id() == window_id)
    }

    pub(crate) fn release_window(&mut self, window_id: WindowId, cx: &mut Context<Self>) {
        let keys: Vec<BadgeConsumerKey> = self
            .consumers
            .keys()
            .filter(|key| key.window_id() == window_id)
            .cloned()
            .collect();
        for key in keys {
            self.remove_consumer(&key, cx);
        }
    }

    fn record_local_alias_for_resolution(&mut self, raw_path: &Path, resolution: &PathResolution) {
        let PathResolution::Git {
            target_root,
            raw_is_checkout_top,
        } = resolution
        else {
            return;
        };
        if !target_root.key.is_local() {
            return;
        }
        self.known_local_aliases.insert(
            checkout_alias_lookup_key(&target_root.path),
            target_root.key.clone(),
        );
        if *raw_is_checkout_top {
            self.known_local_aliases
                .insert(checkout_alias_lookup_key(raw_path), target_root.key.clone());
        }
    }

    fn resolve_or_bind(
        &mut self,
        key: BadgeConsumerKey,
        target: FilesTarget,
        raw_key: BadgeRawKey,
        raw_path: PathBuf,
        resolve_token: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(cached) = self.resolved_paths.get(&raw_key).cloned() {
            if let Some(consumer) = self.consumers.get_mut(&key) {
                consumer.resolving = false;
            }
            self.record_local_alias_for_resolution(&raw_path, &cached);
            match cached {
                PathResolution::Git { target_root, .. } => {
                    self.bind_consumer_to_checkout(&key, target_root, cx);
                }
                PathResolution::WslStopped | PathResolution::NonGit => {}
            }
            return;
        }
        if let Some(consumer) = self.consumers.get_mut(&key) {
            consumer.resolving = true;
        }
        #[cfg(test)]
        let force_fail = std::mem::take(&mut self.fail_next_resolve);
        #[cfg(test)]
        let hold_resolve = self.hold_next_resolve.take();
        let client = self.client_for_target(&target);
        let path_for_task = raw_path.clone();
        let target_for_task = target.clone();
        let task = cx.background_spawn(async move {
            #[cfg(test)]
            if force_fail {
                return None;
            }
            client
                .files_root_path(&path_for_task, false)
                .ok()
                .map(|outcome| {
                    resolve_root_outcome_off_thread(&target_for_task, &path_for_task, outcome)
                })
        });
        cx.spawn(async move |this, cx| {
            let resolution = task.await;
            #[cfg(test)]
            if let Some((ready, gate)) = hold_resolve {
                ready.store(true, std::sync::atomic::Ordering::Release);
                let _ = gate.await;
            }
            let _ = this.update(cx, |this, cx| {
                #[cfg(test)]
                {
                    this.completed_resolves += 1;
                }
                let Some(consumer) = this.consumers.get_mut(&key) else {
                    return;
                };
                if consumer.resolve_token != resolve_token || consumer.raw_key != raw_key {
                    return;
                }
                consumer.resolving = false;
                let owner = consumer.owner;
                let Some(resolution) = resolution else {
                    return;
                };
                // Cached until Resync or RootChanged recovery clears it.
                this.record_local_alias_for_resolution(&raw_path, &resolution);
                this.resolved_paths.insert(raw_key, resolution.clone());
                match resolution {
                    PathResolution::Git { target_root, .. } => {
                        this.bind_consumer_to_checkout(&key, target_root, cx);
                    }
                    PathResolution::WslStopped | PathResolution::NonGit => {
                        cx.defer(move |cx| cx.notify(owner));
                    }
                }
            });
        })
        .detach();
    }

    fn reresolve_unbound_consumers(&mut self, target: &FilesTarget, cx: &mut Context<Self>) {
        let unbound_keys: Vec<BadgeConsumerKey> = self
            .consumers
            .iter()
            .filter(|(_, consumer)| {
                &consumer.target == target
                    && consumer.checkout_top.is_none()
                    && !self.resolved_paths.contains_key(&consumer.raw_key)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in unbound_keys {
            let resolve_token = self.allocate_seq();
            let Some((target, raw_key, raw_path)) = self.consumers.get_mut(&key).map(|consumer| {
                consumer.resolve_token = resolve_token;
                (
                    consumer.target.clone(),
                    consumer.raw_key.clone(),
                    consumer.raw_path.clone(),
                )
            }) else {
                continue;
            };
            self.resolve_or_bind(key, target, raw_key, raw_path, resolve_token, cx);
        }
    }

    fn bind_consumer_to_checkout(
        &mut self,
        key: &BadgeConsumerKey,
        checkout_top: WatchTargetRoot,
        cx: &mut Context<Self>,
    ) {
        let Some(consumer) = self.consumers.get_mut(key) else {
            return;
        };
        if let Some(prev) = consumer.checkout_top.as_ref()
            && prev.key == checkout_top.key
        {
            if let Some(watch) = self.watches.get_mut(&checkout_top.key) {
                watch.consumers.insert(key.clone());
            }
            return;
        }
        let prev_key = consumer
            .checkout_top
            .replace(checkout_top.clone())
            .map(|prev| prev.key);
        let owner = consumer.owner;
        if let Some(prev_key) = prev_key {
            self.detach_consumer_from_checkout(key, &prev_key, cx);
        }
        if let Some(watch) = self.watches.get_mut(&checkout_top.key) {
            watch.consumers.insert(key.clone());
            if watch.review_count.is_some() {
                cx.defer(move |cx| cx.notify(owner));
            }
            return;
        }
        let mut consumers = HashSet::new();
        consumers.insert(key.clone());
        let watch_status_seq = self.allocate_seq();
        let watch_key = checkout_top.key.clone();
        self.watches.insert(
            watch_key,
            CheckoutWatchEntry {
                target_root: checkout_top.clone(),
                consumers,
                review_count: None,
                has_status: false,
                watch_status_seq,
                event_cursor: WatchEventCursor::default(),
            },
        );
        self.subscribe_and_fetch_watched_status(checkout_top, watch_status_seq, false, cx);
    }

    fn detach_consumer_from_checkout(
        &mut self,
        key: &BadgeConsumerKey,
        checkout_key: &LogicalRootKey,
        _cx: &mut Context<Self>,
    ) {
        let should_unwatch = if let Some(watch) = self.watches.get_mut(checkout_key) {
            watch.consumers.remove(key);
            watch.consumers.is_empty()
        } else {
            false
        };
        if should_unwatch {
            self.watches.remove(checkout_key);
            self.known_local_aliases
                .retain(|_, mapped| mapped != checkout_key);
            if let Some(registration) = self.registrations.get(checkout_key) {
                registration.set_desired(None);
            }
            self.registrations
                .retain(|root, reg| self.watches.contains_key(root) || !reg.is_idle());
        }
    }

    fn subscribe_and_fetch_watched_status(
        &mut self,
        checkout_top: WatchTargetRoot,
        status_seq: u64,
        reconnect: bool,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        let hold_gate = if self.hold_watched_status {
            let (gate_tx, gate_rx) = futures::channel::oneshot::channel();
            let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.held_watched_status.push((
                gate_tx,
                std::sync::Arc::clone(&ready),
                std::sync::Arc::clone(&done),
            ));
            Some((gate_rx, ready, done))
        } else {
            None
        };
        let watch_key = checkout_top.key.clone();
        let sync = {
            let registration = self.registration_for(&watch_key);
            if reconnect {
                registration.on_reconnect_with_desired(Some(checkout_top))
            } else {
                registration.set_desired(Some(checkout_top))
            }
        };

        cx.spawn(async move |this, cx| {
            enum SyncOutcome {
                FetchStatus(PathBuf, DaemonClient),
                Error,
                Ignore,
            }
            let outcome = match sync {
                WatchSync::Confirmed {
                    target_root,
                    client,
                } => SyncOutcome::FetchStatus(target_root.path, client),
                WatchSync::Pending(ready) => match ready.await {
                    Ok(WatchOutcome::Acquired {
                        target_root,
                        client,
                    }) => SyncOutcome::FetchStatus(target_root.path, client),
                    Ok(WatchOutcome::Failed { .. }) => SyncOutcome::Error,
                    Ok(WatchOutcome::Cancelled | WatchOutcome::Superseded) | Err(_) => {
                        SyncOutcome::Ignore
                    }
                },
                WatchSync::Failed { .. } => SyncOutcome::Error,
                WatchSync::Idle => SyncOutcome::Ignore,
            };
            let status_result = match outcome {
                SyncOutcome::FetchStatus(root_for_status, client) => {
                    let status_task = cx.background_spawn(async move {
                        client.files_watched_status(&root_for_status)
                    });
                    Some(status_task.await.ok())
                }
                SyncOutcome::Error => Some(None),
                SyncOutcome::Ignore => None,
            };
            #[cfg(test)]
            let done_flag = if let Some((gate, ready, done)) = hold_gate {
                if status_result.is_some() {
                    ready.store(true, std::sync::atomic::Ordering::Release);
                    let _ = gate.await;
                    Some(done)
                } else {
                    done.store(true, std::sync::atomic::Ordering::Release);
                    None
                }
            } else {
                None
            };
            let Some(status) = status_result else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.watches.get_mut(&watch_key) else {
                    return;
                };
                if entry.watch_status_seq != status_seq {
                    return;
                }
                if status.is_some() {
                    entry.has_status = true;
                }
                let next_count = status.and_then(|s| s.review_count);
                if entry.review_count != next_count {
                    entry.review_count = next_count;
                    let owners = this.owners_for_checkout(&watch_key);
                    Self::notify_owners(owners, cx);
                }
            });
            #[cfg(test)]
            if let Some(done) = done_flag {
                done.store(true, std::sync::atomic::Ordering::Release);
            }
        })
        .detach();
    }

    fn refresh_status_without_rewatch(
        &mut self,
        checkout_top: WatchTargetRoot,
        status_seq: u64,
        cx: &mut Context<Self>,
    ) {
        let client = self.client_for_target(checkout_top.key.target());
        let watch_key = checkout_top.key;
        let root_for_status = checkout_top.path;
        let status_task =
            cx.background_spawn(async move { client.files_status(&root_for_status).ok() });
        cx.spawn(async move |this, cx| {
            let status = status_task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.watches.get_mut(&watch_key) else {
                    return;
                };
                if entry.watch_status_seq != status_seq {
                    return;
                }
                entry.has_status = true;
                let next_count = status.and_then(|s| s.review_count);
                if entry.review_count != next_count {
                    entry.review_count = next_count;
                    let owners = this.owners_for_checkout(&watch_key);
                    Self::notify_owners(owners, cx);
                }
            });
        })
        .detach();
    }

    fn lookup_watch_key_no_fs(
        &self,
        target: &FilesTarget,
        root_key: &LogicalRootKey,
        raw_root: &Path,
    ) -> Option<LogicalRootKey> {
        if self.watches.contains_key(root_key) {
            return Some(root_key.clone());
        }
        if target.is_local() {
            let alias = checkout_alias_lookup_key(raw_root);
            if let Some(mapped) = self.known_local_aliases.get(&alias)
                && self.watches.contains_key(mapped)
            {
                return Some(mapped.clone());
            }
        }
        None
    }

    fn apply_status_for_key(
        &mut self,
        watch_key: &LogicalRootKey,
        status: &Arc<PreparedStatus>,
        watch_id: u64,
        flush_seq: Option<u64>,
        initial: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.watches.get_mut(watch_key) else {
            return;
        };
        if !entry
            .event_cursor
            .accept_status(watch_id, flush_seq, initial, entry.has_status)
        {
            return;
        }
        // Only non-initial live status events advance `watch_status_seq`:
        // a delayed `initial: true` event from a previously unwatched
        // watcher must never supersede a newly subscribed watch's
        // in-flight `files_watched_status` read.
        let next_seq = (!initial).then(|| self.allocate_seq());
        if let Some(entry) = self.watches.get_mut(watch_key) {
            if let Some(seq) = next_seq {
                entry.watch_status_seq = seq;
                entry.has_status = true;
            }
            let next_count = status.status.review_count;
            if entry.review_count != next_count {
                entry.review_count = next_count;
                let owners = self.owners_for_checkout(watch_key);
                Self::notify_owners(owners, cx);
            }
        }
    }

    fn on_files_event(&mut self, event: &FilesEvent, cx: &mut Context<Self>) {
        match event {
            FilesEvent::Status {
                target,
                root_key,
                root,
                status,
                watch_id,
                flush_seq,
                initial,
            } => {
                if let Some(matched_key) = self.lookup_watch_key_no_fs(target, root_key, root) {
                    self.apply_status_for_key(
                        &matched_key,
                        status,
                        *watch_id,
                        *flush_seq,
                        *initial,
                        cx,
                    );
                }
            }
            FilesEvent::Resync { target, rewatch } => {
                self.resolved_paths.retain(|k, _| !k.target_matches(target));
                if target.is_local() && *rewatch {
                    self.known_local_aliases
                        .retain(|_, watch_key| self.watches.contains_key(watch_key));
                }
                let keys: Vec<LogicalRootKey> = self
                    .watches
                    .keys()
                    .filter(|key| key.target() == target)
                    .cloned()
                    .collect();
                let mut active = Vec::with_capacity(keys.len());
                for key in keys {
                    let seq = self.allocate_seq();
                    if let Some(entry) = self.watches.get_mut(&key) {
                        entry.watch_status_seq = seq;
                        if *rewatch {
                            entry.has_status = false;
                            entry.event_cursor.reset();
                        }
                        active.push((entry.target_root.clone(), seq));
                    }
                }
                if *rewatch {
                    for (root_key, reg) in &self.registrations {
                        if root_key.target() == target && !self.watches.contains_key(root_key) {
                            reg.note_reconnect_without_rewatch();
                        }
                    }
                    self.registrations
                        .retain(|root, reg| self.watches.contains_key(root) || !reg.is_idle());
                }
                for (target_root, seq) in active {
                    if *rewatch {
                        self.subscribe_and_fetch_watched_status(target_root, seq, true, cx);
                    } else {
                        self.refresh_status_without_rewatch(target_root, seq, cx);
                    }
                }
                self.reresolve_unbound_consumers(target, cx);
            }
            FilesEvent::RootChanged { target, .. } => {
                self.resolved_paths.retain(|k, res| {
                    !k.target_matches(target) || !matches!(res, PathResolution::WslStopped)
                });
                self.reresolve_unbound_consumers(target, cx);
            }
            FilesEvent::Changed { .. } | FilesEvent::Viewed { .. } => {}
        }
    }

    /// Pure memory lookup for paint: returns the current known review count
    /// (`Some(0)` when clean, `Some(n)` when dirty, `None` when unknown,
    /// non-Git, dormant WSL, or not tracked).
    pub(crate) fn review_count(&self, key: &BadgeConsumerKey) -> Option<usize> {
        let top = self.consumers.get(key)?.checkout_top.as_ref()?;
        self.watches.get(&top.key)?.review_count
    }

    /// Pure memory lookup for paint: returns the normalized Git checkout top
    /// for `key`, if resolved as a Git checkout.
    pub(crate) fn checkout_top(&self, key: &BadgeConsumerKey) -> Option<&Path> {
        self.consumers
            .get(key)?
            .checkout_top
            .as_ref()
            .map(|top| top.path.as_path())
    }

    /// Pure memory lookup by local checkout top with zero filesystem syscalls during paint.
    pub(crate) fn review_count_for_checkout(&self, checkout_top: &Path) -> Option<usize> {
        let lexical_key = LogicalRootKey::local_lexical(checkout_top);
        if let Some(entry) = self.watches.get(&lexical_key) {
            return entry.review_count;
        }
        let alias = checkout_alias_lookup_key(checkout_top);
        if let Some(mapped) = self.known_local_aliases.get(&alias)
            && let Some(entry) = self.watches.get(mapped)
        {
            return entry.review_count;
        }
        if let Some(PathResolution::Git { target_root, .. }) = self
            .resolved_paths
            .get(&BadgeRawKey::Local(checkout_top.to_path_buf()))
        {
            return self.watches.get(&target_root.key)?.review_count;
        }
        None
    }

    /// Pure memory lookup: returns `Some(true)` if `key`'s path resolved to a
    /// Git checkout (or dormant WSL), `Some(false)` if plain folder / missing,
    /// `None` if still resolving or not tracked.
    pub(crate) fn is_git(&self, key: &BadgeConsumerKey) -> Option<bool> {
        let consumer = self.consumers.get(key)?;
        if consumer.checkout_top.is_some() {
            return Some(true);
        }
        match self.resolved_paths.get(&consumer.raw_key)? {
            PathResolution::Git { .. } | PathResolution::WslStopped => Some(true),
            PathResolution::NonGit => Some(false),
        }
    }

    #[cfg(test)]
    pub(crate) fn register_target_connection(
        &mut self,
        target: FilesTarget,
        client: DaemonClient,
        pin: Option<Arc<dyn runner_app::bootstrap::ConnectionPin>>,
    ) {
        let connection = WatchConnection::new(client.clone(), pin);
        self.target_connections.insert(target, (client, connection));
    }

    #[cfg(test)]
    pub(crate) fn watched_roots(&self) -> Vec<PathBuf> {
        self.watches
            .iter()
            .filter(|(key, _)| {
                self.registrations
                    .get(*key)
                    .is_some_and(|reg| reg.is_confirmed())
            })
            .map(|(_, entry)| entry.target_root.path.clone())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn watched_keys(&self) -> Vec<LogicalRootKey> {
        self.watches
            .keys()
            .filter(|key| {
                self.registrations
                    .get(*key)
                    .is_some_and(|reg| reg.is_confirmed())
            })
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn watch_registration(&self, checkout_top: &Path) -> Option<&WatchRegistration> {
        let key = LogicalRootKey::local_lexical(checkout_top);
        self.registrations.get(&key)
    }

    #[cfg(test)]
    pub(crate) fn watch_registration_for_key(
        &self,
        key: &LogicalRootKey,
    ) -> Option<&WatchRegistration> {
        self.registrations.get(key)
    }

    #[cfg(test)]
    pub(crate) fn all_registrations_idle(&self) -> bool {
        self.registrations.values().all(|reg| reg.is_idle())
    }

    #[cfg(test)]
    pub(crate) fn consumer_count(&self) -> usize {
        self.consumers.len()
    }

    #[cfg(test)]
    pub(crate) fn fail_next_resolve(&mut self) {
        self.fail_next_resolve = true;
    }

    #[cfg(test)]
    pub(crate) fn completed_resolves(&self) -> usize {
        self.completed_resolves
    }

    #[cfg(test)]
    pub(crate) fn stage_hold_next_resolve(
        &mut self,
    ) -> (
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        futures::channel::oneshot::Sender<()>,
    ) {
        let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = futures::channel::oneshot::channel();
        self.hold_next_resolve = Some((std::sync::Arc::clone(&ready), rx));
        (ready, tx)
    }

    #[cfg(test)]
    pub(crate) fn set_hold_watched_status(&mut self, hold: bool) {
        self.hold_watched_status = hold;
    }

    #[cfg(test)]
    pub(crate) fn held_watched_status_ready_len(&self) -> usize {
        self.held_watched_status
            .iter()
            .filter(|(_, ready, _)| ready.load(std::sync::atomic::Ordering::Acquire))
            .count()
    }

    #[cfg(test)]
    pub(crate) fn release_held_watched_status(&mut self) -> usize {
        let mut count = 0;
        for (tx, _, done) in self.held_watched_status.drain(..) {
            self.released_watched_status_done.push(done);
            let _ = tx.send(());
            count += 1;
        }
        count
    }

    #[cfg(test)]
    pub(crate) fn released_watched_status_all_completed(&self) -> bool {
        !self.released_watched_status_done.is_empty()
            && self
                .released_watched_status_done
                .iter()
                .all(|done| done.load(std::sync::atomic::Ordering::Acquire))
    }
}
