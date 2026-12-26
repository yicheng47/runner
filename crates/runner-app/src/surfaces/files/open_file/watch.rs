use super::*;
use crate::surfaces::files::watch::{WatchOutcome, WatchSync};

fn same_resolved_roots(
    current_norm: Option<&Path>,
    current_raw: &Path,
    next_norm: Option<&Path>,
    next_raw: &Path,
) -> bool {
    match (current_norm, next_norm) {
        (Some(a), Some(b)) => runner_core::app_paths::same_normalized_checkout_path(a, b),
        _ => {
            runner_core::app_paths::checkout_alias_lookup_key(current_raw)
                == runner_core::app_paths::checkout_alias_lookup_key(next_raw)
        }
    }
}

impl UnifiedViewer {
    // ── Root & Watch Management ────────────────────────────────────────

    pub(super) fn request<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        call: impl FnOnce(&DaemonClient) -> Result<T, ClientError> + Send + 'static,
        then: impl FnOnce(&mut Self, Result<T, ClientError>, &mut Context<Self>) + 'static,
    ) {
        let client = self.client.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move { call(&client) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    then(this, result, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn resolve(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.watch_status_seq += 1;
        self.watch_status_in_flight = None;
        if self.context.remote {
            self.root = None;
            self.root_normalized = None;
            self.reset_tabs(None, cx);
            self.sync_watch(cx);
            cx.notify();
            return;
        }
        if self.context.is_peer_pane() {
            let Some(path) = self.context.peer_root_path().map(Path::to_path_buf) else {
                self.apply_root_outcome_resolved(FilesRootOutcome::ChooseFolder, None, cx);
                return;
            };
            self.request(
                cx,
                move |client| {
                    let outcome = client.files_root_path(&path, false)?;
                    let normalized = super::super::normalize_root_outcome(&outcome);
                    Ok((outcome, normalized))
                },
                |this, result, cx| {
                    if let Ok((outcome, normalized)) = result {
                        this.apply_root_outcome_resolved(outcome, normalized, cx);
                    }
                },
            );
            return;
        }
        let Some(subject) = subject_protocol(&self.context) else {
            return;
        };
        #[cfg(test)]
        if let Some(gate) = self.resolve_gate.take() {
            let client = self.client.clone();
            let generation = self.generation;
            let task = cx.background_spawn(async move {
                let _ = gate.await;
                let outcome = client.files_root(&subject)?;
                let normalized = super::super::normalize_root_outcome(&outcome);
                Ok::<_, ClientError>((outcome, normalized))
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    if this.generation == generation
                        && let Ok((outcome, normalized)) = result
                    {
                        this.apply_root_outcome_resolved(outcome, normalized, cx);
                    }
                });
            })
            .detach();
            return;
        }
        self.request(
            cx,
            move |client| {
                let outcome = client.files_root(&subject)?;
                let normalized = super::super::normalize_root_outcome(&outcome);
                Ok((outcome, normalized))
            },
            |this, result, cx| {
                if let Ok((outcome, normalized)) = result {
                    this.apply_root_outcome_resolved(outcome, normalized, cx);
                }
            },
        );
    }

    pub(crate) fn sync_root_resolved(
        &mut self,
        outcome: FilesRootOutcome,
        next_normalized: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        match (&outcome, &self.root) {
            (FilesRootOutcome::Root(next), Some(current))
                if same_resolved_roots(
                    self.root_normalized.as_deref(),
                    &current.path,
                    next_normalized.as_deref(),
                    &next.path,
                ) =>
            {
                if self.root_normalized.is_none() && next_normalized.is_some() {
                    self.root_normalized = next_normalized;
                }
                if current != next {
                    self.root = Some(next.clone());
                    cx.notify();
                }
                return;
            }
            (
                FilesRootOutcome::ChooseFolder
                | FilesRootOutcome::Missing { .. }
                | FilesRootOutcome::WslStopped { .. },
                None,
            ) if self.pending_restore.is_none()
                && self.tabs.tabs().iter().all(|tab| tab.key.is_outside()) =>
            {
                return;
            }
            _ => {}
        }
        self.apply_root_outcome_resolved(outcome, next_normalized, cx);
    }

    pub(super) fn invalidate_uncommitted_state(&mut self) {
        self.uncommitted_files = None;
        self.uncommitted_seq += 1;
        self.non_uncommitted_seq += 1;
    }

    pub(super) fn clear_flush_tokens(&mut self) {
        self.last_uncommitted_flush_token = None;
        for doc in self.docs.values_mut() {
            doc.diff_started_flush = None;
            doc.diff_last_flush = None;
            doc.hunk_started_flush = None;
            doc.hunk_last_flush = None;
        }
    }

    pub(super) fn apply_root_outcome(&mut self, outcome: FilesRootOutcome, cx: &mut Context<Self>) {
        self.apply_root_outcome_resolved(outcome, None, cx);
    }

    pub(super) fn apply_root_outcome_resolved(
        &mut self,
        outcome: FilesRootOutcome,
        next_normalized: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let same = match (&outcome, &self.root) {
            (FilesRootOutcome::Root(next), Some(current)) => same_resolved_roots(
                self.root_normalized.as_deref(),
                &current.path,
                next_normalized.as_deref(),
                &next.path,
            ),
            (
                FilesRootOutcome::ChooseFolder
                | FilesRootOutcome::Missing { .. }
                | FilesRootOutcome::WslStopped { .. },
                None,
            ) => true,
            _ => false,
        };
        if !same {
            self.generation += 1;
            self.watch_status_seq += 1;
            self.watch_status_in_flight = None;
            self.changes_refresh_interrupted = false;
            self.clear_flush_tokens();
        }
        match outcome {
            FilesRootOutcome::Root(next_root) => {
                let next_root_path = next_root.path.clone();
                let next_root_norm = next_normalized
                    .or_else(|| same.then(|| self.root_normalized.clone()).flatten());
                if same {
                    self.root = Some(next_root);
                    self.root_normalized = next_root_norm.clone();
                    self.read_again_after_resolve(cx);
                    self.refresh_uncommitted_paths(true, cx);
                    self.reconcile_outside_tabs_for_root(next_root_path, next_root_norm, cx);
                } else {
                    self.reset_root_tabs(None, cx);
                    self.status = None;
                    self.status_stale = true;
                    self.invalidate_uncommitted_state();
                    self.root = Some(next_root);
                    self.root_normalized = next_root_norm.clone();
                    if let Some(saved) = self.pending_restore.take() {
                        self.apply_saved_state(saved, cx);
                    }
                    self.read_again_after_resolve(cx);
                    self.reconcile_outside_tabs_for_root(next_root_path, next_root_norm, cx);
                    self.notify_owner(cx);
                }
            }
            FilesRootOutcome::ChooseFolder
            | FilesRootOutcome::Missing { .. }
            | FilesRootOutcome::WslStopped { .. } => {
                self.root = None;
                self.root_normalized = None;
                self.status = None;
                self.invalidate_uncommitted_state();
                self.reset_root_tabs(None, cx);
                if let Some(saved) = self.pending_restore.take() {
                    self.apply_saved_state(saved, cx);
                }
                self.read_again_after_resolve(cx);
                self.notify_owner(cx);
            }
        }
        self.watched_root_changed(cx);
        cx.notify();
    }

    fn reconcile_outside_tabs_for_root(
        &mut self,
        root: PathBuf,
        root_normalized: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let outside: Vec<(TabKey, PathBuf)> = self
            .tabs
            .tabs()
            .iter()
            .filter_map(|tab| {
                tab.key
                    .outside_path()
                    .map(|path| (tab.key.clone(), path.to_path_buf()))
            })
            .collect();
        if outside.is_empty() {
            return;
        }
        let generation = self.generation;
        let check_root = root.clone();
        let task = cx.background_spawn(async move {
            let resolved_root_norm = root_normalized
                .unwrap_or_else(|| runner_core::app_paths::normalize_checkout_path(&check_root));
            let promotions = outside
                .into_iter()
                .filter_map(|(key, path)| {
                    super::super::links::relative_in_canonical(&check_root, &path)
                        .map(|relative| (key, relative))
                })
                .collect::<Vec<_>>();
            (resolved_root_norm, promotions)
        });
        cx.spawn(async move |this, cx| {
            let (resolved_root_norm, promotions) = task.await;
            if promotions.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation
                    || this.root_path().is_none_or(|current| {
                        !same_resolved_roots(
                            this.root_normalized.as_deref(),
                            current,
                            Some(&resolved_root_norm),
                            &root,
                        )
                    })
                {
                    return;
                }
                this.promote_outside_tabs(promotions, cx);
            });
        })
        .detach();
    }

    fn promote_outside_tabs(&mut self, promotions: Vec<(TabKey, String)>, cx: &mut Context<Self>) {
        use super::super::tabs::PromoteOutsideOutcome;

        let has_head = self.root_has_head();
        let markdown_source = super::settings(cx)
            .is_some_and(|settings| settings.markdown_open_as == MarkdownOpenAs::Source);
        let mut promoted_any = false;
        let mut keys_to_read = Vec::new();
        for (old_key, relative) in promotions {
            match self.tabs.promote_outside(&old_key, relative) {
                Some(PromoteOutsideOutcome::MergedIntoExisting(new_key)) => {
                    promoted_any = true;
                    if let Some(old_doc) = self.docs.remove(&old_key) {
                        old_doc.drop_image_textures(None, cx);
                    }
                    if !self.docs.contains_key(&new_key) {
                        let source = !is_svg(&new_key.path) && markdown_source;
                        self.docs
                            .insert(new_key.clone(), OpenDocument::new_code(source, has_head));
                        keys_to_read.push(new_key);
                    }
                }
                Some(PromoteOutsideOutcome::Replaced(new_key)) => {
                    promoted_any = true;
                    if let Some(mut doc) = self.docs.remove(&old_key) {
                        doc.has_head = has_head;
                        doc.ignored = false;
                        doc.stamp = None;
                        doc.image_hash = None;
                        doc.rendered = None;
                        let open_line = self.open_line_handler(new_key.clone(), cx);
                        match &doc.content {
                            Content::Text(view)
                            | Content::Deleted(Some(DeletedContent::Text(view))) => {
                                view.update(cx, |view, _| view.set_open_line(open_line));
                            }
                            _ => {}
                        }
                        self.docs.insert(new_key.clone(), doc);
                    } else {
                        let source = !is_svg(&new_key.path) && markdown_source;
                        self.docs
                            .insert(new_key.clone(), OpenDocument::new_code(source, has_head));
                    }
                    keys_to_read.push(new_key);
                }
                None => {}
            }
        }
        if !promoted_any {
            return;
        }
        self.note_ignored_tabs();
        for key in keys_to_read {
            self.read_file(key, cx);
        }
        self.refresh_uncommitted_paths(true, cx);
        self.sync_watch(cx);
        self.tab_shown(cx);
    }

    pub(crate) fn set_status_snapshot(
        &mut self,
        root: &Path,
        status: Arc<PreparedStatus>,
        watch_id: u64,
        flush_seq: Option<u64>,
        initial: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .root_path()
            .is_some_and(|r| runner_core::app_paths::same_checkout_path(r, root))
        {
            self.apply_status(status, watch_id, flush_seq, initial, cx);
        }
    }

    pub(crate) fn mark_changes_refresh_interrupted(&mut self) {
        self.changes_refresh_interrupted = true;
    }

    /// Reserves a watch-status request sequence when `ChangesView` owns the
    /// watch and this viewer has stale status for `root`.
    pub(crate) fn begin_watch_status_if_needed(&mut self, root: &Path) -> Option<u64> {
        if !self.shown || !self.has_tabs() || !self.status_stale {
            return None;
        }
        if self
            .root_path()
            .is_none_or(|r| !runner_core::app_paths::same_checkout_path(r, root))
        {
            return None;
        }
        if self.watch_status_in_flight == Some(self.watch_status_seq) {
            return None;
        }
        self.watch_status_seq += 1;
        let seq = self.watch_status_seq;
        self.watch_status_in_flight = Some(seq);
        Some(seq)
    }

    pub(crate) fn finish_watch_status_request(&mut self, seq: u64) {
        if self.watch_status_in_flight == Some(seq) {
            self.watch_status_in_flight = None;
        }
    }

    pub(crate) fn apply_watched_status_reply(
        &mut self,
        root: &Path,
        seq: u64,
        status: Arc<PreparedStatus>,
        cx: &mut Context<Self>,
    ) {
        if self.watch_status_in_flight == Some(seq) {
            self.watch_status_in_flight = None;
        }
        if !self.shown || self.watch_status_seq != seq {
            return;
        }
        if self
            .root_path()
            .is_some_and(|r| runner_core::app_paths::same_checkout_path(r, root))
        {
            self.apply_status(status, 0, None, true, cx);
        }
    }

    pub(crate) fn set_shown(
        &mut self,
        shown: bool,
        rail_watches: bool,
        changes_rail_shown: bool,
        cx: &mut Context<Self>,
    ) {
        let was_shown = self.shown;
        let was_changes_rail_shown = self.changes_rail_shown;
        if self.shown == shown
            && self.rail_watches == rail_watches
            && self.changes_rail_shown == changes_rail_shown
        {
            return;
        }
        self.shown = shown;
        self.rail_watches = rail_watches;
        self.changes_rail_shown = changes_rail_shown;
        if !shown {
            self.list_open = false;
            self.open_in_open = false;
            self.status_stale = true;
            // Invalidate any in-flight baseline (including a Changes-owned viewer
            // baseline where `self.watched` and `wanted` are both `None`).
            self.watch_status_seq += 1;
            self.watch_status_in_flight = None;
            self.changes_refresh_interrupted = false;
            self.clear_flush_tokens();
            self.ignored_refresh = None;
            for doc in self.docs.values_mut() {
                doc.hidden_stale = true;
                doc.drop_image_textures(None, cx);
            }
        } else {
            if self.ignored_refresh.is_none() && self.has_tabs() {
                self.ignored_refresh = Some(self.refresh_ignored_tabs(cx));
            }
            if !was_shown && self.has_tabs() {
                let any_hidden_stale = self.docs.values().any(|doc| doc.hidden_stale);
                if any_hidden_stale {
                    for doc in self.docs.values_mut() {
                        doc.hidden_stale = false;
                        doc.viewed_stale = true;
                    }
                    self.reload_changed(None, cx);
                    self.refresh_uncommitted_paths(true, cx);
                    self.refresh_non_uncommitted_targets(false, cx);
                }
            } else if was_changes_rail_shown && !changes_rail_shown {
                // Invalidate any Changes-owned baseline still in flight now that
                // another rail (or viewer self-watch) owns watch status.
                self.watch_status_seq += 1;
                self.watch_status_in_flight = None;
                let interrupted = std::mem::take(&mut self.changes_refresh_interrupted);
                if self.has_tabs() {
                    if interrupted {
                        // ChangesView cancelled an in-flight/pending snapshot on hide;
                        // catch up both uncommitted and Branch state once.
                        self.refresh_uncommitted_paths(true, cx);
                        self.refresh_non_uncommitted_targets(true, cx);
                    } else if !self.status_stale && self.status.is_some() {
                        // Refresh open Branch tabs once (no-op when no Branch tabs exist).
                        self.refresh_non_uncommitted_targets(true, cx);
                    }
                }
            }
        }
        self.sync_watch(cx);
    }

    fn watch_root(&self) -> Option<&Path> {
        self.root_normalized.as_deref().or_else(|| self.root_path())
    }

    fn watched_root_changed(&mut self, cx: &mut Context<Self>) {
        if !self.watch.desired_matches(self.watch_root()) {
            self.unwatch();
        }
        self.sync_watch(cx);
    }

    fn unwatch(&mut self) {
        self.watch_status_seq += 1;
        self.watch_status_in_flight = None;
        self.clear_flush_tokens();
        self.watch.set_desired(None);
    }

    pub(super) fn sync_watch(&mut self, cx: &mut Context<Self>) {
        let wanted = (self.shown && self.has_tabs() && !self.rail_watches)
            .then(|| self.watch_root().map(Path::to_path_buf))
            .flatten();
        if self.watch.desired_matches(wanted.as_deref()) && !self.watch.needs_reconcile() {
            return;
        }
        if !self.watch.desired_matches(wanted.as_deref()) {
            self.unwatch();
        }
        let Some(root) = wanted else {
            return;
        };
        let sync = self.watch.set_desired(Some(root));
        self.fetch_watched_status_after(sync, cx);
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
                WatchSync::Confirmed { root, client } => Some((root, client)),
                WatchSync::Pending(ready) => match ready.await {
                    Ok(WatchOutcome::Acquired { root, client }) => Some((root, client)),
                    _ => None,
                },
                WatchSync::Failed { .. } | WatchSync::Idle => None,
            };
            let Some((root, client)) = acquired else {
                let _ = this.update(cx, |this, _| {
                    this.finish_watch_status_request(status_seq);
                });
                return;
            };
            let task = cx.background_spawn(async move {
                client.files_watched_status(&root).map(PreparedStatus::new)
            });
            let Ok(status) = task.await else {
                let _ = this.update(cx, |this, _| {
                    this.finish_watch_status_request(status_seq);
                });
                return;
            };
            #[cfg(test)]
            if let Some((rx, ready)) = &mut hold_gate {
                ready.store(true, std::sync::atomic::Ordering::Release);
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                #[cfg(test)]
                if hold_gate.is_some() {
                    this.delivered_watched_status = Some(status.clone());
                }
                this.finish_watch_status_request(status_seq);
                if this.generation == generation
                    && this.watch.is_confirmed()
                    && this.watch_status_seq == status_seq
                {
                    this.apply_status(status, 0, None, true, cx);
                    this.notify_owner(cx);
                }
            });
        })
        .detach();
    }

    fn apply_status(
        &mut self,
        status: Arc<PreparedStatus>,
        watch_id: u64,
        flush_seq: Option<u64>,
        initial: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .status
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &status))
        {
            self.status_stale = false;
            return;
        }
        if initial
            && !self.status_stale
            && self
                .status
                .as_ref()
                .is_some_and(|cur| cur.status == status.status)
        {
            self.watch_status_seq += 1;
            self.watch_status_in_flight = None;
            return;
        }
        self.status = Some(status);
        self.status_stale = false;
        self.watch_status_seq += 1;
        self.watch_status_in_flight = None;
        if !self.has_tabs() {
            self.invalidate_uncommitted_state();
            cx.notify();
            return;
        }
        self.note_ignored_tabs();
        let changes_owns_git =
            self.changes_rail_shown && self.root.as_ref().is_some_and(|root| root.git.is_some());
        if !changes_owns_git {
            let flush_token = (watch_id != 0)
                .then_some(flush_seq)
                .flatten()
                .map(|seq| (watch_id, seq));
            self.refresh_non_uncommitted_targets_with(true, flush_token, cx);
            let should_refresh_uncommitted = match flush_token {
                Some(token) => {
                    if self.last_uncommitted_flush_token == Some(token) {
                        false
                    } else {
                        self.last_uncommitted_flush_token = Some(token);
                        true
                    }
                }
                None => true,
            };
            if should_refresh_uncommitted {
                self.refresh_uncommitted_paths_with(true, flush_token, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn on_files_event(&mut self, event: &FilesEvent, cx: &mut Context<Self>) {
        match event {
            FilesEvent::Changed(changed) => {
                let matches_root = self
                    .root_path()
                    .is_some_and(|r| runner_core::app_paths::same_checkout_path(r, &changed.root));
                if !matches_root {
                    return;
                }
                if !self.shown || !self.has_tabs() {
                    self.invalidate_uncommitted_state();
                    return;
                }
                let flush_token = (changed.watch_id != 0)
                    .then_some(changed.flush_seq)
                    .flatten()
                    .map(|seq| (changed.watch_id, seq));
                self.reload_changed(Some(changed), cx);
                let changes_owns_git = self.changes_rail_shown
                    && self.root.as_ref().is_some_and(|root| root.git.is_some());
                if !changes_owns_git {
                    let should_refresh_uncommitted = match flush_token {
                        Some(token) => {
                            if self.last_uncommitted_flush_token == Some(token) {
                                false
                            } else {
                                self.last_uncommitted_flush_token = Some(token);
                                true
                            }
                        }
                        None => true,
                    };
                    if should_refresh_uncommitted {
                        self.refresh_uncommitted_paths_with(true, flush_token, cx);
                    }
                }
            }
            FilesEvent::Status {
                root,
                status,
                watch_id,
                flush_seq,
                initial,
            } => {
                let matches_root = self
                    .root_path()
                    .is_some_and(|r| runner_core::app_paths::same_checkout_path(r, root));
                if !matches_root {
                    return;
                }
                if !self.shown {
                    self.invalidate_uncommitted_state();
                    return;
                }
                self.apply_status(status.clone(), *watch_id, *flush_seq, *initial, cx);
                if self.watch.desired_root().is_some() {
                    self.notify_owner(cx);
                }
            }
            FilesEvent::Viewed(viewed) => {
                if self.shown {
                    self.apply_viewed_event(viewed, cx);
                }
            }
            FilesEvent::RootChanged { subject, origin } => {
                if &self.context.subject == subject && cx.entity_id() != *origin {
                    self.resolve(cx);
                }
            }
            FilesEvent::Resync { rewatch } => {
                if self.context.remote {
                    return;
                }
                self.invalidate_uncommitted_state();
                if *rewatch {
                    self.clear_flush_tokens();
                }
                if self.root.is_none() {
                    if *rewatch {
                        self.watch.note_reconnect_without_rewatch();
                    }
                    self.resolve(cx);
                    if self.shown && self.has_tabs() {
                        self.reload_changed(None, cx);
                    }
                    return;
                }
                for doc in self.docs.values_mut() {
                    doc.viewed_stale = true;
                }
                if !self.shown {
                    if *rewatch {
                        self.watch.note_reconnect_without_rewatch();
                    }
                    return;
                }
                if *rewatch {
                    let wanted = (self.shown && self.has_tabs() && !self.rail_watches)
                        .then(|| self.watch_root().map(Path::to_path_buf))
                        .flatten();
                    let sync = self.watch.on_reconnect_with_desired(wanted);
                    if !matches!(sync, WatchSync::Idle) {
                        self.fetch_watched_status_after(sync, cx);
                    } else {
                        self.watch_status_seq += 1;
                        self.watch_status_in_flight = None;
                    }
                } else if let Some(root) = self.watch.desired_root() {
                    self.request(
                        cx,
                        move |client| client.files_status(&root).map(PreparedStatus::new),
                        |this, result, cx| {
                            if let Ok(status) = result {
                                this.apply_status(status, 0, None, false, cx);
                            }
                        },
                    );
                }
                self.reload_changed(None, cx);
                self.refresh_uncommitted_paths(true, cx);
                self.refresh_non_uncommitted_targets(false, cx);
            }
        }
    }

    // ── Settings & Resize ──────────────────────────────────────────────

    pub(super) fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let diff_mode = super::settings(cx)
            .map_or(DiffViewMode::Unified, |settings| settings.changes_diff_mode);
        if diff_mode != self.diff_mode_pref {
            self.diff_mode_pref = diff_mode;
            self.sync_effective_diff_mode(cx);
            cx.notify();
        }
        let look = super::Look::current(cx);
        if look == self.look {
            return;
        }
        self.look = look;
        for doc in self.docs.values() {
            match &doc.content {
                Content::Text(view) | Content::Deleted(Some(DeletedContent::Text(view))) => {
                    view.update(cx, |_, cx| cx.notify());
                }
                Content::Image { canvas, .. }
                | Content::Deleted(Some(DeletedContent::Image { canvas, .. })) => {
                    canvas.update(cx, |_, cx| cx.notify());
                }
                _ => {}
            }
            if let Some(rendered) = &doc.rendered {
                rendered.update(cx, |_, cx| cx.notify());
            }
            if let Some(canvas) = &doc.svg_canvas {
                canvas.update(cx, |_, cx| cx.notify());
            }
            if let FileTabDiff::Loaded(loaded) = &doc.diff {
                match &loaded.kind {
                    LoadedDiffKind::Unified(diff) => diff.update(cx, |_, cx| cx.notify()),
                    LoadedDiffKind::Image { canvas, .. } => canvas.update(cx, |_, cx| cx.notify()),
                    LoadedDiffKind::Svg {
                        canvas, unified, ..
                    } => {
                        canvas.update(cx, |_, cx| cx.notify());
                        unified.update(cx, |_, cx| cx.notify());
                    }
                    _ => {}
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn diff_width(&self) -> f32 {
        if let Some(width) = self.peer_doc_width {
            return width;
        }
        self.widened
            .map_or(crate::app_settings::FILE_VIEWER_DEFAULT, |w| w.file)
    }

    pub(crate) fn effective_diff_mode(&self, cx: &App) -> DiffViewMode {
        let preferred = super::settings(cx).map_or(self.diff_mode_pref, |s| s.changes_diff_mode);
        side_panel::effective_diff_mode(preferred, self.diff_width(), self.maximized)
    }

    pub(super) fn sync_effective_diff_mode(&self, cx: &mut Context<Self>) {
        let mode = self.effective_diff_mode(cx);
        for doc in self.docs.values() {
            if let FileTabDiff::Loaded(loaded) = &doc.diff {
                match &loaded.kind {
                    LoadedDiffKind::Unified(diff) => diff.update(cx, |v, cx| v.set_mode(mode, cx)),
                    LoadedDiffKind::Image { canvas, .. } => {
                        canvas.update(cx, |c, cx| c.set_diff_mode(mode, cx));
                    }
                    LoadedDiffKind::Svg {
                        canvas, unified, ..
                    } => {
                        canvas.update(cx, |c, cx| c.set_diff_mode(mode, cx));
                        unified.update(cx, |v, cx| v.set_mode(mode, cx));
                    }
                    _ => {}
                }
            }
        }
    }

    pub(crate) fn select_diff_mode(
        &mut self,
        mode: DiffViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff_mode_pref = mode;
        crate::app_store::global_app_store(cx).update(cx, |store, cx| {
            store.update_settings(
                |settings| {
                    let changed = settings.changes_diff_mode != mode;
                    settings.changes_diff_mode = mode;
                    changed
                },
                true,
                cx,
            );
        });
        if !self.root_focus.contains_focused(window, cx) {
            self.focus_active(window, cx);
        }
        if mode == DiffViewMode::Split
            && !self.maximized
            && self.diff_width() < side_panel::SPLIT_MIN_DIFF_WIDTH
            && let Some(request) = self.on_request_maximize.clone()
        {
            self.maximized = true;
            request(true, window, cx);
        }
        self.sync_effective_diff_mode(cx);
        cx.notify();
    }

    /// Sizes the right rail `tree` wide from dragging the inner divider, trading
    /// width with the unified viewer so the total panel width stays constant across
    /// Files, Changes, and Sessions (#1421).
    pub(crate) fn resize_tree(&mut self, tree: f32, cx: &mut Context<Self>) {
        let Some(widened) = self.widened.filter(|w| w.tree) else {
            return;
        };
        self.tree_resizing = true;
        if self.maximized {
            let total = widened.file + widened.tree_width;
            let tree = crate::app_settings::clamp_file_tree_width(tree)
                .min((total - widened.standard).max(crate::app_settings::FILE_TREE_MIN));
            crate::app_store::global_app_store(cx).update(cx, |store, cx| {
                store.update_settings(
                    |settings| {
                        let changed = settings.file_tree_width != tree;
                        settings.file_tree_width = tree;
                        changed
                    },
                    false,
                    cx,
                );
            });
        } else {
            let (file, tree) = widened.resize_tree(tree);
            crate::app_store::global_app_store(cx).update(cx, |store, cx| {
                store.update_settings(
                    |settings| {
                        let changed =
                            settings.file_tree_width != tree || settings.file_viewer_width != file;
                        settings.file_tree_width = tree;
                        settings.file_viewer_width = file;
                        changed
                    },
                    false,
                    cx,
                );
            });
        }
        self.notify_owner(cx);
        cx.notify();
    }

    /// Sizes the peer Files pane's navigator column without modifying `file_viewer_width`
    /// or resizing any outer split.
    pub(crate) fn resize_peer_tree(
        &mut self,
        tree: f32,
        total_pane_width: f32,
        cx: &mut Context<Self>,
    ) {
        use crate::app_settings::{clamp_file_tree_width, FILE_TREE_MIN, FILE_VIEWER_MIN};
        self.tree_resizing = true;
        let max_tree = (total_pane_width - FILE_VIEWER_MIN - 1.).max(FILE_TREE_MIN);
        let tree = clamp_file_tree_width(tree).min(max_tree);
        crate::app_store::global_app_store(cx).update(cx, |store, cx| {
            store.update_settings(
                |settings| {
                    let changed = settings.file_tree_width != tree;
                    settings.file_tree_width = tree;
                    changed
                },
                false,
                cx,
            );
        });
        self.notify_owner(cx);
        cx.notify();
    }

    pub(crate) fn finish_tree_resize(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.tree_resizing) {
            crate::app_store::global_app_store(cx)
                .read(cx)
                .save_settings();
            cx.notify();
        }
    }
}
