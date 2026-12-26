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

use gpui::{App, AppContext as _, Context, Entity, EntityId, Global, Subscription, Task, WindowId};
use runner_core::protocol::files::FilesRootOutcome;
use runner_core::protocol::DaemonClient;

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

#[derive(Clone, Debug, Eq, PartialEq)]
enum PathResolution {
    Git(PathBuf),
    WslStopped,
    NonGit,
}

struct ConsumerEntry {
    owner: EntityId,
    raw_path: PathBuf,
    checkout_top: Option<PathBuf>,
    generation: u64,
    resolving: bool,
}

struct CheckoutWatchEntry {
    consumers: HashSet<BadgeConsumerKey>,
    review_count: Option<usize>,
    has_status: bool,
    watch_status_seq: u64,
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
    consumers: HashMap<BadgeConsumerKey, ConsumerEntry>,
    resolved_paths: HashMap<PathBuf, PathResolution>,
    watches: HashMap<PathBuf, CheckoutWatchEntry>,
    /// Per-checkout sequential watch/unwatch chain so an unwatch never
    /// overtakes the watch it undoes, and a rapid resubscribe waits for the
    /// prior unwatch.
    watch_chains: HashMap<PathBuf, Task<()>>,
    /// Monotonically increasing status sequence across all watches and
    /// remove/re-add cycles so stale watched-status replies can never match a
    /// newly recreated watch entry.
    next_watch_status_seq: u64,
    _hub: Subscription,
    #[cfg(test)]
    fail_next_resolve: bool,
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
        let hub = hub(&client, cx);
        let _hub = cx.subscribe(&hub, |this, _: Entity<FilesHub>, event, cx| {
            this.on_files_event(event, cx);
        });
        Self {
            client,
            consumers: HashMap::new(),
            resolved_paths: HashMap::new(),
            watches: HashMap::new(),
            watch_chains: HashMap::new(),
            next_watch_status_seq: 0,
            _hub,
            #[cfg(test)]
            fail_next_resolve: false,
            #[cfg(test)]
            hold_watched_status: false,
            #[cfg(test)]
            held_watched_status: Vec::new(),
            #[cfg(test)]
            released_watched_status_done: Vec::new(),
        }
    }

    fn allocate_status_seq(&mut self) -> u64 {
        self.next_watch_status_seq = self.next_watch_status_seq.wrapping_add(1).max(1);
        self.next_watch_status_seq
    }

    fn notify_owners(owners: HashSet<EntityId>, cx: &mut Context<Self>) {
        for owner in owners {
            cx.defer(move |cx| cx.notify(owner));
        }
    }

    fn owners_for_checkout(&self, checkout_top: &Path) -> HashSet<EntityId> {
        let Some(entry) = self.watches.get(checkout_top) else {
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
        if let Some(existing) = self.consumers.get_mut(&key) {
            if existing.raw_path == raw_path {
                existing.owner = owner;
                let needs_retry = existing.checkout_top.is_none()
                    && !existing.resolving
                    && !self.resolved_paths.contains_key(&raw_path);
                if needs_retry {
                    existing.generation += 1;
                    let generation = existing.generation;
                    self.resolve_or_bind(key, raw_path, generation, cx);
                }
                return;
            }
            let old_checkout = existing.checkout_top.take();
            existing.owner = owner;
            existing.raw_path = raw_path.clone();
            existing.generation += 1;
            existing.resolving = false;
            let generation = existing.generation;
            if let Some(old_top) = old_checkout {
                self.detach_consumer_from_checkout(&key, &old_top, cx);
            }
            self.resolve_or_bind(key, raw_path, generation, cx);
            return;
        }
        self.consumers.insert(
            key.clone(),
            ConsumerEntry {
                owner,
                raw_path: raw_path.clone(),
                checkout_top: None,
                generation: 1,
                resolving: false,
            },
        );
        self.resolve_or_bind(key, raw_path, 1, cx);
    }

    pub(crate) fn remove_consumer(&mut self, key: &BadgeConsumerKey, cx: &mut Context<Self>) {
        if let Some(removed) = self.consumers.remove(key) {
            if let Some(top) = removed.checkout_top {
                self.detach_consumer_from_checkout(key, &top, cx);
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

    fn resolve_or_bind(
        &mut self,
        key: BadgeConsumerKey,
        raw_path: PathBuf,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(cached) = self.resolved_paths.get(&raw_path).cloned() {
            if let Some(consumer) = self.consumers.get_mut(&key) {
                consumer.resolving = false;
            }
            match cached {
                PathResolution::Git(top) => self.bind_consumer_to_checkout(&key, top, cx),
                PathResolution::WslStopped | PathResolution::NonGit => {}
            }
            return;
        }
        if let Some(consumer) = self.consumers.get_mut(&key) {
            consumer.resolving = true;
        }
        #[cfg(test)]
        let force_fail = std::mem::take(&mut self.fail_next_resolve);
        let client = self.client.clone();
        let path_for_task = raw_path.clone();
        let task = cx.background_spawn(async move {
            #[cfg(test)]
            if force_fail {
                return None;
            }
            match client.files_root_path(&path_for_task, false) {
                Ok(FilesRootOutcome::Root(root)) if root.git.is_some() => {
                    Some(PathResolution::Git(
                        runner_core::app_paths::normalize_checkout_path(&root.path),
                    ))
                }
                Ok(FilesRootOutcome::WslStopped { .. }) => Some(PathResolution::WslStopped),
                Ok(FilesRootOutcome::Root(_))
                | Ok(FilesRootOutcome::Missing { .. })
                | Ok(FilesRootOutcome::ChooseFolder) => Some(PathResolution::NonGit),
                Err(_) => None,
            }
        });
        cx.spawn(async move |this, cx| {
            let resolution = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(consumer) = this.consumers.get_mut(&key) else {
                    return;
                };
                if consumer.generation != generation || consumer.raw_path != raw_path {
                    return;
                }
                consumer.resolving = false;
                let owner = consumer.owner;
                let Some(resolution) = resolution else {
                    return;
                };
                // Cached until Resync or RootChanged recovery clears it.
                this.resolved_paths.insert(raw_path, resolution.clone());
                match resolution {
                    PathResolution::Git(top) => this.bind_consumer_to_checkout(&key, top, cx),
                    PathResolution::WslStopped | PathResolution::NonGit => {
                        cx.defer(move |cx| cx.notify(owner));
                    }
                }
            });
        })
        .detach();
    }

    fn reresolve_unbound_consumers(&mut self, cx: &mut Context<Self>) {
        let unbound: Vec<(BadgeConsumerKey, PathBuf, u64)> = self
            .consumers
            .iter_mut()
            .filter(|(_, consumer)| {
                consumer.checkout_top.is_none()
                    && !self.resolved_paths.contains_key(&consumer.raw_path)
            })
            .map(|(key, consumer)| {
                consumer.generation += 1;
                (key.clone(), consumer.raw_path.clone(), consumer.generation)
            })
            .collect();
        for (key, raw_path, generation) in unbound {
            self.resolve_or_bind(key, raw_path, generation, cx);
        }
    }

    fn bind_consumer_to_checkout(
        &mut self,
        key: &BadgeConsumerKey,
        checkout_top: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some(consumer) = self.consumers.get_mut(key) else {
            return;
        };
        consumer.checkout_top = Some(checkout_top.clone());
        let owner = consumer.owner;
        if let Some(watch) = self.watches.get_mut(&checkout_top) {
            watch.consumers.insert(key.clone());
            if watch.review_count.is_some() {
                cx.defer(move |cx| cx.notify(owner));
            }
            return;
        }
        let mut consumers = HashSet::new();
        consumers.insert(key.clone());
        let watch_status_seq = self.allocate_status_seq();
        self.watches.insert(
            checkout_top.clone(),
            CheckoutWatchEntry {
                consumers,
                review_count: None,
                has_status: false,
                watch_status_seq,
            },
        );
        self.subscribe_and_fetch_watched_status(checkout_top, watch_status_seq, cx);
    }

    fn detach_consumer_from_checkout(
        &mut self,
        key: &BadgeConsumerKey,
        checkout_top: &Path,
        cx: &mut Context<Self>,
    ) {
        let should_unwatch = if let Some(watch) = self.watches.get_mut(checkout_top) {
            watch.consumers.remove(key);
            watch.consumers.is_empty()
        } else {
            false
        };
        if should_unwatch {
            self.watches.remove(checkout_top);
            let root = checkout_top.to_path_buf();
            let previous = self.watch_chains.remove(&root);
            let client = self.client.clone();
            let root_for_task = root.clone();
            let task = cx.background_spawn(async move {
                if let Some(previous) = previous {
                    previous.await;
                }
                let _ = client.files_unwatch(&root_for_task);
            });
            self.watch_chains.insert(root, task);
        }
    }

    fn subscribe_and_fetch_watched_status(
        &mut self,
        checkout_top: PathBuf,
        status_seq: u64,
        cx: &mut Context<Self>,
    ) {
        let previous = self.watch_chains.remove(&checkout_top);
        let client = self.client.clone();
        let root_for_watch = checkout_top.clone();
        let (status_tx, status_rx) = futures::channel::oneshot::channel();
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
        // Run `files_watch` and its initial `files_watched_status` sequentially
        // on the per-root watch chain (matching `FilesView::sync_watch`), so a
        // later unwatch/rewatch never races ahead of this watch's read.
        let watch_task = cx.background_spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = client
                .files_watch(&root_for_watch)
                .and_then(|()| client.files_watched_status(&root_for_watch));
            let _ = status_tx.send(result.ok());
        });
        self.watch_chains.insert(checkout_top.clone(), watch_task);

        cx.spawn(async move |this, cx| {
            let Ok(status) = status_rx.await else {
                #[cfg(test)]
                if let Some((_, _, done)) = hold_gate {
                    done.store(true, std::sync::atomic::Ordering::Release);
                }
                return;
            };
            #[cfg(test)]
            let done_flag = if let Some((gate, ready, done)) = hold_gate {
                ready.store(true, std::sync::atomic::Ordering::Release);
                let _ = gate.await;
                Some(done)
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.watches.get_mut(&checkout_top) else {
                    return;
                };
                if entry.watch_status_seq != status_seq {
                    return;
                }
                entry.has_status = true;
                let next_count = status.and_then(|s| s.review_count);
                if entry.review_count != next_count {
                    entry.review_count = next_count;
                    let owners = this.owners_for_checkout(&checkout_top);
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
        checkout_top: PathBuf,
        status_seq: u64,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        let root_for_status = checkout_top.clone();
        let status_task =
            cx.background_spawn(async move { client.files_status(&root_for_status).ok() });
        cx.spawn(async move |this, cx| {
            let status = status_task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.watches.get_mut(&checkout_top) else {
                    return;
                };
                if entry.watch_status_seq != status_seq {
                    return;
                }
                entry.has_status = true;
                let next_count = status.and_then(|s| s.review_count);
                if entry.review_count != next_count {
                    entry.review_count = next_count;
                    let owners = this.owners_for_checkout(&checkout_top);
                    Self::notify_owners(owners, cx);
                }
            });
        })
        .detach();
    }

    fn on_files_event(&mut self, event: &FilesEvent, cx: &mut Context<Self>) {
        match event {
            FilesEvent::Status {
                root,
                status,
                initial,
                ..
            } => {
                let norm = runner_core::app_paths::normalize_checkout_path(root);
                if self.watches.contains_key(&norm) {
                    let already_has_status = self
                        .watches
                        .get(&norm)
                        .is_some_and(|entry| entry.has_status);
                    if *initial && already_has_status {
                        return;
                    }
                    // Only non-initial live status events advance `watch_status_seq`:
                    // a delayed `initial: true` event from a previously unwatched
                    // watcher must never supersede a newly subscribed watch's
                    // in-flight `files_watched_status` read.
                    let next_seq = (!*initial).then(|| self.allocate_status_seq());
                    if let Some(entry) = self.watches.get_mut(&norm) {
                        if let Some(seq) = next_seq {
                            entry.watch_status_seq = seq;
                            entry.has_status = true;
                        }
                        let next_count = status.status.review_count;
                        if entry.review_count != next_count {
                            entry.review_count = next_count;
                            let owners = self.owners_for_checkout(&norm);
                            Self::notify_owners(owners, cx);
                        }
                    }
                }
            }
            FilesEvent::Resync { rewatch } => {
                self.resolved_paths.clear();
                let roots: Vec<PathBuf> = self.watches.keys().cloned().collect();
                let mut active = Vec::with_capacity(roots.len());
                for root in roots {
                    let seq = self.allocate_status_seq();
                    if let Some(entry) = self.watches.get_mut(&root) {
                        entry.watch_status_seq = seq;
                        if *rewatch {
                            entry.has_status = false;
                        }
                        active.push((root, seq));
                    }
                }
                for (root, seq) in active {
                    if *rewatch {
                        self.subscribe_and_fetch_watched_status(root, seq, cx);
                    } else {
                        self.refresh_status_without_rewatch(root, seq, cx);
                    }
                }
                self.reresolve_unbound_consumers(cx);
            }
            FilesEvent::RootChanged { .. } => {
                self.resolved_paths
                    .retain(|_, res| !matches!(res, PathResolution::WslStopped));
                self.reresolve_unbound_consumers(cx);
            }
            FilesEvent::Changed(_) | FilesEvent::Viewed(_) => {}
        }
    }

    /// Pure memory lookup for paint: returns the current known review count
    /// (`Some(0)` when clean, `Some(n)` when dirty, `None` when unknown,
    /// non-Git, dormant WSL, or not tracked).
    pub(crate) fn review_count(&self, key: &BadgeConsumerKey) -> Option<usize> {
        let top = self.consumers.get(key)?.checkout_top.as_deref()?;
        self.watches.get(top)?.review_count
    }

    /// Pure memory lookup for paint: returns the normalized Git checkout top
    /// for `key`, if resolved as a Git checkout.
    pub(crate) fn checkout_top(&self, key: &BadgeConsumerKey) -> Option<&Path> {
        self.consumers.get(key)?.checkout_top.as_deref()
    }

    /// Pure memory lookup by checkout top with zero filesystem syscalls during paint.
    pub(crate) fn review_count_for_checkout(&self, checkout_top: &Path) -> Option<usize> {
        let lexical = runner_core::app_paths::normalize_checkout_path_lexical(checkout_top);
        if let Some(entry) = self.watches.get(&lexical) {
            return entry.review_count;
        }
        if let Some(PathResolution::Git(top)) = self.resolved_paths.get(checkout_top) {
            return self.watches.get(top)?.review_count;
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
        match self.resolved_paths.get(&consumer.raw_path)? {
            PathResolution::Git(_) | PathResolution::WslStopped => Some(true),
            PathResolution::NonGit => Some(false),
        }
    }

    #[cfg(test)]
    pub(crate) fn watched_roots(&self) -> Vec<PathBuf> {
        self.watches.keys().cloned().collect()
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
