use super::*;

struct SnapshotPayload {
    commits: ChangesCommits,
    checkout_top_key: LogicalRootKey,
    wanted_base: Option<String>,
    uncommitted: ChangesFiles,
    branch: ChangesFiles,
    commit_files: Option<(String, ChangesFiles)>,
}

fn check_local_root_missing_off_thread(target: &FilesTarget, root_path: &Path) -> bool {
    super::root::probe_local_dir_missing_off_thread(target, root_path)
}

impl ChangesView {
    pub(super) fn load_snapshot(&mut self, cx: &mut Context<Self>) {
        self.load_snapshot_with_flush(true, true, true, None, cx);
    }

    pub(super) fn load_snapshot_inner(
        &mut self,
        reload_same_diff: bool,
        clear_error: bool,
        allow_preview_replace: bool,
        cx: &mut Context<Self>,
    ) {
        self.load_snapshot_with_flush(
            reload_same_diff,
            clear_error,
            allow_preview_replace,
            None,
            cx,
        );
    }

    pub(super) fn load_snapshot_with_flush(
        &mut self,
        reload_same_diff: bool,
        clear_error: bool,
        allow_preview_replace: bool,
        flush_token: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) {
        let settings_snapshot = files::settings(cx).cloned();
        let (root_path, known_top_and_branch, commit_ids, seq, files_seq) = {
            let mut prepare = || -> Option<_> {
                let Body::Root(state) = &mut self.body else {
                    return None;
                };
                if state.in_flight_snapshot_seq.is_some() {
                    match &mut state.pending_snapshot {
                        Some(pending) => {
                            pending.reload_same_diff |= reload_same_diff;
                            pending.clear_error |= clear_error;
                            pending.allow_preview_replace |= allow_preview_replace;
                            pending.flush_token = flush_token;
                        }
                        None => {
                            state.pending_snapshot = Some(PendingSnapshot {
                                reload_same_diff,
                                clear_error,
                                allow_preview_replace,
                                flush_token,
                            });
                        }
                    }
                    return None;
                }
                state.snapshot_seq += 1;
                state.files_seq += 1;
                let seq = state.snapshot_seq;
                let files_seq = state.files_seq;
                state.in_flight_snapshot_seq = Some(seq);
                let root_path = state.root.path.clone();
                let known_top_and_branch = state
                    .commits
                    .as_ref()
                    .map(|c| (c.checkout_top.clone(), c.branch.clone()))
                    .or_else(|| {
                        state
                            .root
                            .git
                            .as_ref()
                            .map(|g| (g.top.clone(), g.branch.clone()))
                    });
                let commit_ids: Vec<String> = match &state.selected_target {
                    SelectedTarget::Commit(id) => vec![id.clone()],
                    _ => Vec::new(),
                };
                Some((root_path, known_top_and_branch, commit_ids, seq, files_seq))
            };
            #[cfg(test)]
            let prepared = if self.assert_no_foreground_canon {
                runner_core::app_paths::test_hooks::assert_no_fs_syscalls(prepare)
            } else {
                prepare()
            };
            #[cfg(not(test))]
            let prepared = prepare();
            let Some(prepared) = prepared else {
                return;
            };
            prepared
        };
        #[cfg(test)]
        let hold_rx = {
            self.snapshot_launches
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.hold_snapshots.then(|| {
                let (tx, rx) = futures::channel::oneshot::channel();
                self.held_snapshots.push(tx);
                rx
            })
        };
        let client = self.client.clone();
        let target = self.target.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move {
            let load = || -> Result<SnapshotPayload, ClientError> {
                let initial_base = known_top_and_branch.and_then(|(top, branch)| {
                    settings_snapshot
                        .as_ref()?
                        .changes_base(&top, branch.as_deref())
                        .map(str::to_owned)
                });
                let first = client.changes_snapshot(
                    &root_path,
                    initial_base.as_deref(),
                    true,
                    true,
                    &commit_ids,
                )?;
                let wanted_base = settings_snapshot
                    .as_ref()
                    .and_then(|s| {
                        s.changes_base(&first.commits.checkout_top, first.commits.branch.as_deref())
                    })
                    .map(str::to_owned);
                let (commits, uncommitted, branch, commit_files) = if wanted_base != initial_base {
                    let refreshed = client.changes_snapshot(
                        &root_path,
                        wanted_base.as_deref(),
                        false,
                        true,
                        &commit_ids,
                    )?;
                    let uncommitted = first.uncommitted.unwrap_or_else(|| ChangesFiles {
                        checkout_top: refreshed.commits.checkout_top.clone(),
                        files: Vec::new(),
                        totals: ChangesTotals::default(),
                    });
                    let branch = refreshed.branch.unwrap_or_else(|| ChangesFiles {
                        checkout_top: refreshed.commits.checkout_top.clone(),
                        files: Vec::new(),
                        totals: ChangesTotals::default(),
                    });
                    let commit_files = refreshed
                        .commit_files
                        .into_iter()
                        .find(|(id, _)| refreshed.commits.commits.iter().any(|c| &c.id == id));
                    (refreshed.commits, uncommitted, branch, commit_files)
                } else {
                    let uncommitted = first.uncommitted.unwrap_or_else(|| ChangesFiles {
                        checkout_top: first.commits.checkout_top.clone(),
                        files: Vec::new(),
                        totals: ChangesTotals::default(),
                    });
                    let branch = first.branch.unwrap_or_else(|| ChangesFiles {
                        checkout_top: first.commits.checkout_top.clone(),
                        files: Vec::new(),
                        totals: ChangesTotals::default(),
                    });
                    let commit_files = first
                        .commit_files
                        .into_iter()
                        .find(|(id, _)| first.commits.commits.iter().any(|c| &c.id == id));
                    (first.commits, uncommitted, branch, commit_files)
                };
                let (checkout_top_key, _) =
                    LogicalRootKey::for_target_off_thread(target.clone(), &commits.checkout_top);
                Ok(SnapshotPayload {
                    commits,
                    checkout_top_key,
                    wanted_base,
                    uncommitted,
                    branch,
                    commit_files,
                })
            };
            match load() {
                Ok(payload) => Ok(payload),
                Err(error) => {
                    let dir_missing = check_local_root_missing_off_thread(&target, &root_path);
                    Err((error, dir_missing))
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            #[cfg(test)]
            if let Some(rx) = hold_rx {
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.apply_snapshot(
                        seq,
                        files_seq,
                        reload_same_diff,
                        clear_error,
                        allow_preview_replace,
                        flush_token,
                        result,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn launch_pending_snapshot(&mut self, cx: &mut Context<Self>) {
        if !self.shown {
            return;
        }
        let pending = match &mut self.body {
            Body::Root(state) if state.in_flight_snapshot_seq.is_none() => {
                state.pending_snapshot.take()
            }
            _ => None,
        };
        if let Some(pending) = pending {
            self.load_snapshot_with_flush(
                pending.reload_same_diff,
                pending.clear_error,
                pending.allow_preview_replace,
                pending.flush_token,
                cx,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_snapshot(
        &mut self,
        seq: u64,
        files_seq: u64,
        reload_same_diff: bool,
        clear_error: bool,
        allow_preview_replace: bool,
        flush_token: Option<(u64, u64)>,
        result: Result<SnapshotPayload, (ClientError, bool)>,
        cx: &mut Context<Self>,
    ) {
        let is_current = match &mut self.body {
            Body::Root(state) => {
                if state.in_flight_snapshot_seq == Some(seq) {
                    state.in_flight_snapshot_seq = None;
                }
                self.shown && seq >= state.snapshot_seq
            }
            _ => false,
        };
        if !is_current {
            self.launch_pending_snapshot(cx);
            return;
        }
        let payload = match result {
            Ok(payload) => payload,
            Err((error, dir_missing)) => {
                let msg = error.to_string();
                if self.recover_from_root_error(&msg, dir_missing, cx) {
                    return;
                }
                self.error = Some(msg.into());
                cx.notify();
                self.launch_pending_snapshot(cx);
                return;
            }
        };
        let target = self.target.clone();
        let fallback_top_key = self
            .root_identity
            .as_ref()
            .and_then(|id| id.checkout_top_key.clone());
        let Body::Root(state) = &mut self.body else {
            return;
        };
        if clear_error {
            self.error = None;
        }
        let prev_top_key = state
            .commits_checkout_top_key
            .clone()
            .or(fallback_top_key)
            .or_else(|| {
                state
                    .commits
                    .as_ref()
                    .map(|c| LogicalRootKey::for_target_lexical(target.clone(), &c.checkout_top))
            })
            .or_else(|| {
                state
                    .root
                    .git
                    .as_ref()
                    .map(|g| LogicalRootKey::for_target_lexical(target.clone(), &g.top))
            });
        let prev_branch = state
            .commits
            .as_ref()
            .map(|c| c.branch.clone())
            .or_else(|| state.root.git.as_ref().map(|g| g.branch.clone()));
        let new_top_and_branch = (
            payload.commits.checkout_top.clone(),
            payload.commits.branch.clone(),
        );
        let branch_changed = prev_top_key
            .as_ref()
            .is_some_and(|prev_key| prev_key != &payload.checkout_top_key)
            || prev_branch
                .as_ref()
                .is_some_and(|prev| prev != &new_top_and_branch.1);
        let mut forget_missing_base: Option<(PathBuf, Option<String>)> = None;
        if payload.commits.base_missing {
            if let Some(missing_ref) = payload.wanted_base.clone() {
                state.missing_base_notice = Some(missing_ref);
                state.chosen_base = None;
                forget_missing_base = Some(new_top_and_branch);
            } else if branch_changed {
                state.missing_base_notice = None;
                state.chosen_base = None;
            }
        } else {
            if branch_changed
                || payload.wanted_base.is_some()
                || payload.wanted_base != state.chosen_base
            {
                state.missing_base_notice = None;
            }
            state.chosen_base = payload.wanted_base;
        }
        let uncommitted_count = payload.uncommitted.files.len();
        let branch_count = if has_all_changes(&payload.commits) {
            payload.branch.files.len()
        } else {
            0
        };
        let prev_target = state.selected_target.clone();
        let prev_files_seq = state.files_seq;
        let force_uncommitted = std::mem::take(&mut self.force_uncommitted_on_load);
        let next_target = if force_uncommitted {
            state.initial_target_chosen = true;
            SelectedTarget::Uncommitted
        } else if !state.initial_target_chosen {
            state.initial_target_chosen = true;
            choose_initial_target(&payload.commits, uncommitted_count)
        } else {
            reconcile_target(&state.selected_target, &payload.commits, uncommitted_count)
        };

        let (active_files_opt, inactive_targets) = match &next_target {
            SelectedTarget::Uncommitted => (
                Some(payload.uncommitted),
                vec![(SelectedTarget::Branch, payload.branch)],
            ),
            SelectedTarget::Branch => (
                Some(payload.branch),
                vec![(SelectedTarget::Uncommitted, payload.uncommitted)],
            ),
            SelectedTarget::Commit(id) => (
                payload
                    .commit_files
                    .filter(|(loaded_id, _)| loaded_id == id)
                    .map(|(_, files)| files),
                vec![
                    (SelectedTarget::Uncommitted, payload.uncommitted),
                    (SelectedTarget::Branch, payload.branch),
                ],
            ),
        };

        state.commits = Some(payload.commits);
        state.commits_checkout_top_key = Some(payload.checkout_top_key);
        state.uncommitted_count = uncommitted_count;
        state.branch_count = branch_count;
        state.selected_target = next_target.clone();
        self.status_stale = false;
        if let Some((top, branch)) = forget_missing_base {
            crate::app_store::global_app_store(cx).update(cx, |store, cx| {
                store.update_settings(
                    |settings| settings.set_changes_base(&top, branch.as_deref(), None),
                    true,
                    cx,
                );
            });
        }
        if self.base_picker.is_some() {
            self.rebuild_base_picker();
        }
        if self.checkout_picker.is_some() {
            self.rebuild_checkout_picker(cx);
        }
        if files_seq < prev_files_seq && next_target == prev_target && active_files_opt.is_none() {
            self.reconcile_inactive_targets(inactive_targets, flush_token, cx);
            cx.notify();
            self.launch_pending_snapshot(cx);
            return;
        }
        let active_files = active_files_opt.unwrap_or_else(|| {
            let Body::Root(state) = &self.body else {
                unreachable!()
            };
            ChangesFiles {
                checkout_top: state
                    .commits
                    .as_ref()
                    .map(|c| c.checkout_top.clone())
                    .unwrap_or_default(),
                files: Vec::new(),
                totals: ChangesTotals::default(),
            }
        });
        if let Body::Root(state) = &mut self.body {
            state.files_seq += 1;
        }
        self.apply_files_list(
            active_files,
            reload_same_diff && files_seq >= prev_files_seq,
            allow_preview_replace && files_seq >= prev_files_seq,
            flush_token,
            cx,
        );
        self.reconcile_inactive_targets(inactive_targets, flush_token, cx);
        self.launch_pending_snapshot(cx);
    }

    fn reconcile_inactive_targets(
        &mut self,
        inactive: Vec<(SelectedTarget, ChangesFiles)>,
        flush_token: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) {
        if inactive.is_empty() {
            return;
        }
        let tree_mode = files::settings(cx).is_some_and(|s| s.changes_tree_view);
        let Some((root_path, chosen_base, resolved_base, branch_name, has_head)) = (match &self.body
        {
            Body::Root(state) => {
                let resolved_base = state
                    .commits
                    .as_ref()
                    .and_then(|c| c.base.clone().or_else(|| c.auto_base.clone()));
                let branch_name = state
                    .commits
                    .as_ref()
                    .and_then(|c| c.branch.clone())
                    .or_else(|| state.root.git.as_ref().and_then(|g| g.branch.clone()));
                let has_head = state.commits.as_ref().map_or_else(
                    || state.root.git.as_ref().is_some_and(|g| g.commit.is_some()),
                    |c| c.head_commit.is_some(),
                );
                Some((
                    state.root.path.clone(),
                    state.chosen_base.clone(),
                    resolved_base,
                    branch_name,
                    has_head,
                ))
            }
            _ => None,
        }) else {
            return;
        };
        self.viewer.update(cx, |viewer, cx| {
            for (target, mut changes_files) in inactive {
                changes_files.files.sort_by(|a, b| a.path.cmp(&b.path));
                viewer.reconcile_changes_files(
                    &root_path,
                    &target,
                    chosen_base.as_deref(),
                    resolved_base.as_deref(),
                    branch_name.as_deref(),
                    has_head,
                    &changes_files.files,
                    &[],
                    tree_mode,
                    false,
                    false,
                    flush_token,
                    cx,
                );
            }
        });
    }

    pub(super) fn select_target(&mut self, target: SelectedTarget, cx: &mut Context<Self>) {
        let Body::Root(state) = &mut self.body else {
            return;
        };
        if state.selected_target == target {
            return;
        }
        state.selected_target = target.clone();
        state.selected_path = None;
        state.highlighted_list_row = 0;
        state.files_seq += 1;
        let files_seq = state.files_seq;
        let root_path = state.root.path.clone();
        let chosen_base = matches!(target, SelectedTarget::Branch)
            .then(|| state.chosen_base.clone())
            .flatten();
        let proto = target.to_protocol();
        let files_target = self.target.clone();
        self.request(
            cx,
            move |client| match client.changes_files(&root_path, &proto, chosen_base.as_deref()) {
                Ok(files) => Ok(Ok(files)),
                Err(error) => {
                    let dir_missing =
                        check_local_root_missing_off_thread(&files_target, &root_path);
                    Ok(Err((error, dir_missing)))
                }
            },
            move |this, result, cx| {
                let is_current = match &this.body {
                    Body::Root(state) => this.shown && files_seq >= state.files_seq,
                    _ => false,
                };
                if !is_current {
                    return;
                }
                let Ok(outcome) = result else {
                    return;
                };
                match outcome {
                    Ok(files) => {
                        if let Body::Root(state) = &mut this.body {
                            match state.selected_target {
                                SelectedTarget::Uncommitted => {
                                    state.uncommitted_count = files.files.len();
                                }
                                SelectedTarget::Branch => {
                                    state.branch_count = files.files.len();
                                }
                                SelectedTarget::Commit(_) => {}
                            }
                        }
                        this.apply_files_list(files, false, false, None, cx);
                    }
                    Err((error, dir_missing)) => {
                        let msg = error.to_string();
                        if this.recover_from_root_error(&msg, dir_missing, cx) {
                            return;
                        }
                        this.error = Some(msg.into());
                        cx.notify();
                    }
                }
            },
        );
        cx.notify();
    }

    fn apply_files_list(
        &mut self,
        mut changes_files: ChangesFiles,
        reload_same_diff: bool,
        allow_preview_replace: bool,
        flush_token: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) {
        changes_files.files.sort_by(|a, b| a.path.cmp(&b.path));
        let tree_mode = files::settings(cx).is_some_and(|s| s.changes_tree_view);
        self.tree_view_pref = tree_mode;

        let reconcile = {
            let Body::Root(state) = &mut self.body else {
                return;
            };
            let prev_path = state.selected_path.clone();
            let prev_highlight = state
                .list_rows
                .get(state.highlighted_list_row)
                .map(row_identity);
            let prev_highlight_idx = state.highlighted_list_row;
            state.files = changes_files.files;
            state.totals = changes_files.totals;
            state.list_rows = if tree_mode {
                build_tree_rows(&state.files, &state.collapsed_folders)
            } else {
                build_flat_rows(&state.files)
            };
            let resolved_base = state
                .commits
                .as_ref()
                .and_then(|c| c.base.clone().or_else(|| c.auto_base.clone()));
            let branch_name = state
                .commits
                .as_ref()
                .and_then(|c| c.branch.clone())
                .or_else(|| state.root.git.as_ref().and_then(|g| g.branch.clone()));
            let has_head = state.commits.as_ref().map_or_else(
                || state.root.git.as_ref().is_some_and(|g| g.commit.is_some()),
                |c| c.head_commit.is_some(),
            );
            (
                state.root.path.clone(),
                state.selected_target.clone(),
                state.chosen_base.clone(),
                resolved_base,
                branch_name,
                has_head,
                state.files.clone(),
                state.list_rows.clone(),
                prev_path,
                prev_highlight,
                prev_highlight_idx,
            )
        };
        let (
            root_path,
            target,
            chosen_base,
            resolved_base,
            branch_name,
            has_head,
            files_snapshot,
            rows_snapshot,
            prev_path,
            prev_highlight,
            prev_highlight_idx,
        ) = reconcile;

        self.viewer.update(cx, |viewer, cx| {
            viewer.reconcile_changes_files(
                &root_path,
                &target,
                chosen_base.as_deref(),
                resolved_base.as_deref(),
                branch_name.as_deref(),
                has_head,
                &files_snapshot,
                &rows_snapshot,
                tree_mode,
                reload_same_diff,
                allow_preview_replace,
                flush_token,
                cx,
            );
        });

        let active_key = self
            .viewer
            .read(cx)
            .tabs
            .active()
            .map(|tab| tab.key.clone());
        if let Body::Root(state) = &mut self.body {
            let next_path = active_key
                .filter(|key| {
                    key.target == state.selected_target
                        && state.files.iter().any(|f| f.path == key.path)
                })
                .map(|key| key.path);
            let same_path = next_path.is_some() && next_path == prev_path;
            state.selected_path = next_path;
            if state.selected_path.is_some() {
                let wanted = if same_path {
                    prev_highlight
                } else {
                    state
                        .selected_path
                        .as_ref()
                        .map(|p| RowIdentity::File(p.clone()))
                };
                state.highlighted_list_row = resolve_highlighted_row(
                    wanted.as_ref(),
                    state.selected_path.as_deref(),
                    prev_highlight_idx,
                    &state.list_rows,
                );
                if !same_path {
                    self.files_scroll
                        .scroll_to_item(state.highlighted_list_row, ScrollStrategy::Nearest);
                }
            } else {
                state.highlighted_list_row = if state.list_rows.is_empty() {
                    0
                } else {
                    resolve_highlighted_row(
                        prev_highlight.as_ref(),
                        None,
                        prev_highlight_idx,
                        &state.list_rows,
                    )
                };
            }
        }
        if let Some(saved) = self.pending_restore.take() {
            self.apply_saved_changes(saved, cx);
        }
        cx.notify();
    }

    pub(super) fn select_file_by_path(&mut self, path: String, pin: bool, cx: &mut Context<Self>) {
        let req = {
            let Body::Root(state) = &mut self.body else {
                return;
            };
            let Some(file) = state.files.iter().find(|f| f.path == path).cloned() else {
                return;
            };
            if let Some(row_idx) = state
                .list_rows
                .iter()
                .position(|r| matches!(r, ListRow::File { path: p, .. } if p == &path))
            {
                state.highlighted_list_row = row_idx;
                self.files_scroll
                    .scroll_to_item(row_idx, ScrollStrategy::Nearest);
            }
            state.selected_path = Some(path.clone());
            let resolved_base = state
                .commits
                .as_ref()
                .and_then(|c| c.base.clone().or_else(|| c.auto_base.clone()));
            let branch_name = state
                .commits
                .as_ref()
                .and_then(|c| c.branch.clone())
                .or_else(|| state.root.git.as_ref().and_then(|g| g.branch.clone()));
            let commit_short_id = match &state.selected_target {
                SelectedTarget::Commit(id) => state
                    .commits
                    .as_ref()
                    .and_then(|c| c.commits.iter().find(|commit| &commit.id == id))
                    .map(|c| c.short_id.clone())
                    .or_else(|| Some(id[..id.len().min(7)].to_owned())),
                _ => None,
            };
            let has_head = state.commits.as_ref().map_or_else(
                || state.root.git.as_ref().is_some_and(|g| g.commit.is_some()),
                |c| c.head_commit.is_some(),
            );
            OpenChangesRequest {
                root: state.root.clone(),
                path,
                target: state.selected_target.clone(),
                chosen_base: state.chosen_base.clone(),
                resolved_base,
                branch_name,
                commit_short_id,
                file,
                has_head,
            }
        };
        self.viewer
            .update(cx, |viewer, cx| viewer.open_changes_file(req, pin, cx));
        cx.notify();
    }
}
