//! Watch lifetime, daemon file events and git-status updates.

use super::*;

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
        if self.watched.as_deref() != self.watch_path() {
            self.unwatch(cx);
        }
        self.sync_watch(cx);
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
        if let Some(root) = self.watched.take() {
            self.chain_watch(cx, move |client| {
                let _ = client.files_unwatch(&root);
            });
        }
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
        if self.watched == wanted && self.watched_wsl_stopped == is_wsl_stopped {
            return;
        }
        self.unwatch(cx);
        let Some(root) = wanted else {
            return;
        };
        self.watched = Some(root.clone());
        self.watched_wsl_stopped = is_wsl_stopped;
        if is_wsl_stopped {
            self.chain_watch(cx, move |client| {
                let _ = client.files_watch(&root);
            });
            return;
        }
        // Changes made while unwatched never arrived, so list loaded folders again.
        // Open tabs reload via `UnifiedViewer::set_shown` only when `hidden_stale`.
        if let Some(tree) = self.tree_ref() {
            let folders = tree.loaded_folders();
            self.load(folders, cx);
        }
        self.watch_status_seq += 1;
        let status_seq = self.watch_status_seq;
        #[cfg(test)]
        let hold_gate = self.hold_watched_status.then(|| {
            let (tx, rx) = futures::channel::oneshot::channel();
            let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.held_watched_status
                .push((tx, std::sync::Arc::clone(&ready)));
            (rx, ready)
        });
        let (status_tx, status_rx) = futures::channel::oneshot::channel();
        self.chain_watch(cx, move |client| {
            let _ = status_tx.send(
                client
                    .files_watch(&root)
                    .and_then(|()| client.files_watched_status(&root))
                    .map(PreparedStatus::new),
            );
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let Ok(result) = status_rx.await else { return };
            #[cfg(test)]
            if let Some((rx, ready)) = hold_gate {
                ready.store(true, std::sync::atomic::Ordering::Release);
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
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
                    self.resolve(cx);
                    return;
                };
                // Showing it reads everything again, with a new watch.
                if !self.shown {
                    return;
                }
                let folders = state.tree.loaded_folders();
                if *rewatch {
                    // The daemon forgot its watches; nothing to release.
                    self.watched = None;
                    self.watched_wsl_stopped = false;
                    self.watch_status_seq += 1;
                    self.sync_watch(cx);
                } else if let Some(root) = self.watched.clone() {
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
