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
        if let Some(root) = self.watched.take() {
            self.chain_watch(cx, move |client| {
                let _ = client.files_unwatch(&root);
            });
        }
    }

    /// Watches the root while the view is shown, and reads its status once
    /// watching, since a root someone else already watches reports none.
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
        // Changes made while unwatched never arrived, so list and read again.
        if let Some(tree) = self.tree_ref() {
            let folders = tree.loaded_folders();
            self.load(folders, cx);
            self.viewer
                .update(cx, |viewer, cx| viewer.reload_changed(None, cx));
        }
        let (status_tx, status_rx) = futures::channel::oneshot::channel();
        self.chain_watch(cx, move |client| {
            let _ = status_tx.send(
                client
                    .files_watch(&root)
                    .and_then(|()| client.files_status(&root))
                    .map(PreparedStatus::new),
            );
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let Ok(result) = status_rx.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(status) => this.apply_status(status, true, cx),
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
        sync_viewer: bool,
        cx: &mut Context<Self>,
    ) {
        if let Body::Root(state) = &mut self.body {
            self.status_error = None;
            self.status_stale = false;
            let root_path = state.root.path.clone();
            state.tree.set_status(status.clone());
            if sync_viewer {
                self.viewer.update(cx, |viewer, cx| {
                    viewer.set_status_snapshot(&root_path, status, cx)
                });
            }
            cx.notify();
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
                let Body::Root(state) = &self.body else {
                    return;
                };
                // No paths: the watcher cannot say what changed, so a folder
                // listed earlier may be out of date however deep it is.
                let folders = if changed.paths.is_empty() {
                    state.tree.loaded_folders()
                } else {
                    state.tree.listed(&changed.folders)
                };
                self.load(folders, cx);
            }
            FilesEvent::Status { root, status } => {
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
                    self.apply_status(status.clone(), true, cx);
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
                    self.sync_watch(cx);
                } else if let Some(root) = self.watched.clone() {
                    self.request(
                        cx,
                        move |client| client.files_status(&root).map(PreparedStatus::new),
                        |this, result, cx| {
                            if let Ok(status) = result {
                                this.apply_status(status, true, cx);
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
