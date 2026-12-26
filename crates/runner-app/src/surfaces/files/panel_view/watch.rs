//! Watch lifetime, daemon file events and git-status updates.

use super::*;
use crate::surfaces::files::watch::{WatchOutcome, WatchSync};

impl FilesView {
    pub(crate) fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.set_shown_keeping_finder(shown, false, cx);
    }

    pub(crate) fn set_shown_keeping_finder(
        &mut self,
        shown: bool,
        keep_finder: bool,
        cx: &mut Context<Self>,
    ) {
        if self.shown == shown {
            if !shown && !keep_finder {
                self.finder = None;
            }
            return;
        }
        self.shown = shown;
        if !shown {
            self.picker = None;
            if !keep_finder {
                self.finder = None;
            }
            self.menu = None;
            self.status_stale = true;
        } else if matches!(self.body, Body::WslStopped { waking: false, .. }) {
            // Re-resolve when re-showing a previously stopped WSL2 view so an
            // external wake that occurred while hidden does not leave it stuck.
            self.resolve(cx);
        }
        self.sync_watch(cx);
    }

    pub(super) fn watched_root_changed(&mut self, cx: &mut Context<Self>) {
        let wanted_key = self.watch_key();
        if !self.watch.desired_matches_key(wanted_key.as_ref()) {
            self.unwatch();
        }
        self.sync_watch(cx);
    }

    fn unwatch(&mut self) {
        self.watched_wsl_stopped = false;
        self.watch_status_seq += 1;
        self.watch_status_in_flight = None;
        self.event_cursor.reset();
        self.watch.set_desired(None);
    }

    /// Watches the root while the view is shown, and reads its watch-backed
    /// status once watching, since a root someone else already watches emits no
    /// new initial status event.
    pub(super) fn sync_watch(&mut self, cx: &mut Context<Self>) {
        let wanted = self.shown.then(|| self.watch_target()).flatten();
        let wanted_key = wanted.as_ref().map(|target_root| &target_root.key);
        let is_wsl_stopped = matches!(self.body, Body::WslStopped { .. });
        if self.watch.desired_matches_key(wanted_key)
            && self.watched_wsl_stopped == is_wsl_stopped
            && !self.watch.needs_reconcile()
        {
            return;
        }
        let was_wsl_stopped = self.watched_wsl_stopped;
        if !self.watch.desired_matches_key(wanted_key) {
            self.unwatch();
        }
        let Some(target_root) = wanted else {
            self.watched_wsl_stopped = false;
            return;
        };
        if was_wsl_stopped != is_wsl_stopped {
            self.watch.clear_failed();
        }
        self.watched_wsl_stopped = is_wsl_stopped;
        if !is_wsl_stopped {
            // Changes made while unwatched never arrived, so list loaded folders again.
            // Open tabs reload via `UnifiedViewer::set_shown` only when `hidden_stale`.
            if let Some(tree) = self.tree_ref() {
                let folders = tree.loaded_folders();
                self.load(folders, cx);
            }
        }
        let sync = self.watch.set_desired(Some(target_root));
        if !is_wsl_stopped {
            self.fetch_watched_status_after(sync, cx);
        }
    }

    fn fetch_watched_status_after(&mut self, sync: WatchSync, cx: &mut Context<Self>) {
        self.watch_status_seq += 1;
        let status_seq = self.watch_status_seq;
        self.watch_status_in_flight = Some(status_seq);
        #[cfg(test)]
        let mut hold_gate = self.hold_watched_status.then(|| {
            let (tx, rx) = futures::channel::oneshot::channel();
            let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.held_watched_status
                .push((tx, std::sync::Arc::clone(&ready)));
            (rx, ready)
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let acquired = match sync {
                WatchSync::Confirmed {
                    target_root,
                    client,
                } => Ok((target_root.path, client)),
                WatchSync::Pending(ready) => match ready.await {
                    Ok(WatchOutcome::Acquired {
                        target_root,
                        client,
                    }) => Ok((target_root.path, client)),
                    Ok(WatchOutcome::Failed { error, .. }) => Err(error),
                    _ => {
                        let _ = this.update(cx, |this, _| {
                            if this.watch_status_in_flight == Some(status_seq) {
                                this.watch_status_in_flight = None;
                            }
                        });
                        return;
                    }
                },
                WatchSync::Failed { .. } | WatchSync::Idle => {
                    let _ = this.update(cx, |this, _| {
                        if this.watch_status_in_flight == Some(status_seq) {
                            this.watch_status_in_flight = None;
                        }
                    });
                    return;
                }
            };
            let result = match acquired {
                Ok((root, client)) => {
                    let task = cx.background_spawn(async move {
                        client.files_watched_status(&root).map(PreparedStatus::new)
                    });
                    task.await
                }
                Err(error) => Err(error),
            };
            #[cfg(test)]
            if let Some((rx, ready)) = &mut hold_gate {
                ready.store(true, std::sync::atomic::Ordering::Release);
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                #[cfg(test)]
                if hold_gate.is_some() {
                    this.delivered_watched_status =
                        Some(result.as_ref().expect("held FilesView baseline").clone());
                }
                if this.watch_status_in_flight == Some(status_seq) {
                    this.watch_status_in_flight = None;
                }
                if this.generation != generation || this.watch_status_seq != status_seq {
                    return;
                }
                match result {
                    Ok(status) => this.apply_status(status, 0, None, true, true, true, cx),
                    Err(error) => {
                        this.status_error = Some(error.to_string().into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn fetch_fresh_status(
        &mut self,
        root: PathBuf,
        surface_error: bool,
        cx: &mut Context<Self>,
    ) {
        self.watch_status_seq += 1;
        let status_seq = self.watch_status_seq;
        self.watch_status_in_flight = Some(status_seq);
        #[cfg(test)]
        let mut hold_gate = self.hold_fresh_status.then(|| {
            let (tx, rx) = futures::channel::oneshot::channel();
            let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.held_fresh_status
                .push((tx, std::sync::Arc::clone(&ready)));
            (rx, ready)
        });
        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let task =
                cx.background_spawn(
                    async move { client.files_status(&root).map(PreparedStatus::new) },
                );
            let result = task.await;
            #[cfg(test)]
            if let Some((rx, ready)) = &mut hold_gate {
                ready.store(true, std::sync::atomic::Ordering::Release);
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                #[cfg(test)]
                if hold_gate.is_some()
                    && let Ok(status) = &result
                {
                    this.delivered_fresh_status = Some(status.clone());
                }
                if this.watch_status_in_flight == Some(status_seq) {
                    this.watch_status_in_flight = None;
                }
                if this.generation != generation || this.watch_status_seq != status_seq {
                    return;
                }
                match result {
                    Ok(status) => this.apply_status(status, 0, None, false, true, true, cx),
                    Err(error) if surface_error => {
                        this.status_error = Some(error.to_string().into());
                        cx.notify();
                    }
                    Err(_) => {}
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_status(
        &mut self,
        status: Arc<PreparedStatus>,
        watch_id: u64,
        flush_seq: Option<u64>,
        initial: bool,
        from_rpc: bool,
        sync_viewer: bool,
        cx: &mut Context<Self>,
    ) {
        let has_fresh = match &self.body {
            Body::Root(state) => !self.status_stale && state.tree.status().is_some(),
            _ => false,
        };
        if !from_rpc
            && !self
                .event_cursor
                .accept_status(watch_id, flush_seq, initial, has_fresh)
        {
            return;
        }
        let watch_key = self.watch_key();
        if let Body::Root(state) = &mut self.body {
            let was_stale = self.status_stale;
            let unchanged_initial = initial
                && !was_stale
                && state
                    .tree
                    .status()
                    .is_some_and(|current| current == &status.status);
            if from_rpc || !initial {
                self.watch_status_seq += 1;
                self.watch_status_in_flight = None;
                self.status_stale = false;
            } else {
                // Keep `watch_status_seq` unchanged so an in-flight
                // `files_watched_status` from a newer watcher is never
                // cancelled by a delayed `initial: true` event.
                self.status_stale = self.watch_status_in_flight.is_some();
            }
            let became_fresh = was_stale && !self.status_stale;
            self.status_error = None;
            if !unchanged_initial {
                state.tree.set_status(status.clone());
            }
            if sync_viewer && let Some(watch_key) = watch_key {
                self.viewer.update(cx, |viewer, cx| {
                    viewer.set_status_snapshot_for_key(
                        &watch_key, status, watch_id, flush_seq, initial, from_rpc, cx,
                    )
                });
            }
            if became_fresh {
                self.notify_owner(cx);
            }
            if !unchanged_initial || became_fresh {
                cx.notify();
            }
        }
    }

    pub(super) fn on_files_event(&mut self, event: &FilesEvent, cx: &mut Context<Self>) {
        match event {
            // Hidden, each of these is wasted: showing it reads everything again.
            FilesEvent::Changed {
                target,
                root_key,
                changed,
            } => {
                if !self.shown || target != &self.target {
                    return;
                }
                if !self.matches_event_root(root_key) {
                    return;
                }
                if let Body::WslStopped { waking, .. } = &self.body {
                    if !*waking {
                        self.resolve(cx);
                    }
                    return;
                }
                if !self
                    .event_cursor
                    .accept_changed(changed.watch_id, changed.flush_seq)
                {
                    return;
                }
                if changed.root_missing {
                    self.resolve(cx);
                    return;
                }
                let Body::Root(state) = &self.body else {
                    return;
                };
                // No paths: the watcher cannot say what changed, so a folder
                // listed earlier may be out of date however deep it is.
                let folders = if changed.paths.is_empty() {
                    state.tree.loaded_folders()
                } else {
                    let mut listed = state.tree.listed(&changed.folders);
                    if let Some(scope) = state.tree.scope_prefix()
                        && !listed.iter().any(|f| f == scope)
                        && changed
                            .folders
                            .iter()
                            .any(|f| f.is_empty() || scope.starts_with(&format!("{f}/")))
                    {
                        listed.push(scope.to_owned());
                    }
                    listed
                };
                self.load(folders, cx);
            }
            FilesEvent::Status {
                target,
                root_key,
                status,
                watch_id,
                flush_seq,
                initial,
                ..
            } => {
                if !self.shown || target != &self.target {
                    return;
                }
                if !self.matches_event_root(root_key) {
                    return;
                }
                if let Body::WslStopped { waking, .. } = &self.body {
                    if !*waking {
                        self.resolve(cx);
                    }
                    return;
                }
                self.apply_status(
                    status.clone(),
                    *watch_id,
                    *flush_seq,
                    *initial,
                    false,
                    true,
                    cx,
                );
            }
            FilesEvent::Resync { target, rewatch } => {
                if self.context.remote || target != &self.target {
                    return;
                }
                let Body::Root(state) = &self.body else {
                    if *rewatch {
                        self.event_cursor.reset();
                        self.watch.note_reconnect_without_rewatch();
                    }
                    self.resolve(cx);
                    return;
                };
                // Showing it reads everything again, with a new watch.
                if !self.shown {
                    if *rewatch {
                        self.event_cursor.reset();
                        self.watch.note_reconnect_without_rewatch();
                    }
                    return;
                }
                let folders = state.tree.loaded_folders();
                let target_root = self.watch_target();
                if *rewatch {
                    self.watched_wsl_stopped = false;
                    self.event_cursor.reset();
                    let sync = self.watch.on_reconnect_with_desired(target_root);
                    self.fetch_watched_status_after(sync, cx);
                } else if let Some(root) = self.watch.desired_path() {
                    self.fetch_fresh_status(root, false, cx);
                }
                self.load(folders, cx);
            }
            FilesEvent::Viewed { .. } => {}
            FilesEvent::RootChanged {
                target,
                subject,
                origin,
            } => {
                if target == &self.target
                    && &self.context.subject == subject
                    && cx.entity_id() != *origin
                {
                    self.resolve(cx);
                }
            }
        }
    }
}
