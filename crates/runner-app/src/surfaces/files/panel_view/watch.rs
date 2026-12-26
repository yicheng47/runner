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
        if !self.watch.desired_matches(self.watch_path()) {
            self.unwatch();
        }
        self.sync_watch(cx);
    }

    fn unwatch(&mut self) {
        self.watched_wsl_stopped = false;
        self.watch_status_seq += 1;
        self.watch.set_desired(None);
    }

    /// Watches the root while the view is shown, and reads its watch-backed
    /// status once watching, since a root someone else already watches emits no
    /// new initial status event.
    pub(super) fn sync_watch(&mut self, cx: &mut Context<Self>) {
        let wanted = self
            .shown
            .then(|| self.watch_path().map(Path::to_path_buf))
            .flatten();
        let is_wsl_stopped = matches!(self.body, Body::WslStopped { .. });
        if self.watch.desired_matches(wanted.as_deref())
            && self.watched_wsl_stopped == is_wsl_stopped
            && !self.watch.needs_reconcile()
        {
            return;
        }
        let was_wsl_stopped = self.watched_wsl_stopped;
        if !self.watch.desired_matches(wanted.as_deref()) {
            self.unwatch();
        }
        let Some(root) = wanted else {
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
        let sync = self.watch.set_desired(Some(root));
        if !is_wsl_stopped {
            self.fetch_watched_status_after(sync, cx);
        }
    }

    fn fetch_watched_status_after(&mut self, sync: WatchSync, cx: &mut Context<Self>) {
        self.watch_status_seq += 1;
        let status_seq = self.watch_status_seq;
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
                WatchSync::Confirmed { root, client } => Ok((root, client)),
                WatchSync::Pending(ready) => match ready.await {
                    Ok(WatchOutcome::Acquired { root, client }) => Ok((root, client)),
                    Ok(WatchOutcome::Failed { error, .. }) => Err(error),
                    _ => return,
                },
                WatchSync::Failed { .. } | WatchSync::Idle => return,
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
                if this.generation != generation || this.watch_status_seq != status_seq {
                    return;
                }
                match result {
                    Ok(status) => this.apply_status(status, 0, None, true, true, cx),
                    Err(error) => {
                        this.status_error = Some(error.to_string().into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn apply_status(
        &mut self,
        status: Arc<PreparedStatus>,
        watch_id: u64,
        flush_seq: Option<u64>,
        initial: bool,
        sync_viewer: bool,
        cx: &mut Context<Self>,
    ) {
        if let Body::Root(state) = &mut self.body {
            self.watch_status_seq += 1;
            let unchanged_initial = initial
                && !self.status_stale
                && state
                    .tree
                    .status()
                    .is_some_and(|current| current == &status.status);
            self.status_error = None;
            self.status_stale = false;
            let root_path = state.root.path.clone();
            if !unchanged_initial {
                state.tree.set_status(status.clone());
            }
            if sync_viewer {
                self.viewer.update(cx, |viewer, cx| {
                    viewer.set_status_snapshot(&root_path, status, watch_id, flush_seq, initial, cx)
                });
            }
            if !unchanged_initial {
                cx.notify();
            }
        }
    }

    pub(super) fn on_files_event(&mut self, event: &FilesEvent, cx: &mut Context<Self>) {
        match event {
            // Hidden, each of these is wasted: showing it reads everything again.
            FilesEvent::Changed(changed) => {
                if !self.shown {
                    return;
                }
                if let Body::WslStopped { path, waking, .. } = &self.body {
                    if !*waking && path.as_path() == changed.root.as_path() {
                        self.resolve(cx);
                    }
                    return;
                }
                if self.root_path() != Some(changed.root.as_path()) {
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
                root,
                status,
                watch_id,
                flush_seq,
                initial,
            } => {
                if !self.shown {
                    return;
                }
                if let Body::WslStopped { path, waking, .. } = &self.body {
                    if !*waking && path.as_path() == root.as_path() {
                        self.resolve(cx);
                    }
                    return;
                }
                if self.root_path() == Some(root.as_path()) {
                    self.apply_status(status.clone(), *watch_id, *flush_seq, *initial, true, cx);
                }
            }
            FilesEvent::Resync { rewatch } => {
                if self.context.remote {
                    return;
                }
                let Body::Root(state) = &self.body else {
                    if *rewatch {
                        self.watch.note_reconnect_without_rewatch();
                    }
                    self.resolve(cx);
                    return;
                };
                // Showing it reads everything again, with a new watch.
                if !self.shown {
                    if *rewatch {
                        self.watch.note_reconnect_without_rewatch();
                    }
                    return;
                }
                let folders = state.tree.loaded_folders();
                let root = state.root.path.clone();
                if *rewatch {
                    self.watched_wsl_stopped = false;
                    let sync = self.watch.on_reconnect_with_desired(Some(root));
                    self.fetch_watched_status_after(sync, cx);
                } else if let Some(root) = self.watch.desired_root() {
                    self.request(
                        cx,
                        move |client| client.files_status(&root).map(PreparedStatus::new),
                        |this, result, cx| {
                            if let Ok(status) = result {
                                this.apply_status(status, 0, None, false, true, cx);
                            }
                        },
                    );
                }
                self.load(folders, cx);
            }
            FilesEvent::Viewed(_) => {}
            FilesEvent::RootChanged { subject, origin } => {
                if &self.context.subject == subject && cx.entity_id() != *origin {
                    self.resolve(cx);
                }
            }
        }
    }
}
