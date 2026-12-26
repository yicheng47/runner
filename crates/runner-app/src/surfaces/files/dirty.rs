use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{Context, Entity, EntityId, Subscription, Task};
use runner_core::protocol::files::{FilesRootOutcome, FilesSubject};
use runner_core::protocol::DaemonClient;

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
    pub(super) active: bool,
    key: Option<(PanelSubject, Option<String>, Option<String>)>,
    pub(super) synced_subject: Option<PanelSubject>,
    pub(super) watched: Option<PathBuf>,
    watched_wsl_stopped: bool,
    watch_chain: Option<Task<()>>,
    watch_status_seq: u64,
    has_status: bool,
    dirty: bool,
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
}

impl DirtyTracker {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let client = crate::app_store::global_app_store(cx)
            .read(cx)
            .client
            .clone();
        Self {
            client,
            active: false,
            key: None,
            synced_subject: None,
            watched: None,
            watched_wsl_stopped: false,
            watch_chain: None,
            watch_status_seq: 0,
            has_status: false,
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

    fn chain_watch(
        &mut self,
        cx: &mut Context<Self>,
        call: impl FnOnce(&DaemonClient) + Send + 'static,
    ) {
        let previous = self.watch_chain.take();
        let client = self.client.clone();
        self.watch_chain = Some(cx.background_spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            call(&client);
        }));
    }

    fn unwatch(&mut self, cx: &mut Context<Self>) {
        self.watched_wsl_stopped = false;
        self.watch_status_seq += 1;
        self.has_status = false;
        if let Some(root) = self.watched.take() {
            self.chain_watch(cx, move |client| {
                let _ = client.files_unwatch(&root);
            });
        }
    }

    pub(super) fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.active = false;
        self.hub = None;
        self.key = None;
        self.generation += 1;
        if self.availability_key.is_some() {
            self.ensure_probe_hub(cx);
        }
        self.unwatch(cx);
    }

    pub(super) fn release(&mut self, cx: &mut Context<Self>) {
        self.active = false;
        self.hub = None;
        self.key = None;
        self.generation += 1;
        self.unwatch(cx);
        self.probe_hub = None;
        self.availability_key = None;
        self.synced_subject = None;
        self.is_git = None;
        self.probing_generation = None;
        self.availability_generation += 1;
        self.owners.clear();
        if let Some(task) = self.watch_chain.take() {
            task.detach();
        }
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
            FilesEvent::RootChanged { subject, .. } => {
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
            FilesEvent::Resync { .. } => {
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
            FilesEvent::Status { .. } | FilesEvent::Changed(_) | FilesEvent::Viewed(_) => {}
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
        let files_subject = match subject {
            PanelSubject::Session(id) => FilesSubject::Session(id),
            PanelSubject::Mission(id) => FilesSubject::Mission(id),
            PanelSubject::PeerPane { .. } => return,
        };
        let work = cx.background_spawn(async move {
            let outcome = client.files_root(&files_subject).ok()?;
            match outcome {
                FilesRootOutcome::Root(root) if root.git.is_some() => {
                    Some(Some((root.path, false)))
                }
                FilesRootOutcome::WslStopped { path, .. } => Some(Some((path, true))),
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
        root: Option<(PathBuf, bool)>,
        generation: u64,
        force_fresh_status: bool,
        cx: &mut Context<Self>,
    ) {
        let next_is_git = Some(root.is_some());
        let git_changed = self.is_git != next_is_git;
        self.is_git = next_is_git;
        let same_watched = match (self.watched.as_deref(), root.as_ref()) {
            (Some(a), Some((b, _))) => runner_core::app_paths::same_normalized_checkout_path(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_watched {
            self.unwatch(cx);
        }
        let Some((root, is_wsl_stopped)) = root else {
            let dirty_changed = std::mem::replace(&mut self.dirty, false);
            if dirty_changed || git_changed {
                self.notify_owner(cx);
            }
            return;
        };
        self.watched_wsl_stopped = is_wsl_stopped;
        let need_watch = !same_watched;
        if need_watch {
            self.watched = Some(root.clone());
        }
        if is_wsl_stopped {
            let dirty_changed = std::mem::replace(&mut self.dirty, false);
            if need_watch {
                self.chain_watch(cx, move |client| {
                    let _ = client.files_watch(&root);
                });
            }
            if dirty_changed || git_changed {
                self.notify_owner(cx);
            }
            return;
        }
        if git_changed {
            self.notify_owner(cx);
        }
        let use_watched_status = !force_fresh_status;
        let baseline_seq = if use_watched_status {
            self.watch_status_seq += 1;
            Some(self.watch_status_seq)
        } else {
            None
        };
        #[cfg(test)]
        let hold_gate = (use_watched_status && self.hold_watched_status).then(|| {
            let (tx, rx) = futures::channel::oneshot::channel();
            let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.held_watched_status
                .push((tx, std::sync::Arc::clone(&ready)));
            (rx, ready)
        });
        let (status_tx, status_rx) = futures::channel::oneshot::channel();
        self.chain_watch(cx, move |client| {
            let result = if need_watch {
                client.files_watch(&root).and_then(|()| {
                    if use_watched_status {
                        client.files_watched_status(&root)
                    } else {
                        client.files_status(&root)
                    }
                })
            } else if use_watched_status {
                client.files_watched_status(&root)
            } else {
                client.files_status(&root)
            };
            let _ = status_tx.send(result.ok().map(|status| status.changed > 0));
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(dirty)) = status_rx.await else {
                return;
            };
            #[cfg(test)]
            if let Some((rx, ready)) = hold_gate {
                ready.store(true, std::sync::atomic::Ordering::Release);
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                if !this.active || this.generation != generation {
                    return;
                }
                if let Some(expected_seq) = baseline_seq
                    && this.watch_status_seq != expected_seq
                {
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
                root,
                status,
                initial,
                ..
            } => {
                if self
                    .watched
                    .as_deref()
                    .is_some_and(|w| runner_core::app_paths::same_normalized_checkout_path(w, root))
                {
                    if self.watched_wsl_stopped {
                        if let Some((subject, _, _)) = self.key.clone() {
                            self.generation += 1;
                            self.start_watch(subject, false, cx);
                        }
                        return;
                    }
                    if *initial && self.has_status {
                        return;
                    }
                    self.watch_status_seq += 1;
                    self.has_status = true;
                    let dirty = status.status.changed > 0;
                    if self.dirty != dirty {
                        self.dirty = dirty;
                        self.notify_owner(cx);
                    }
                }
            }
            FilesEvent::Changed(changed) => {
                if self.watched.as_deref().is_some_and(|w| {
                    runner_core::app_paths::same_normalized_checkout_path(w, &changed.root)
                }) {
                    let is_wsl_root =
                        runner_core::wsl_paths::parse_wsl_unc(&changed.root.to_string_lossy())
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
            FilesEvent::RootChanged { subject, .. } => {
                if self.key.as_ref().is_some_and(|(s, _, _)| s == subject) {
                    self.generation += 1;
                    self.start_watch(subject.clone(), false, cx);
                }
            }
            FilesEvent::Resync { rewatch } => {
                if let Some((subject, _, _)) = self.key.clone() {
                    if *rewatch {
                        self.watched = None;
                        self.watched_wsl_stopped = false;
                        self.watch_status_seq += 1;
                        self.has_status = false;
                    }
                    self.generation += 1;
                    self.start_watch(subject, !*rewatch, cx);
                }
            }
            FilesEvent::Viewed(_) => {}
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

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, dir_a.path());
        cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));

        let tracker = cx.new(DirtyTracker::new);
        tracker.update(&mut cx, |tracker, cx| {
            tracker.active = true;
            tracker.watched = Some(root_a.clone());

            runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
                // Status event for a different native root must compare purely lexically.
                tracker.on_event(
                    &FilesEvent::Status {
                        root: root_b.clone(),
                        status: PreparedStatus::new(GitStatus {
                            changed: 3,
                            ..Default::default()
                        }),
                        watch_id: 0,
                        flush_seq: None,
                        initial: false,
                    },
                    cx,
                );
                assert!(!tracker.dirty);

                // Status event for the watched native root updates dirty without touching disk.
                tracker.on_event(
                    &FilesEvent::Status {
                        root: root_a.clone(),
                        status: PreparedStatus::new(GitStatus {
                            changed: 2,
                            ..Default::default()
                        }),
                        watch_id: 0,
                        flush_seq: None,
                        initial: false,
                    },
                    cx,
                );
                assert!(tracker.dirty);

                // Changed event for another native root must also perform zero disk calls.
                tracker.on_event(
                    &FilesEvent::Changed(FilesChanged {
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
                tracker.set_watched_root(Some((root_b.clone(), false)), 0, false, cx);
            });
            assert_eq!(tracker.watched.as_deref(), Some(root_b.as_path()));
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
        while tracker.read_with(&cx, |t, _| t.held_watched_status_ready_len() == 0) {
            cx.run_until_parked();
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for DirtyTracker baseline watch status"
            );
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let watched = tracker
            .read_with(&cx, |t, _| t.watched.clone())
            .expect("watched root set");
        // Stop the real watcher and drain any initial FILES_STATUS_EVENT already queued
        // in FilesHub before injecting our synthetic newer Status event.
        store.read_with(&cx, |store, _| store.test_core.files.client_gone(0));
        cx.run_until_parked();
        tracker.update(&mut cx, |t, cx| {
            t.on_event(
                &FilesEvent::Status {
                    root: watched.clone(),
                    status: PreparedStatus::new(GitStatus {
                        changed: 2,
                        ..Default::default()
                    }),
                    watch_id: 1,
                    flush_seq: None,
                    initial: false,
                },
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
        while tracker.read_with(&cx, |t, _| t.held_watched_status_ready_len() == 0) {
            cx.run_until_parked();
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for second DirtyTracker baseline"
            );
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        std::fs::write(repo.join("a.txt"), "a\nmodified for resync\n").unwrap();
        tracker.update(&mut cx, |t, cx| {
            t.on_event(&FilesEvent::Resync { rewatch: false }, cx);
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
