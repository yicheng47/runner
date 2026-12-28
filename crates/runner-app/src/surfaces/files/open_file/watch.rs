use super::*;
use crate::surfaces::files::watch::{WatchOutcome, WatchSync};

fn same_resolved_roots(
    current_id: Option<&ResolvedRootIdentity>,
    current_raw: &Path,
    next_id: Option<&ResolvedRootIdentity>,
    next_raw: &Path,
) -> bool {
    match (current_id, next_id) {
        (Some(a), Some(b)) => a.watch_key == b.watch_key,
        _ => {
            runner_core::app_paths::checkout_alias_lookup_key(current_raw)
                == runner_core::app_paths::checkout_alias_lookup_key(next_raw)
        }
    }
}

impl UnifiedViewer {
    pub(super) fn matches_event_root(&self, event_key: &LogicalRootKey) -> bool {
        if let Some(identity) = &self.root_identity {
            return identity.matches_event_root(event_key);
        }
        self.root_path().is_some_and(|root| {
            LogicalRootKey::for_target_lexical(self.target.clone(), root) == *event_key
        })
    }

    pub(super) fn matches_root_path(&self, root: &Path) -> bool {
        let key = LogicalRootKey::for_target_lexical(self.target.clone(), root);
        self.matches_event_root(&key)
    }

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
        let target = self.target.clone();
        if self.context.remote {
            self.root = None;
            self.root_identity = None;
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
                    let identity = ResolvedRootIdentity::from_outcome_off_thread(target, &outcome);
                    Ok((outcome, identity))
                },
                |this, result, cx| {
                    if let Ok((outcome, identity)) = result {
                        this.apply_root_outcome_resolved(outcome, identity, cx);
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
                let identity = ResolvedRootIdentity::from_outcome_off_thread(target, &outcome);
                Ok::<_, ClientError>((outcome, identity))
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    if this.generation == generation
                        && let Ok((outcome, identity)) = result
                    {
                        this.apply_root_outcome_resolved(outcome, identity, cx);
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
                let identity = ResolvedRootIdentity::from_outcome_off_thread(target, &outcome);
                Ok((outcome, identity))
            },
            |this, result, cx| {
                if let Ok((outcome, identity)) = result {
                    this.apply_root_outcome_resolved(outcome, identity, cx);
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
        let next_identity = match &outcome {
            FilesRootOutcome::Root(root) => Some(ResolvedRootIdentity::from_root_lexical(
                self.target.clone(),
                root,
                next_normalized,
            )),
            _ => None,
        };
        self.sync_root_identity(outcome, next_identity, cx);
    }

    pub(crate) fn sync_root_identity(
        &mut self,
        outcome: FilesRootOutcome,
        next_identity: Option<ResolvedRootIdentity>,
        cx: &mut Context<Self>,
    ) {
        match (&outcome, &self.root) {
            (FilesRootOutcome::Root(next), Some(current))
                if same_resolved_roots(
                    self.root_identity.as_ref(),
                    &current.path,
                    next_identity.as_ref(),
                    &next.path,
                ) =>
            {
                if next_identity.is_some()
                    && (self.root_identity.is_none()
                        || self
                            .root_identity
                            .as_ref()
                            .is_some_and(|cur| cur.checkout_top_key.is_none())
                            && next_identity
                                .as_ref()
                                .is_some_and(|n| n.checkout_top_key.is_some()))
                {
                    self.root_identity = next_identity;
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
        self.apply_root_outcome_resolved(outcome, next_identity, cx);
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
        let identity = match &outcome {
            FilesRootOutcome::Root(root) => Some(ResolvedRootIdentity::from_root_lexical(
                self.target.clone(),
                root,
                None,
            )),
            _ => None,
        };
        self.apply_root_outcome_resolved(outcome, identity, cx);
    }

    pub(super) fn apply_root_outcome_resolved(
        &mut self,
        outcome: FilesRootOutcome,
        next_identity: Option<ResolvedRootIdentity>,
        cx: &mut Context<Self>,
    ) {
        let same = match (&outcome, &self.root) {
            (FilesRootOutcome::Root(next), Some(current)) => same_resolved_roots(
                self.root_identity.as_ref(),
                &current.path,
                next_identity.as_ref(),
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
            self.event_cursor.reset();
            self.changes_refresh_interrupted = false;
            self.clear_flush_tokens();
        }
        match outcome {
            FilesRootOutcome::Root(next_root) => {
                let next_root_path = next_root.path.clone();
                let next_identity = next_identity
                    .or_else(|| same.then(|| self.root_identity.clone()).flatten())
                    .or_else(|| {
                        Some(ResolvedRootIdentity::from_root_lexical(
                            self.target.clone(),
                            &next_root,
                            None,
                        ))
                    });
                let next_root_norm = next_identity
                    .as_ref()
                    .and_then(|id| id.watch_normalized.clone());
                if same {
                    self.root = Some(next_root);
                    self.root_identity = next_identity;
                    self.read_again_after_resolve(cx);
                    self.refresh_uncommitted_paths(true, cx);
                    if self.target.is_local() {
                        self.reconcile_outside_tabs_for_root(next_root_path, next_root_norm, cx);
                    }
                } else {
                    self.reset_root_tabs(None, cx);
                    self.status = None;
                    self.status_stale = true;
                    self.invalidate_uncommitted_state();
                    self.root = Some(next_root);
                    self.root_identity = next_identity;
                    if let Some(saved) = self.pending_restore.take() {
                        self.apply_saved_state(saved, cx);
                    }
                    self.read_again_after_resolve(cx);
                    if self.target.is_local() {
                        self.reconcile_outside_tabs_for_root(next_root_path, next_root_norm, cx);
                    }
                    self.notify_owner(cx);
                }
            }
            FilesRootOutcome::ChooseFolder
            | FilesRootOutcome::Missing { .. }
            | FilesRootOutcome::WslStopped { .. } => {
                self.root = None;
                self.root_identity = None;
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
        if !self.target.is_local() {
            return;
        }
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
                let resolved_key = LogicalRootKey::local_normalized(&resolved_root_norm);
                if this.generation != generation || !this.matches_event_root(&resolved_key) {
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn set_status_snapshot_for_key(
        &mut self,
        root_key: &LogicalRootKey,
        status: Arc<PreparedStatus>,
        watch_id: u64,
        flush_seq: Option<u64>,
        initial: bool,
        from_rpc: bool,
        cx: &mut Context<Self>,
    ) {
        if self.matches_event_root(root_key) {
            self.apply_status(status, watch_id, flush_seq, initial, from_rpc, cx);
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
        if !self.matches_root_path(root) {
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

    /// Reserves a watch-status request sequence when `ChangesView` owns the
    /// watch and `Resync` requires refreshing this viewer's status even when
    /// it was previously fresh.
    pub(crate) fn begin_changes_rail_resync_status(
        &mut self,
        root: &Path,
        rewatch: bool,
    ) -> Option<u64> {
        if !self.shown || !self.has_tabs() || !self.changes_rail_shown {
            return None;
        }
        if !self.matches_root_path(root) {
            return None;
        }
        self.status_stale = true;
        if rewatch {
            self.event_cursor.reset();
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
        if self.matches_root_path(root) {
            self.apply_status(status, 0, None, true, true, cx);
            self.notify_owner(cx);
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

    pub(super) fn watch_target(&self) -> Option<WatchTargetRoot> {
        if let Some(identity) = &self.root_identity {
            return Some(identity.watch_target());
        }
        self.root_path()
            .map(|path| WatchTargetRoot::for_target_lexical(self.target.clone(), path))
    }

    pub(super) fn watch_key(&self) -> Option<LogicalRootKey> {
        self.watch_target().map(|target_root| target_root.key)
    }

    fn watched_root_changed(&mut self, cx: &mut Context<Self>) {
        let wanted_key = self.watch_target().map(|target_root| target_root.key);
        if !self.watch.desired_matches_key(wanted_key.as_ref()) {
            self.unwatch();
        }
        self.sync_watch(cx);
    }

    fn unwatch(&mut self) {
        self.watch_status_seq += 1;
        self.watch_status_in_flight = None;
        self.event_cursor.reset();
        self.clear_flush_tokens();
        self.watch.set_desired(None);
    }

    pub(super) fn sync_watch(&mut self, cx: &mut Context<Self>) {
        let wanted = (self.shown && self.has_tabs() && !self.rail_watches)
            .then(|| self.watch_target())
            .flatten();
        let wanted_key = wanted.as_ref().map(|target_root| &target_root.key);
        if self.watch.desired_matches_key(wanted_key) && !self.watch.needs_reconcile() {
            return;
        }
        if !self.watch.desired_matches_key(wanted_key) {
            self.unwatch();
        }
        let Some(target_root) = wanted else {
            return;
        };
        let sync = self.watch.set_desired(Some(target_root));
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
                WatchSync::Confirmed {
                    target_root,
                    client,
                } => Some((target_root.path, client)),
                WatchSync::Pending(ready) => match ready.await {
                    Ok(WatchOutcome::Acquired {
                        target_root,
                        client,
                    }) => Some((target_root.path, client)),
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
                    this.apply_status(status, 0, None, true, true, cx);
                    this.notify_owner(cx);
                }
            });
        })
        .detach();
    }

    fn fetch_fresh_status(&mut self, root: PathBuf, cx: &mut Context<Self>) {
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
                    this.delivered_fresh_status = Some(status.clone());
                }
                this.finish_watch_status_request(status_seq);
                if this.generation == generation && this.watch_status_seq == status_seq {
                    this.apply_status(status, 0, None, false, true, cx);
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
        from_rpc: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .status
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &status))
        {
            let was_stale = self.status_stale;
            if from_rpc || !initial || self.watch_status_in_flight.is_none() {
                self.status_stale = false;
            }
            if was_stale && !self.status_stale {
                self.notify_owner(cx);
                cx.notify();
            }
            return;
        }
        let has_fresh = !self.status_stale && self.status.is_some();
        if !from_rpc
            && !self
                .event_cursor
                .accept_status(watch_id, flush_seq, initial, has_fresh)
        {
            return;
        }
        if initial
            && !self.status_stale
            && self
                .status
                .as_ref()
                .is_some_and(|cur| cur.status == status.status)
        {
            if from_rpc {
                self.watch_status_seq += 1;
                self.watch_status_in_flight = None;
            }
            return;
        }
        let was_stale = self.status_stale;
        self.status = Some(status);
        if from_rpc || !initial {
            self.status_stale = false;
            self.watch_status_seq += 1;
            self.watch_status_in_flight = None;
        } else {
            // Leave `watch_status_seq` and `watch_status_in_flight` intact so a
            // delayed `initial: true` event from an older watcher never cancels
            // an in-flight `files_watched_status` from a newer watcher.
            self.status_stale = self.watch_status_in_flight.is_some();
        }
        if was_stale && !self.status_stale {
            self.notify_owner(cx);
        }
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
            FilesEvent::Changed {
                target,
                root_key,
                changed,
            } => {
                if target != &self.target || !self.matches_event_root(root_key) {
                    return;
                }
                if !self
                    .event_cursor
                    .accept_changed(changed.watch_id, changed.flush_seq)
                {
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
                target,
                root_key,
                status,
                watch_id,
                flush_seq,
                initial,
                ..
            } => {
                if target != &self.target || !self.matches_event_root(root_key) {
                    return;
                }
                if !self.shown {
                    self.invalidate_uncommitted_state();
                    return;
                }
                self.apply_status(status.clone(), *watch_id, *flush_seq, *initial, false, cx);
                if self.watch.desired_root().is_some() {
                    self.notify_owner(cx);
                }
            }
            FilesEvent::Viewed {
                target,
                checkout_top_key,
                checkout_top_normalized,
                viewed,
            } => {
                if target == &self.target && self.shown {
                    self.apply_viewed_event(
                        checkout_top_key,
                        checkout_top_normalized.as_deref(),
                        viewed,
                        cx,
                    );
                }
            }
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
            FilesEvent::Resync { target, rewatch } => {
                if self.context.remote || target != &self.target {
                    return;
                }
                self.invalidate_uncommitted_state();
                if *rewatch {
                    self.event_cursor.reset();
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
                        .then(|| self.watch_target())
                        .flatten();
                    let sync = self.watch.on_reconnect_with_desired(wanted);
                    if !matches!(sync, WatchSync::Idle) {
                        self.status_stale = true;
                        self.fetch_watched_status_after(sync, cx);
                    } else if self.rail_watches && self.changes_rail_shown {
                        // ChangesView sequences `begin_changes_rail_resync_status`
                        // after its own watch reconnect so both hub delivery orders
                        // share one fresh sequenced status read.
                        self.status_stale = true;
                    } else {
                        self.status_stale = true;
                        self.watch_status_seq += 1;
                        self.watch_status_in_flight = None;
                    }
                } else if let Some(root) = self.watch.desired_path() {
                    self.fetch_fresh_status(root, cx);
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
    /// or resizing any outer split, updating `file_tree_width` as the default for newly
    /// opened panes and returning the clamped width for the dragged pane.
    pub(crate) fn resize_peer_tree(
        &mut self,
        tree: f32,
        total_pane_width: f32,
        cx: &mut Context<Self>,
    ) -> f32 {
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
        tree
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
