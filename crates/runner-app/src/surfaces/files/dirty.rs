use gpui::prelude::*;
use gpui::{Context, Entity, EntityId, Subscription};
use runner_core::protocol::files::{FilesRootOutcome, FilesSubject};
use runner_core::protocol::DaemonClient;

use super::identity::{FilesTarget, ResolvedRootIdentity, WatchEventCursor, WatchTargetRoot};
use super::watch::{WatchConnection, WatchOutcome, WatchRegistration, WatchSync};
use super::{hub, FilesEvent, FilesHub};
use crate::surfaces::side_panel::{PanelContext, PanelSubject};

/// Authoritative git-dirty tracker for the side panel's Changes activity-bar
/// indicator (#1403, #1421) when neither `FilesView`, `ChangesView`, nor
/// `UnifiedViewer` currently owns a watch (e.g. a rail-only mission open on
/// Sessions). Acquires a scoped daemon watch + initial status while active,
/// consumes `FilesEvent::Status` updates, and releases both its watch and
/// `FilesHub` subscription as soon as another owner takes over, Changes is
/// disabled, or the panel/workspace hides.
pub(super) struct DirtyTracker {
    client: DaemonClient,
    target: FilesTarget,
    pub(super) active: bool,
    key: Option<(PanelSubject, Option<String>, Option<String>)>,
    pub(super) synced_subject: Option<PanelSubject>,
    pub(super) watch: WatchRegistration,
    watched_wsl_stopped: bool,
    watch_status_seq: u64,
    has_status: bool,
    event_cursor: WatchEventCursor,
    pub(super) dirty: bool,
    pub(super) is_git: Option<bool>,
    availability_key: Option<(PanelSubject, Option<String>, Option<String>)>,
    availability_generation: u64,
    probing_generation: Option<u64>,
    probe_hub: Option<Subscription>,
    owners: Vec<EntityId>,
    generation: u64,
    pub(super) hub: Option<Subscription>,
    #[cfg(test)]
    fail_next_git_probe: bool,
    #[cfg(test)]
    probe_attempts: usize,
    #[cfg(test)]
    probe_failures: usize,
    #[cfg(test)]
    hold_watched_status: bool,
    #[cfg(test)]
    held_watched_status: Vec<(
        futures::channel::oneshot::Sender<()>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    )>,
    #[cfg(test)]
    pub(super) delivered_fresh_status: Option<bool>,
    #[cfg(test)]
    hold_fresh_status: bool,
    #[cfg(test)]
    held_fresh_status: Vec<(
        futures::channel::oneshot::Sender<()>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    )>,
}

impl DirtyTracker {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let (client, connection_pin) = {
            let store = crate::app_store::global_app_store(cx).read(cx);
            (store.client.clone(), store.watch_connection_pin())
        };
        let watch = WatchRegistration::new(
            WatchConnection::new(client.clone(), connection_pin),
            cx.background_executor().clone(),
        );
        cx.on_release(|this: &mut Self, _| {
            this.watch.release();
        })
        .detach();
        Self {
            client,
            target: FilesTarget::Local,
            active: false,
            key: None,
            synced_subject: None,
            watch,
            watched_wsl_stopped: false,
            watch_status_seq: 0,
            has_status: false,
            event_cursor: WatchEventCursor::default(),
            dirty: false,
            is_git: None,
            availability_key: None,
            availability_generation: 0,
            probing_generation: None,
            probe_hub: None,
            owners: Vec::new(),
            generation: 0,
            hub: None,
            #[cfg(test)]
            fail_next_git_probe: false,
            #[cfg(test)]
            probe_attempts: 0,
            #[cfg(test)]
            probe_failures: 0,
            #[cfg(test)]
            hold_watched_status: false,
            #[cfg(test)]
            held_watched_status: Vec::new(),
            #[cfg(test)]
            delivered_fresh_status: None,
            #[cfg(test)]
            hold_fresh_status: false,
            #[cfg(test)]
            held_fresh_status: Vec::new(),
        }
    }

    fn key_for(context: &PanelContext) -> (PanelSubject, Option<String>, Option<String>) {
        (
            context.subject.clone(),
            context.cwd.clone(),
            context.project.clone(),
        )
    }

    fn register_owner(&mut self, owner: Option<EntityId>) {
        if let Some(owner) = owner
            && !self.owners.contains(&owner)
        {
            self.owners.push(owner);
        }
    }

    fn ensure_probe_hub(&mut self, cx: &mut Context<Self>) {
        if self.probe_hub.is_none() {
            let hub = hub(&self.client, cx);
            self.probe_hub = Some(cx.subscribe(&hub, |this, _: Entity<FilesHub>, event, cx| {
                this.on_probe_event(event, cx);
            }));
        }
    }

    fn notify_owner(&self, cx: &mut Context<Self>) {
        for &owner in &self.owners {
            cx.defer(move |cx| cx.notify(owner));
        }
    }

    fn unwatch(&mut self) {
        self.watched_wsl_stopped = false;
        self.watch_status_seq += 1;
        self.has_status = false;
        self.event_cursor.reset();
        self.watch.set_desired(None);
    }

    pub(super) fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.active = false;
        self.hub = None;
        self.key = None;
        self.generation += 1;
        if self.availability_key.is_some() {
            self.ensure_probe_hub(cx);
        }
        self.unwatch();
    }

    pub(super) fn release(&mut self, _cx: &mut Context<Self>) {
        self.active = false;
        self.hub = None;
        self.key = None;
        self.generation += 1;
        self.watched_wsl_stopped = false;
        self.watch_status_seq += 1;
        self.has_status = false;
        self.event_cursor.reset();
        self.watch.release();
        self.probe_hub = None;
        self.availability_key = None;
        self.synced_subject = None;
        self.is_git = None;
        self.probing_generation = None;
        self.availability_generation += 1;
        self.owners.clear();
    }

    pub(super) fn availability_is_git_for(&self, context: &PanelContext) -> Option<bool> {
        let key = Self::key_for(context);
        (self.availability_key.as_ref() == Some(&key))
            .then_some(self.is_git)
            .flatten()
    }

    pub(super) fn begin_action_probe(
        &mut self,
        context: &PanelContext,
        owner: Option<EntityId>,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.register_owner(owner);
        self.ensure_probe_hub(cx);
        let next_key = Self::key_for(context);
        if self.availability_key.as_ref() != Some(&next_key) {
            self.availability_key = Some(next_key);
            self.is_git = None;
            self.availability_generation += 1;
        }
        self.probing_generation = Some(self.availability_generation);
        self.availability_generation
    }

    pub(super) fn record_action_probe_if_current(
        &mut self,
        context: &PanelContext,
        probe_generation: u64,
        is_git: Option<bool>,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = Self::key_for(context);
        if self.availability_generation != probe_generation
            || self.availability_key.as_ref() != Some(&key)
        {
            return false;
        }
        if self.probing_generation == Some(probe_generation) {
            self.probing_generation = None;
        }
        if let Some(is_git) = is_git {
            if self.is_git != Some(is_git) {
                self.is_git = Some(is_git);
                self.notify_owner(cx);
            }
        }
        true
    }

    pub(super) fn probe_git(
        &mut self,
        context: &PanelContext,
        owner: Option<EntityId>,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        self.register_owner(owner);
        if context.remote {
            return Some(true);
        }
        self.ensure_probe_hub(cx);
        let next_key = Self::key_for(context);
        if self.availability_key.as_ref() == Some(&next_key) {
            if let Some(is_git) = self.is_git {
                return Some(is_git);
            }
            if !self.active && self.probing_generation != Some(self.availability_generation) {
                self.start_git_probe(context.subject.clone(), cx);
            }
            return None;
        }
        self.availability_key = Some(next_key);
        self.is_git = None;
        self.probing_generation = None;
        self.availability_generation += 1;
        self.start_git_probe(context.subject.clone(), cx);
        None
    }

    #[cfg(test)]
    pub(super) fn fail_next_git_probe(&mut self) {
        self.fail_next_git_probe = true;
    }

    #[cfg(test)]
    pub(super) fn probe_in_flight(&self) -> bool {
        self.probing_generation == Some(self.availability_generation)
    }

    #[cfg(test)]
    pub(super) fn probe_stats(&self) -> (usize, usize) {
        (self.probe_attempts, self.probe_failures)
    }

    #[cfg(test)]
    pub(super) fn set_hold_watched_status(&mut self, hold: bool) {
        self.hold_watched_status = hold;
    }

    #[cfg(test)]
    pub(super) fn held_watched_status_ready_len(&self) -> usize {
        self.held_watched_status
            .iter()
            .filter(|(_, ready)| ready.load(std::sync::atomic::Ordering::Acquire))
            .count()
    }

    #[cfg(test)]
    pub(super) fn release_held_watched_status(&mut self) -> usize {
        let mut released = 0;
        for (tx, _) in self.held_watched_status.drain(..) {
            let _ = tx.send(());
            released += 1;
        }
        released
    }

    #[cfg(test)]
    pub(super) fn set_hold_fresh_status(&mut self, hold: bool) {
        self.hold_fresh_status = hold;
    }

    #[cfg(test)]
    pub(super) fn held_fresh_status_ready_len(&self) -> usize {
        self.held_fresh_status
            .iter()
            .filter(|(_, ready)| ready.load(std::sync::atomic::Ordering::Acquire))
            .count()
    }

    #[cfg(test)]
    pub(super) fn release_held_fresh_status(&mut self) -> usize {
        let mut released = 0;
        for (tx, _) in self.held_fresh_status.drain(..) {
            let _ = tx.send(());
            released += 1;
        }
        released
    }

    fn start_git_probe(&mut self, subject: PanelSubject, cx: &mut Context<Self>) {
        let generation = self.availability_generation;
        self.probing_generation = Some(generation);
        #[cfg(test)]
        {
            self.probe_attempts += 1;
        }
        #[cfg(test)]
        let force_fail = std::mem::take(&mut self.fail_next_git_probe);
        let client = self.client.clone();
        let files_subject = match subject {
            PanelSubject::Session(id) => FilesSubject::Session(id),
            PanelSubject::Mission(id) => FilesSubject::Mission(id),
            PanelSubject::PeerPane { .. } => return,
        };
        let work = cx.background_spawn(async move {
            #[cfg(test)]
            if force_fail {
                return None;
            }
            let outcome = client.files_root(&files_subject).ok()?;
            Some(match outcome {
                FilesRootOutcome::Root(root) => root.git.is_some(),
                FilesRootOutcome::WslStopped { .. } => true,
                _ => false,
            })
        });
        cx.spawn(async move |this, cx| {
            let is_git = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.availability_generation != generation {
                    return;
                }
                if this.probing_generation == Some(generation) {
                    this.probing_generation = None;
                }
                #[cfg(test)]
                if is_git.is_none() {
                    this.probe_failures += 1;
                }
                if let Some(is_git) = is_git
                    && this.is_git != Some(is_git)
                {
                    this.is_git = Some(is_git);
                    this.notify_owner(cx);
                }
            });
        })
        .detach();
    }

    fn on_probe_event(&mut self, event: &FilesEvent, cx: &mut Context<Self>) {
        match event {
            FilesEvent::RootChanged {
                target, subject, ..
            } => {
                if target != &self.target {
                    return;
                }
                if self
                    .availability_key
                    .as_ref()
                    .is_some_and(|(s, _, _)| s == subject)
                {
                    let had_value = self.is_git.take().is_some();
                    self.synced_subject = None;
                    self.probing_generation = None;
                    self.availability_generation += 1;
                    if had_value {
                        self.notify_owner(cx);
                    }
                    if !self.active {
                        self.start_git_probe(subject.clone(), cx);
                    }
                }
            }
            FilesEvent::Resync { target, .. } => {
                if target != &self.target {
                    return;
                }
                if let Some((subject, _, _)) = self.availability_key.clone() {
                    let had_value = self.is_git.take().is_some();
                    self.synced_subject = None;
                    self.probing_generation = None;
                    self.availability_generation += 1;
                    if had_value {
                        self.notify_owner(cx);
                    }
                    if !self.active {
                        self.start_git_probe(subject, cx);
                    }
                }
            }
            FilesEvent::Status { .. } | FilesEvent::Changed { .. } | FilesEvent::Viewed { .. } => {}
        }
    }

    pub(super) fn sync(
        &mut self,
        context: &PanelContext,
        owner: Option<EntityId>,
        external_watch_owner: bool,
        active_dirty: Option<bool>,
        active_git: Option<bool>,
        cx: &mut Context<Self>,
    ) -> (bool, Option<bool>) {
        self.register_owner(owner);
        if context.remote {
            self.deactivate(cx);
            self.availability_key = None;
            self.synced_subject = None;
            self.dirty = false;
            self.is_git = Some(true);
            self.probing_generation = None;
            self.availability_generation += 1;
            return (false, Some(true));
        }
        let next_key = Self::key_for(context);
        let key_changed = self.availability_key.as_ref() != Some(&next_key);
        let subject_changed = self.synced_subject.as_ref() != Some(&context.subject);
        if key_changed {
            self.availability_key = Some(next_key.clone());
            self.probing_generation = None;
            self.availability_generation += 1;
        }
        if external_watch_owner {
            self.deactivate(cx);
            self.synced_subject = Some(context.subject.clone());
            if let Some(git) = active_git {
                if self.is_git != Some(git) {
                    self.is_git = Some(git);
                    self.availability_generation += 1;
                }
            } else if subject_changed || key_changed {
                self.is_git = None;
                self.availability_generation += 1;
            }
            if self.is_git == Some(false) {
                self.dirty = false;
            } else if let Some(dirty) = active_dirty {
                self.dirty = dirty;
            } else if subject_changed {
                self.dirty = false;
            }
            return (self.dirty, self.is_git);
        }

        self.active = true;
        if self.hub.is_none() {
            let hub = hub(&self.client, cx);
            self.hub = Some(cx.subscribe(&hub, |this, _: Entity<FilesHub>, event, cx| {
                this.on_event(event, cx);
            }));
        }
        if self.key.as_ref() != Some(&next_key) {
            self.key = Some(next_key);
            self.synced_subject = Some(context.subject.clone());
            if subject_changed || key_changed {
                self.dirty = false;
                self.is_git = None;
            }
            self.generation += 1;
            self.start_watch(context.subject.clone(), false, cx);
        }
        (self.dirty, self.is_git)
    }

    fn start_watch(
        &mut self,
        subject: PanelSubject,
        force_fresh_status: bool,
        cx: &mut Context<Self>,
    ) {
        let generation = self.generation;
        let client = self.client.clone();
        let target = self.target.clone();
        let files_subject = match subject {
            PanelSubject::Session(id) => FilesSubject::Session(id),
            PanelSubject::Mission(id) => FilesSubject::Mission(id),
            PanelSubject::PeerPane { .. } => return,
        };
        let work = cx.background_spawn(async move {
            let outcome = client.files_root(&files_subject).ok()?;
            let identity = ResolvedRootIdentity::from_outcome_off_thread(target, &outcome);
            match (&outcome, identity) {
                (FilesRootOutcome::Root(root), Some(id)) if root.git.is_some() => {
                    Some(Some((id.watch_target(), false)))
                }
                (FilesRootOutcome::WslStopped { .. }, Some(id)) => {
                    Some(Some((id.watch_target(), true)))
                }
                _ => Some(None),
            }
        });
        cx.spawn(async move |this, cx| {
            let Some(root) = work.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if !this.active || this.generation != generation {
                    return;
                }
                this.set_watched_root(root, generation, force_fresh_status, cx);
            });
        })
        .detach();
    }

    fn set_watched_root(
        &mut self,
        root: Option<(WatchTargetRoot, bool)>,
        generation: u64,
        force_fresh_status: bool,
        cx: &mut Context<Self>,
    ) {
        let next_is_git = Some(root.is_some());
        let git_changed = self.is_git != next_is_git;
        self.is_git = next_is_git;
        let was_wsl_stopped = self.watched_wsl_stopped;
        let next_key = root.as_ref().map(|(target_root, _)| &target_root.key);
        let same_watched = self.watch.desired_matches_key(next_key);
        if !same_watched {
            self.unwatch();
        }
        let Some((target_root, is_wsl_stopped)) = root else {
            let dirty_changed = std::mem::replace(&mut self.dirty, false);
            if dirty_changed || git_changed {
                self.notify_owner(cx);
            }
            return;
        };
        if same_watched && was_wsl_stopped != is_wsl_stopped {
            self.watch.clear_failed();
        }
        self.watched_wsl_stopped = is_wsl_stopped;
        let sync = self.watch.set_desired(Some(target_root));
        if is_wsl_stopped {
            let dirty_changed = std::mem::replace(&mut self.dirty, false);
            if dirty_changed || git_changed {
                self.notify_owner(cx);
            }
            return;
        }
        if git_changed {
            self.notify_owner(cx);
        }
        let use_watched_status = !force_fresh_status;
        self.watch_status_seq += 1;
        let status_seq = self.watch_status_seq;
        #[cfg(test)]
        let mut hold_gate = if use_watched_status && self.hold_watched_status {
            let (tx, rx) = futures::channel::oneshot::channel();
            let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.held_watched_status
                .push((tx, std::sync::Arc::clone(&ready)));
            Some((rx, ready, false))
        } else if !use_watched_status && self.hold_fresh_status {
            let (tx, rx) = futures::channel::oneshot::channel();
            let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.held_fresh_status
                .push((tx, std::sync::Arc::clone(&ready)));
            Some((rx, ready, true))
        } else {
            None
        };
        let fallback_client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let target = match sync {
                WatchSync::Confirmed {
                    target_root,
                    client,
                } => Some((target_root.path, client)),
                WatchSync::Pending(ready) => match ready.await {
                    Ok(WatchOutcome::Acquired {
                        target_root,
                        client,
                    }) => Some((target_root.path, client)),
                    Ok(WatchOutcome::Failed { target_root, .. }) if force_fresh_status => {
                        Some((target_root.path, fallback_client))
                    }
                    _ => None,
                },
                WatchSync::Failed { target_root } if force_fresh_status => {
                    Some((target_root.path, fallback_client))
                }
                _ => None,
            };
            let Some((root, client)) = target else {
                return;
            };
            let status_task = cx.background_spawn(async move {
                let result = if use_watched_status {
                    client.files_watched_status(&root)
                } else {
                    client.files_status(&root)
                };
                result.ok().map(|status| status.changed > 0)
            });
            let Some(dirty) = status_task.await else {
                return;
            };
            #[cfg(test)]
            if let Some((rx, ready, _)) = &mut hold_gate {
                ready.store(true, std::sync::atomic::Ordering::Release);
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                #[cfg(test)]
                if matches!(hold_gate, Some((_, _, true))) {
                    this.delivered_fresh_status = Some(dirty);
                }
                if !this.active || this.generation != generation {
                    return;
                }
                if this.watch_status_seq != status_seq {
                    return;
                }
                this.watch_status_seq += 1;
                this.has_status = true;
                if this.dirty != dirty {
                    this.dirty = dirty;
                    this.notify_owner(cx);
                }
            });
        })
        .detach();
    }

    fn on_event(&mut self, event: &FilesEvent, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        match event {
            FilesEvent::Status {
                target,
                root_key,
                status,
                watch_id,
                flush_seq,
                initial,
                ..
            } => {
                if target == &self.target && self.watch.desired_matches_key(Some(root_key)) {
                    if self.watched_wsl_stopped {
                        if let Some((subject, _, _)) = self.key.clone() {
                            self.generation += 1;
                            self.start_watch(subject, false, cx);
                        }
                        return;
                    }
                    if !self.event_cursor.accept_status(
                        *watch_id,
                        *flush_seq,
                        *initial,
                        self.has_status,
                    ) {
                        return;
                    }
                    if !*initial {
                        self.watch_status_seq += 1;
                        self.has_status = true;
                    }
                    let dirty = status.status.changed > 0;
                    if self.dirty != dirty {
                        self.dirty = dirty;
                        self.notify_owner(cx);
                    }
                }
            }
            FilesEvent::Changed {
                target,
                root_key,
                changed,
            } => {
                if target == &self.target && self.watch.desired_matches_key(Some(root_key)) {
                    if !self
                        .event_cursor
                        .accept_changed(changed.watch_id, changed.flush_seq)
                    {
                        return;
                    }
                    let is_wsl_root = target.is_local()
                        && runner_core::wsl_paths::parse_wsl_unc(&changed.root.to_string_lossy())
                            .is_some();
                    if self.watched_wsl_stopped
                        || changed.root_missing
                        || (is_wsl_root && changed.paths.is_empty())
                    {
                        if let Some((subject, _, _)) = self.key.clone() {
                            self.generation += 1;
                            self.start_watch(subject, false, cx);
                        }
                    }
                }
            }
            FilesEvent::RootChanged {
                target, subject, ..
            } => {
                if target == &self.target && self.key.as_ref().is_some_and(|(s, _, _)| s == subject)
                {
                    self.generation += 1;
                    self.start_watch(subject.clone(), false, cx);
                }
            }
            FilesEvent::Resync { target, rewatch } => {
                if target != &self.target {
                    return;
                }
                if let Some((subject, _, _)) = self.key.clone() {
                    if *rewatch {
                        self.watched_wsl_stopped = false;
                        self.watch_status_seq += 1;
                        self.has_status = false;
                        self.event_cursor.reset();
                        self.watch.note_reconnect_without_rewatch();
                    }
                    self.generation += 1;
                    self.start_watch(subject, !*rewatch, cx);
                }
            }
            FilesEvent::Viewed { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::files::tree::PreparedStatus;
    use crate::surfaces::side_panel::PanelSurface;
    use runner_core::protocol::files::{FilesChanged, GitStatus};

    #[test]
    fn dirty_tracker_root_switch_and_events_perform_zero_fs_syscalls_on_native_roots() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let root_a = dir_a.path().to_path_buf();
        let root_b = dir_b.path().to_path_buf();
        let target_a = WatchTargetRoot::local(&root_a, None);
        let target_b = WatchTargetRoot::local(&root_b, None);

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, dir_a.path());
        cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));

        let tracker = cx.new(DirtyTracker::new);
        tracker.update(&mut cx, |tracker, cx| {
            tracker.active = true;
            tracker.watch.seed_desired_for_test(target_a.clone());

            runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
                // Status event for a different native root must compare purely lexically.
                tracker.on_event(
                    &FilesEvent::local_status(
                        root_b.clone(),
                        PreparedStatus::new(GitStatus {
                            changed: 3,
                            ..Default::default()
                        }),
                        0,
                        None,
                        false,
                    ),
                    cx,
                );
                assert!(!tracker.dirty);

                // Status event for a non-local target with the exact same path must be ignored.
                tracker.on_event(
                    &FilesEvent::opaque_status(
                        FilesTarget::remote("peer-b"),
                        root_a.clone(),
                        PreparedStatus::new(GitStatus {
                            changed: 5,
                            ..Default::default()
                        }),
                        0,
                        None,
                        false,
                    ),
                    cx,
                );
                assert!(!tracker.dirty);

                // Status event for the watched native root updates dirty without touching disk.
                tracker.on_event(
                    &FilesEvent::local_status(
                        root_a.clone(),
                        PreparedStatus::new(GitStatus {
                            changed: 2,
                            ..Default::default()
                        }),
                        0,
                        None,
                        false,
                    ),
                    cx,
                );
                assert!(tracker.dirty);

                // Changed event for another native root must also perform zero disk calls.
                tracker.on_event(
                    &FilesEvent::local_changed(FilesChanged {
                        root: root_b.clone(),
                        folders: vec![],
                        paths: vec![],
                        root_missing: false,
                        watch_id: 0,
                        flush_seq: None,
                    }),
                    cx,
                );

                // Switching the watched root between two native roots must not touch disk on GPUI thread.
                tracker.set_watched_root(Some((target_b.clone(), false)), 0, false, cx);
            });
            assert_eq!(
                tracker.watch.desired_path().as_deref(),
                Some(root_b.as_path())
            );
        });
    }

    #[test]
    fn dirty_tracker_delayed_watched_status_baseline_never_overwrites_newer_status_or_resync() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(&repo)
                .args(["-c", "user.name=Test", "-c", "user.email=t@example.com"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
        };
        run_git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        run_git(&["add", "-A"]);
        run_git(&["commit", "-q", "-m", "init"]);

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, dir.path());
        let repo_sql = repo.to_string_lossy().replace('\'', "''");
        store.update(&mut cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute_batch(&format!(
                    "INSERT INTO projects (id, name, cwd, position, created_at)
                     VALUES ('p', 'p', '{repo_sql}', 0, '2026-12-24T00:00:00Z');
                     INSERT INTO sessions (id, status, agent_runtime, agent_command, cwd, project_id)
                     VALUES ('s', 'stopped', 'shell', 'shell', '{repo_sql}', 'p');"
                ))
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));

        let ctx = PanelContext {
            subject: PanelSubject::Session("s".into()),
            surface: PanelSurface::Chat,
            cwd: None,
            project: Some("p".into()),
            remote: false,
            following: None,
            peer_root: None,
        };
        let tracker = cx.new(DirtyTracker::new);

        // Part A: hold baseline `files_watched_status` (clean -> dirty=false), deliver newer
        // Status event (dirty=true), then release baseline -> dirty MUST remain true.
        tracker.update(&mut cx, |t, cx| {
            t.set_hold_watched_status(true);
            t.sync(&ctx, None, false, None, None, cx);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while tracker.read_with(&cx, |t, _| {
            t.held_watched_status_ready_len() == 0 || !t.watch.is_idle()
        }) {
            cx.run_until_parked();
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for DirtyTracker baseline watch status"
            );
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let confirmed = tracker
            .read_with(&cx, |t, _| t.watch.confirmed_root())
            .expect("confirmed watched root set");
        let watched = WatchTargetRoot::local(&confirmed, Some(&confirmed));
        // Stop the real watcher and drain any initial FILES_STATUS_EVENT already queued
        // in FilesHub before injecting our synthetic newer Status event.
        store.read_with(&cx, |store, _| store.test_core.files.client_gone(0));
        cx.run_until_parked();
        tracker.update(&mut cx, |t, cx| {
            t.on_event(
                &FilesEvent::local_status(
                    watched.path.clone(),
                    PreparedStatus::new(GitStatus {
                        changed: 2,
                        ..Default::default()
                    }),
                    1,
                    None,
                    false,
                ),
                cx,
            );
            assert!(t.dirty);
            t.set_hold_watched_status(false);
            assert_eq!(t.release_held_watched_status(), 1);
        });
        cx.run_until_parked();
        assert!(
            tracker.read_with(&cx, |t, _| t.dirty),
            "late baseline watched_status must not overwrite newer Status event"
        );

        // Part B: hold a fresh clean baseline, dirty the repo on disk, trigger Resync { rewatch: false }
        // (which runs fresh `files_status` -> dirty=true), then release old baseline -> stays true.
        tracker.update(&mut cx, |t, cx| {
            t.dirty = false;
            t.set_hold_watched_status(true);
            let generation = t.generation;
            t.set_watched_root(Some((watched.clone(), false)), generation, false, cx);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while tracker.read_with(&cx, |t, _| {
            t.held_watched_status_ready_len() == 0 || !t.watch.is_idle()
        }) {
            cx.run_until_parked();
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for second DirtyTracker baseline"
            );
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        std::fs::write(repo.join("a.txt"), "a\nmodified for resync\n").unwrap();
        tracker.update(&mut cx, |t, cx| {
            t.on_event(&FilesEvent::local_resync(false), cx);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !tracker.read_with(&cx, |t, _| t.dirty) {
            cx.run_until_parked();
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for Resync files_status to mark dirty"
            );
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        tracker.update(&mut cx, |t, _| {
            t.set_hold_watched_status(false);
            assert_eq!(t.release_held_watched_status(), 1);
        });
        cx.run_until_parked();
        assert!(
            tracker.read_with(&cx, |t, _| t.dirty),
            "late baseline watched_status must not overwrite newer Resync files_status"
        );
    }
}
