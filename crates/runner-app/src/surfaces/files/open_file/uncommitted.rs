use super::*;

impl UnifiedViewer {
    pub(super) fn reprobe_working_tree_exists(&mut self, key: TabKey, cx: &mut Context<Self>) {
        if key.is_outside() {
            return;
        }
        let Some(root) = self.root_path().map(PathBuf::from) else {
            return;
        };
        let relative = key.path.clone();
        self.request(
            cx,
            move |client| {
                Ok(matches!(
                    client.files_read(&root, &relative, false, None),
                    Ok(FileContent::Missing)
                ))
            },
            move |this, result, cx| {
                if let Ok(missing) = result
                    && let Some(doc) = this.docs.get_mut(&key)
                    && doc.working_tree_missing != Some(missing)
                {
                    doc.working_tree_missing = Some(missing);
                    cx.notify();
                }
            },
        );
    }

    // ── Uncommitted Paths & Diff Loading ───────────────────────────────

    pub(super) fn clear_uncommitted_path(&mut self, path: &str) {
        if let Some(files) = &mut self.uncommitted_files {
            files.remove(path);
        }
    }

    pub(super) fn ensure_uncommitted_paths(&mut self, cx: &mut Context<Self>) {
        if self.uncommitted_files.is_none() && self.root.is_some() {
            self.refresh_uncommitted_paths(false, cx);
        }
    }

    pub(crate) fn refresh_uncommitted_paths(
        &mut self,
        refresh_active_diffs: bool,
        cx: &mut Context<Self>,
    ) {
        self.refresh_uncommitted_paths_with(refresh_active_diffs, None, cx);
    }

    pub(super) fn refresh_uncommitted_paths_with(
        &mut self,
        refresh_active_diffs: bool,
        flush_token: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) {
        self.changes_refresh_interrupted = false;
        if !self.has_tabs() {
            self.invalidate_uncommitted_state();
            return;
        }
        let Some(root) = &self.root else {
            return;
        };
        if root.git.is_none() {
            self.uncommitted_files = Some(HashMap::new());
            self.reconcile_diff_tabs(false, None, true, flush_token, cx);
            return;
        }
        self.uncommitted_seq += 1;
        let seq = self.uncommitted_seq;
        let started_viewed_rev = self.viewed_revision;
        let root_path = root.path.clone();
        #[cfg(test)]
        let hold_rx = {
            self.uncommitted_list_launches += 1;
            self.hold_uncommitted_lists.then(|| {
                let (tx, rx) = futures::channel::oneshot::channel();
                self.held_uncommitted_lists.push(tx);
                rx
            })
        };
        let client = self.client.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move {
            client.changes_files(&root_path, &ChangesTarget::Uncommitted, None)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            #[cfg(test)]
            if let Some(rx) = hold_rx {
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation || this.uncommitted_seq != seq {
                    return;
                }
                if let Ok(files) = result {
                    this.uncommitted_applied_seq += 1;
                    this.uncommitted_files = Some(
                        files
                            .files
                            .into_iter()
                            .map(|entry| (entry.path.clone(), entry))
                            .collect(),
                    );
                    this.reconcile_diff_tabs(
                        refresh_active_diffs,
                        Some(started_viewed_rev),
                        true,
                        flush_token,
                        cx,
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Refreshes open non-`Uncommitted` tabs (`All changes` / commit) against daemon
    /// via composite `changes_snapshot`:
    /// - `branch_only = true`: live `FilesEvent::Status` / `FilesEvent::Viewed` path. Resolves
    ///   the current branch and its saved/effective base via `changes_snapshot` + settings (matching
    ///   `ChangesView::load_snapshot_inner`) so branch checkouts and moving comparison refs update
    ///   branch metadata, comparison base, `Loaded <-> NoChanges`, and authoritative viewed flags
    ///   while `Files` or `Sessions` is active.
    /// - `branch_only = false`: reconnect (`FilesEvent::Resync`) or re-show after hidden
    ///   (also refreshes authoritative viewed marks across open `Commit` tabs).
    pub(super) fn refresh_non_uncommitted_targets(
        &mut self,
        branch_only: bool,
        cx: &mut Context<Self>,
    ) {
        self.refresh_non_uncommitted_targets_with(branch_only, None, cx);
    }

    pub(super) fn refresh_non_uncommitted_targets_with(
        &mut self,
        branch_only: bool,
        flush_token: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) {
        struct BranchRefresh {
            branch_name: Option<String>,
            effective_base: Option<String>,
            resolved_base: Option<String>,
            has_head: bool,
            files: Option<Vec<ChangedFile>>,
        }

        let Some(root) = &self.root else {
            return;
        };
        if root.git.is_none() {
            return;
        }
        let has_branch_tabs = self.docs.keys().any(|k| k.target == SelectedTarget::Branch);
        let mut commit_ids: Vec<String> = Vec::new();
        if !branch_only {
            for key in self.docs.keys() {
                if let SelectedTarget::Commit(id) = &key.target
                    && !commit_ids.contains(id)
                {
                    commit_ids.push(id.clone());
                }
            }
        }
        if !has_branch_tabs && commit_ids.is_empty() {
            return;
        }
        let settings_snapshot = super::settings(cx).cloned();
        let initial_base = self
            .docs
            .iter()
            .find(|(k, _)| k.target == SelectedTarget::Branch)
            .and_then(|(k, d)| d.expected_base(k).map(str::to_owned));
        self.non_uncommitted_seq += 1;
        let seq = self.non_uncommitted_seq;
        let started_viewed_rev = self.viewed_revision;
        let root_path = root.path.clone();
        #[cfg(test)]
        let hold_rx = self.hold_non_uncommitted_refreshes.then(|| {
            let (tx, rx) = futures::channel::oneshot::channel();
            self.held_non_uncommitted_refreshes.push(tx);
            rx
        });
        let client = self.client.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move {
            let Ok(mut snapshot) = client.changes_snapshot(
                &root_path,
                initial_base.as_deref(),
                false,
                has_branch_tabs,
                &commit_ids,
            ) else {
                return (None, Vec::new());
            };
            let commit_results: Vec<(SelectedTarget, Vec<ChangedFile>)> = snapshot
                .commit_files
                .into_iter()
                .map(|(id, files)| (SelectedTarget::Commit(id), files.files))
                .collect();
            let branch_refresh = if has_branch_tabs {
                let wanted_base = settings_snapshot
                    .as_ref()
                    .and_then(|s| {
                        s.changes_base(
                            &snapshot.commits.checkout_top,
                            snapshot.commits.branch.as_deref(),
                        )
                    })
                    .map(str::to_owned);
                let retry_ok = if wanted_base != initial_base {
                    match client.changes_snapshot(
                        &root_path,
                        wanted_base.as_deref(),
                        false,
                        true,
                        &[],
                    ) {
                        Ok(refreshed) => {
                            snapshot.commits = refreshed.commits;
                            snapshot.branch = refreshed.branch;
                            true
                        }
                        Err(_) => false,
                    }
                } else {
                    true
                };
                retry_ok.then(|| {
                    let effective_base = (!snapshot.commits.base_missing)
                        .then_some(wanted_base.as_deref())
                        .flatten()
                        .map(str::to_owned);
                    let resolved_base = snapshot
                        .commits
                        .base
                        .clone()
                        .or_else(|| snapshot.commits.auto_base.clone());
                    BranchRefresh {
                        branch_name: snapshot.commits.branch,
                        effective_base,
                        resolved_base,
                        has_head: snapshot.commits.head_commit.is_some(),
                        files: snapshot.branch.map(|f| f.files),
                    }
                })
            } else {
                None
            };
            (branch_refresh, commit_results)
        });
        cx.spawn(async move |this, cx| {
            let (branch_refresh, commit_results) = task.await;
            #[cfg(test)]
            if let Some(rx) = hold_rx {
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation || this.non_uncommitted_seq != seq {
                    return;
                }
                let mut to_reload: Vec<(TabKey, bool, Option<DiffMetaKey>)> = Vec::new();
                let mut to_load_hunks: Vec<(TabKey, bool)> = Vec::new();
                let mut changed = false;

                if let Some(branch) = branch_refresh {
                    let branch_keys: Vec<TabKey> = this
                        .docs
                        .keys()
                        .filter(|k| k.target == SelectedTarget::Branch)
                        .cloned()
                        .collect();
                    for key in branch_keys {
                        let Some(doc) = this.docs.get_mut(&key) else {
                            continue;
                        };
                        let prev_base = doc.expected_base(&key).map(str::to_owned);
                        let base_changed = prev_base != branch.effective_base
                            || (branch.effective_base.is_none()
                                && branch.resolved_base.is_some()
                                && doc.resolved_base != branch.resolved_base);
                        if doc.branch_name != branch.branch_name
                            || !doc.branch_known
                            || doc.resolved_base != branch.resolved_base
                            || doc.diff_base != branch.effective_base
                            || doc.has_head != branch.has_head
                        {
                            changed = true;
                        }
                        doc.diff_base = branch.effective_base.clone();
                        doc.resolved_base = branch.resolved_base.clone();
                        doc.branch_name = branch.branch_name.clone();
                        doc.branch_known = true;
                        doc.has_head = branch.has_head;

                        let Some(files) = branch.files.as_ref() else {
                            continue;
                        };
                        if let Some(entry) = files.iter().find(|f| f.path == key.path) {
                            let entry_key = DiffMetaKey::from_entry(
                                &key.target,
                                branch.effective_base.as_deref(),
                                entry,
                            );
                            if doc.apply_list_entry_viewed(
                                entry,
                                started_viewed_rev,
                                &mut this.viewed_revision,
                                cx,
                            ) {
                                changed = true;
                            }
                            let matches_loaded = !base_changed
                                && entry_key.has_blobs()
                                && matches!(
                                    &doc.diff,
                                    FileTabDiff::Loaded(loaded)
                                        if DiffMetaKey::from_loaded(loaded) == entry_key
                                );
                            if matches_loaded {
                                doc.invalidate_conflicting_diff_flight(&entry_key, flush_token);
                            } else {
                                let same_flush_in_flight = !base_changed
                                    && doc.diff_reading
                                    && flush_token.is_some()
                                    && doc.diff_started_flush == flush_token
                                    && doc.diff_reading_meta.as_ref().is_none_or(|m| {
                                        m.status == entry_key.status
                                            && m.conflicted == entry_key.conflicted
                                            && m.base == entry_key.base
                                    });
                                if doc.mode == DocMode::Diff {
                                    if base_changed {
                                        doc.diff = FileTabDiff::Loading;
                                        doc.hunk_lines.clear();
                                        doc.hunk_blobs = None;
                                    }
                                    let same_meta_in_flight = !base_changed
                                        && doc.diff_reading
                                        && entry_key.has_blobs()
                                        && doc.diff_reading_meta.as_ref() == Some(&entry_key);
                                    if (!same_flush_in_flight && !same_meta_in_flight)
                                        || base_changed
                                        || matches!(
                                            doc.diff,
                                            FileTabDiff::NoChanges
                                                | FileTabDiff::Idle
                                                | FileTabDiff::Failed(_)
                                        )
                                    {
                                        to_reload.push((key, base_changed, Some(entry_key)));
                                    }
                                } else if !same_flush_in_flight || base_changed {
                                    doc.diff = FileTabDiff::Idle;
                                    doc.diff_reading = false;
                                    doc.diff_reading_meta = None;
                                    doc.diff_started_flush = None;
                                    doc.diff_read += 1;
                                    let entry_blobs =
                                        (entry.old_blob_id.clone(), entry.new_blob_id.clone());
                                    if base_changed {
                                        doc.hunk_lines.clear();
                                        doc.hunk_blobs = None;
                                        doc.hunk_reading = false;
                                        doc.hunk_reading_blobs = None;
                                        doc.hunk_started_flush = None;
                                        doc.hunk_read += 1;
                                        to_load_hunks.push((key, true));
                                    } else if doc.hunk_blobs.as_ref() != Some(&entry_blobs) {
                                        doc.hunk_lines.clear();
                                        doc.hunk_blobs = None;
                                        to_load_hunks.push((key, false));
                                    }
                                }
                            }
                        } else {
                            doc.hint_status = None;
                            doc.hint_counts = None;
                            doc.hint_viewed = None;
                            doc.hint_old_blob_id = None;
                            doc.hint_new_blob_id = None;
                            doc.viewed_stale = false;
                            doc.hunk_lines.clear();
                            doc.hunk_blobs = None;
                            doc.hunk_reading = false;
                            doc.hunk_reading_blobs = None;
                            doc.hunk_started_flush = None;
                            doc.hunk_read += 1;
                            doc.diff = if doc.mode == DocMode::Diff {
                                FileTabDiff::NoChanges
                            } else {
                                FileTabDiff::Idle
                            };
                            doc.diff_reading = false;
                            doc.diff_reading_meta = None;
                            doc.diff_started_flush = None;
                            doc.diff_read += 1;
                            changed = true;
                        }
                    }
                }

                for (target, files) in commit_results {
                    let matching_keys: Vec<TabKey> = this
                        .docs
                        .keys()
                        .filter(|k| k.target == target)
                        .cloned()
                        .collect();
                    for key in matching_keys {
                        let Some(doc) = this.docs.get_mut(&key) else {
                            continue;
                        };
                        if let Some(entry) = files.iter().find(|f| f.path == key.path)
                            && doc.apply_list_entry_viewed(
                                entry,
                                started_viewed_rev,
                                &mut this.viewed_revision,
                                cx,
                            )
                        {
                            changed = true;
                        }
                    }
                }
                for (key, force, meta) in to_reload {
                    this.load_tab_diff_with(key, force, flush_token, meta, cx);
                }
                for (key, force_hunks) in to_load_hunks {
                    this.load_code_hunks_with(key, force_hunks, flush_token, cx);
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
