use super::*;

fn resolve_chosen_base_off_thread(
    settings_snapshot: Option<&crate::app_settings::AppSettings>,
    outcome: &FilesRootOutcome,
) -> Option<String> {
    let FilesRootOutcome::Root(root) = outcome else {
        return None;
    };
    let git = root.git.as_ref()?;
    settings_snapshot?
        .changes_base(&git.top, git.branch.as_deref())
        .map(str::to_owned)
}

pub(crate) fn probe_local_dir_missing_off_thread(target: &FilesTarget, path: &Path) -> bool {
    target.is_local()
        && !runner_core::app_paths::is_wsl_unc_lexical(&path.to_string_lossy())
        && !runner_core::app_paths::is_existing_dir(path)
}

impl ChangesView {
    pub(super) fn watch_target(&self) -> Option<WatchTargetRoot> {
        let root_path = self.watched_git_root()?;
        if let Some(identity) = &self.root_identity {
            return Some(identity.watch_target());
        }
        Some(WatchTargetRoot::for_target_lexical(
            self.target.clone(),
            root_path,
        ))
    }

    pub(super) fn watch_key(&self) -> Option<LogicalRootKey> {
        self.watch_target().map(|target_root| target_root.key)
    }

    pub(super) fn matches_event_root(&self, event_key: &LogicalRootKey) -> bool {
        if let Some(identity) = &self.root_identity {
            return identity.matches_event_root(event_key);
        }
        self.watch_key().as_ref() == Some(event_key)
    }

    pub(super) fn matches_root_path(&self, root: &Path) -> bool {
        let key = LogicalRootKey::for_target_lexical(self.target.clone(), root);
        self.matches_event_root(&key)
    }

    pub(super) fn is_viewing_other_checkout_state(&self, root: &FilesRoot) -> bool {
        if let Some(identity) = &self.root_identity {
            return identity.is_viewing_other_checkout(root.source);
        }
        if root.source != runner_core::protocol::files::FilesRootSource::Saved {
            return false;
        }
        match (&root.git, &root.own_checkout_top) {
            (Some(git), Some(own_top)) => {
                LogicalRootKey::for_target_lexical(self.target.clone(), &git.top)
                    != LogicalRootKey::for_target_lexical(self.target.clone(), own_top)
            }
            (Some(_), None) => true,
            _ => false,
        }
    }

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

    pub(super) fn bump_generation(&mut self) {
        self.generation += 1;
        if let Body::Root(state) = &mut self.body {
            state.in_flight_snapshot_seq = None;
        }
    }

    pub(super) fn resolve(&mut self, cx: &mut Context<Self>) {
        self.bump_generation();
        let target = self.target.clone();
        if self.context.remote {
            self.body = Body::Remote;
            self.root_identity = None;
            self.sync_watch(cx);
            cx.notify();
            return;
        }
        if self.context.is_peer_pane() {
            let Some(path) = self.context.peer_root_path().map(Path::to_path_buf) else {
                self.apply_outcome_resolved(
                    Ok(FilesRootOutcome::ChooseFolder),
                    None,
                    None,
                    None,
                    cx,
                );
                return;
            };
            let settings_snapshot = files::settings(cx).cloned();
            self.request(
                cx,
                move |client| {
                    let outcome = client.files_root_path(&path, false)?;
                    let identity = ResolvedRootIdentity::from_outcome_off_thread(target, &outcome);
                    let chosen_base =
                        resolve_chosen_base_off_thread(settings_snapshot.as_ref(), &outcome);
                    Ok((outcome, identity, chosen_base))
                },
                |this, result, cx| match result {
                    Ok((outcome, identity, chosen_base)) => this.apply_outcome_resolved(
                        Ok(outcome),
                        identity,
                        Some(chosen_base),
                        None,
                        cx,
                    ),
                    Err(error) => this.apply_outcome_resolved(Err(error), None, None, None, cx),
                },
            );
            return;
        }
        let Some(subject) = subject(&self.context) else {
            return;
        };
        // Capture any previously viewed non-WSL local other-checkout path to check
        // existence off-thread alongside `files_root`, avoiding foreground FS calls
        // and never waking dormant WSL distributions.
        let old_other_probe = if self.target.is_local() {
            match &self.body {
                Body::Root(old)
                    if self.is_viewing_other_checkout_state(&old.root)
                        && !runner_core::app_paths::is_wsl_unc_lexical(
                            &old.root.path.to_string_lossy(),
                        ) =>
                {
                    Some(old.root.path.clone())
                }
                _ => None,
            }
        } else {
            None
        };
        let probe_target = target.clone();
        let settings_snapshot = files::settings(cx).cloned();
        self.request(
            cx,
            move |client| {
                let outcome = client.files_root(&subject)?;
                let identity = ResolvedRootIdentity::from_outcome_off_thread(target, &outcome);
                let chosen_base =
                    resolve_chosen_base_off_thread(settings_snapshot.as_ref(), &outcome);
                let old_other_missing = old_other_probe
                    .filter(|path| probe_local_dir_missing_off_thread(&probe_target, path));
                Ok((outcome, identity, chosen_base, old_other_missing))
            },
            |this, result, cx| match result {
                Ok((outcome, identity, chosen_base, old_other_missing)) => this
                    .apply_outcome_resolved(
                        Ok(outcome),
                        identity,
                        Some(chosen_base),
                        old_other_missing,
                        cx,
                    ),
                Err(error) => this.apply_outcome_resolved(Err(error), None, None, None, cx),
            },
        );
    }

    pub(crate) fn set_root(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.context.remote {
            return;
        }
        self.base_picker = None;
        self.checkout_picker = None;
        self.removed_checkout_notice = None;
        if self.context.is_peer_pane() {
            let Some(chosen) = path else {
                return;
            };
            let peer_req = match &self.peer_root_callback {
                Some(cb) => {
                    let Some(req) = (cb.begin)(cx) else {
                        return;
                    };
                    Some(req)
                }
                None => None,
            };
            self.root_change += 1;
            let change = self.root_change;
            let client = self.client.clone();
            let target = self.target.clone();
            let settings_snapshot = files::settings(cx).cloned();
            let previous = self.root_chain.take();
            let (reply, result) = futures::channel::oneshot::channel();
            self.root_chain = Some(cx.background_spawn(async move {
                if let Some(previous) = previous {
                    previous.await;
                }
                let res = client.files_root_path(&chosen, true);
                let identity = res
                    .as_ref()
                    .ok()
                    .and_then(|o| ResolvedRootIdentity::from_outcome_off_thread(target, o));
                let resolved_root = identity.as_ref().and_then(|id| id.watch_normalized.clone());
                let chosen_base = res
                    .as_ref()
                    .ok()
                    .and_then(|o| resolve_chosen_base_off_thread(settings_snapshot.as_ref(), o));
                let resolved_batch = peer_req
                    .as_ref()
                    .map(|req| req.batch.clone().resolve())
                    .unwrap_or_default();
                let peer_token = peer_req.map(|req| req.token);
                let _ = reply.send((
                    res,
                    peer_token,
                    resolved_root,
                    identity,
                    chosen_base,
                    resolved_batch,
                ));
            }));
            cx.spawn(async move |this, cx| {
                let Ok((result, peer_token, resolved_root, identity, chosen_base, resolved_batch)) =
                    result.await
                else {
                    return;
                };
                let accepted = if let Ok(outcome) = &result {
                    let task = this.update(cx, |this, cx| {
                        if this.root_change != change {
                            return gpui::Task::ready(false);
                        }
                        files::PeerRootSelectCallback::accept(
                            this.peer_root_callback.as_ref(),
                            peer_token,
                            outcome,
                            &resolved_root,
                            resolved_batch,
                            cx,
                        )
                    });
                    match task {
                        Ok(task) => task.await,
                        Err(_) => false,
                    }
                } else {
                    false
                };
                let _ = this.update(cx, |this, cx| {
                    if this.root_change != change {
                        return;
                    }
                    match result {
                        Ok(outcome) => {
                            if !accepted {
                                if matches!(&outcome, FilesRootOutcome::Missing { .. }) {
                                    this.error = Some(
                                        crate::i18n::text("ui.this_folder_no_longer_exists").into(),
                                    );
                                }
                                cx.notify();
                                return;
                            }
                            match &outcome {
                                FilesRootOutcome::Root(root) => {
                                    this.context.peer_root =
                                        Some(crate::surfaces::side_panel::PeerRootSpec {
                                            root: resolved_root
                                                .clone()
                                                .unwrap_or_else(|| root.path.clone()),
                                            tree_filter: root.cwd.clone().filter(|s| !s.is_empty()),
                                            normalized_root: resolved_root.clone(),
                                        });
                                }
                                FilesRootOutcome::Missing { path }
                                | FilesRootOutcome::WslStopped { path, .. } => {
                                    this.context.peer_root =
                                        Some(crate::surfaces::side_panel::PeerRootSpec {
                                            root: resolved_root
                                                .clone()
                                                .unwrap_or_else(|| path.clone()),
                                            tree_filter: None,
                                            normalized_root: resolved_root.clone(),
                                        });
                                }
                                FilesRootOutcome::ChooseFolder => {}
                            }
                            let panel_subject = this.context.subject.clone();
                            let event_target = this.target.clone();
                            let origin = cx.entity_id();
                            let client = this.client.clone();
                            this.apply_outcome_resolved(
                                Ok(outcome),
                                identity,
                                Some(chosen_base),
                                None,
                                cx,
                            );
                            files::hub(&client, cx).update(cx, |_, cx| {
                                cx.emit(FilesEvent::RootChanged {
                                    target: event_target,
                                    subject: panel_subject,
                                    origin,
                                });
                            });
                        }
                        Err(error) => {
                            this.error = Some(error.to_string().into());
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }
        self.root_change += 1;
        let change = self.root_change;
        let Some(subject) = subject(&self.context) else {
            return;
        };
        let client = self.client.clone();
        let target = self.target.clone();
        let settings_snapshot = files::settings(cx).cloned();
        let previous = self.root_chain.take();
        let (reply, result) = futures::channel::oneshot::channel();
        self.root_chain = Some(cx.background_spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            let res = client.files_set_root(&subject, path.as_deref());
            let identity = res
                .as_ref()
                .ok()
                .and_then(|o| ResolvedRootIdentity::from_outcome_off_thread(target, o));
            let chosen_base = res
                .as_ref()
                .ok()
                .and_then(|o| resolve_chosen_base_off_thread(settings_snapshot.as_ref(), o));
            let _ = reply.send((res, identity, chosen_base));
        }));
        cx.spawn(async move |this, cx| {
            let Ok((result, identity, chosen_base)) = result.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.root_change != change {
                    return;
                }
                match result {
                    Ok(outcome) => {
                        let panel_subject = this.context.subject.clone();
                        let event_target = this.target.clone();
                        let origin = cx.entity_id();
                        let client = this.client.clone();
                        this.apply_outcome_resolved(
                            Ok(outcome),
                            identity,
                            Some(chosen_base),
                            None,
                            cx,
                        );
                        files::hub(&client, cx).update(cx, |_, cx| {
                            cx.emit(FilesEvent::RootChanged {
                                target: event_target,
                                subject: panel_subject,
                                origin,
                            });
                        });
                    }
                    Err(error) => {
                        this.error = Some(error.to_string().into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_outcome_resolved(
        &mut self,
        outcome: Result<FilesRootOutcome, ClientError>,
        next_identity: Option<ResolvedRootIdentity>,
        pre_resolved_base: Option<Option<String>>,
        old_other_missing: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        let same = if self.assert_no_foreground_canon {
            runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
                self.apply_outcome_body(
                    outcome,
                    next_identity,
                    pre_resolved_base,
                    old_other_missing,
                    cx,
                )
            })
        } else {
            self.apply_outcome_body(
                outcome,
                next_identity,
                pre_resolved_base,
                old_other_missing,
                cx,
            )
        };
        #[cfg(not(test))]
        let same = self.apply_outcome_body(
            outcome,
            next_identity,
            pre_resolved_base,
            old_other_missing,
            cx,
        );
        self.watched_root_changed_with_refresh(same, cx);
        cx.notify();
    }

    fn apply_outcome_body(
        &mut self,
        outcome: Result<FilesRootOutcome, ClientError>,
        next_identity: Option<ResolvedRootIdentity>,
        pre_resolved_base: Option<Option<String>>,
        old_other_missing: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> bool {
        let old_removed_other: Option<String> = if self.context.is_peer_pane() {
            None
        } else {
            match &self.body {
                Body::Root(old)
                    if self.is_viewing_other_checkout_state(&old.root)
                        && old_other_missing.as_deref() == Some(old.root.path.as_path()) =>
                {
                    Some(
                        old.commits
                            .as_ref()
                            .and_then(|c| c.branch.clone())
                            .or_else(|| old.root.git.as_ref().and_then(|g| g.branch.clone()))
                            .unwrap_or_else(|| old.root.name.clone()),
                    )
                }
                _ => None,
            }
        };
        let same = match (&outcome, &self.body, &self.root_identity, &next_identity) {
            (Ok(FilesRootOutcome::Root(root)), Body::Root(_), Some(cur), Some(next))
                if root.git.is_some() =>
            {
                cur.watch_key == next.watch_key
            }
            (Ok(FilesRootOutcome::Root(root)), Body::Root(state), _, _) => {
                root.path == state.root.path && root.git.is_some()
            }
            _ => false,
        };
        if !same {
            self.bump_generation();
            self.event_cursor.reset();
            self.base_picker = None;
            self.checkout_picker = None;
        }
        let next_viewing_other = match (&outcome, &next_identity) {
            (Ok(FilesRootOutcome::Root(root)), Some(id)) => {
                id.is_viewing_other_checkout(root.source)
            }
            (Ok(FilesRootOutcome::Root(root)), None) => self.is_viewing_other_checkout_state(root),
            _ => false,
        };
        self.root_identity = next_identity.clone();
        let sync_outcome = outcome.as_ref().ok().cloned();
        self.error = None;
        match outcome {
            Ok(FilesRootOutcome::Root(root)) => {
                if self.context.is_peer_pane() || next_viewing_other {
                    self.removed_checkout_notice = None;
                } else if let Some(removed) =
                    root.removed_checkout.clone().or(old_removed_other.clone())
                {
                    self.removed_checkout_notice = Some(removed);
                    if old_removed_other.is_some() {
                        let panel_subject = self.context.subject.clone();
                        let event_target = self.target.clone();
                        let origin = cx.entity_id();
                        let client = self.client.clone();
                        files::hub(&client, cx).update(cx, |_, cx| {
                            cx.emit(FilesEvent::RootChanged {
                                target: event_target,
                                subject: panel_subject,
                                origin,
                            });
                        });
                    }
                }
                if root.git.is_none() {
                    self.root_identity = None;
                    self.pending_restore = None;
                    self.body = Body::NotInGit;
                    self.notify_owner(cx);
                } else if let Body::Root(state) = &mut self.body
                    && same
                {
                    state.root = root;
                } else {
                    self.files_scroll = UniformListScrollHandle::new();
                    let entity_id = cx.entity_id();
                    let base = self.files_scroll.0.borrow().base_handle.clone();
                    self.files_scrollbar = cx.new(|_| Scrollbar::app(base, entity_id));
                    self.commits_scroll = ScrollHandle::new();
                    let chosen_base = pre_resolved_base.unwrap_or_else(|| {
                        root.git.as_ref().and_then(|git| {
                            let top = next_identity
                                .as_ref()
                                .and_then(|id| id.checkout_top_normalized.as_deref())
                                .unwrap_or(&git.top);
                            files::settings(cx)?
                                .changes_base_normalized(top, git.branch.as_deref())
                                .map(str::to_owned)
                        })
                    });
                    self.body = Body::Root(Box::new(RootChanges {
                        root,
                        commits: None,
                        commits_checkout_top_key: next_identity
                            .as_ref()
                            .and_then(|id| id.checkout_top_key.clone()),
                        chosen_base,
                        missing_base_notice: None,
                        selected_target: SelectedTarget::Uncommitted,
                        initial_target_chosen: false,
                        uncommitted_count: 0,
                        branch_count: 0,
                        files: Vec::new(),
                        totals: ChangesTotals::default(),
                        collapsed_folders: BTreeSet::new(),
                        list_rows: Vec::new(),
                        selected_path: None,
                        highlighted_list_row: 0,
                        snapshot_seq: 0,
                        files_seq: 0,
                        opening_snapshot_started: false,
                        last_flush_token: None,
                        in_flight_snapshot_seq: None,
                        pending_snapshot: None,
                    }));
                    if matches!(&self.body, Body::Root(_))
                        && self
                            .pending_restore
                            .as_ref()
                            .is_some_and(|pending| !self.matches_event_root(&pending.root_key))
                    {
                        self.pending_restore = None;
                    }
                    self.notify_owner(cx);
                }
            }
            Ok(FilesRootOutcome::ChooseFolder) => {
                self.root_identity = None;
                self.pending_restore = None;
                self.body = Body::Choose;
                self.load_recent(cx);
                self.notify_owner(cx);
            }
            Ok(FilesRootOutcome::Missing { path }) => {
                self.root_identity = None;
                self.pending_restore = None;
                self.body = Body::Missing { path };
                self.notify_owner(cx);
            }
            Ok(FilesRootOutcome::WslStopped { path, distro }) => {
                self.pending_restore = None;
                self.body = Body::WslStopped {
                    path,
                    distro,
                    waking: false,
                    error: None,
                };
                self.notify_owner(cx);
            }
            Err(error) => {
                self.root_identity = None;
                self.pending_restore = None;
                self.body = Body::Failed(error.to_string().into());
                self.notify_owner(cx);
            }
        }
        if let Some(root_outcome) = sync_outcome {
            self.viewer.update(cx, |viewer, cx| {
                viewer.sync_root_identity(root_outcome, next_identity, cx)
            });
        }
        same
    }

    pub(super) fn wake_wsl_root(&mut self, cx: &mut Context<Self>) {
        let wake_path = match &self.body {
            Body::WslStopped {
                path,
                waking: false,
                ..
            } => path.clone(),
            _ => return,
        };
        let peer_pane = self.context.is_peer_pane();
        let peer_req = if peer_pane {
            match &self.peer_root_callback {
                Some(cb) => {
                    let Some(req) = (cb.begin)(cx) else {
                        return;
                    };
                    Some(req)
                }
                None => None,
            }
        } else {
            None
        };
        if let Body::WslStopped { waking, error, .. } = &mut self.body {
            *waking = true;
            *error = None;
            cx.notify();
        } else {
            return;
        }
        let subject = subject(&self.context);
        let panel_subject = self.context.subject.clone();
        let target = self.target.clone();
        let origin = cx.entity_id();
        let settings_snapshot = files::settings(cx).cloned();
        self.request(
            cx,
            move |client| {
                let outcome = if peer_pane {
                    client.files_root_wake_path(&wake_path)?
                } else {
                    match subject {
                        Some(subject) => client.files_root_wake(&subject)?,
                        None => client.files_root_wake_path(&wake_path)?,
                    }
                };
                let identity = ResolvedRootIdentity::from_outcome_off_thread(target, &outcome);
                let resolved_root = identity.as_ref().and_then(|id| id.watch_normalized.clone());
                let chosen_base =
                    resolve_chosen_base_off_thread(settings_snapshot.as_ref(), &outcome);
                let resolved_batch = peer_req
                    .as_ref()
                    .map(|req| req.batch.clone().resolve())
                    .unwrap_or_default();
                let peer_token = peer_req.map(|req| req.token);
                Ok((
                    outcome,
                    peer_token,
                    resolved_root,
                    identity,
                    chosen_base,
                    resolved_batch,
                ))
            },
            move |this, result, cx| match result {
                Ok((outcome, peer_token, resolved_root, identity, chosen_base, resolved_batch)) => {
                    let woke_root = matches!(&outcome, FilesRootOutcome::Root(_));
                    let accepted = (peer_pane && woke_root).then(|| {
                        files::PeerRootSelectCallback::accept(
                            this.peer_root_callback.as_ref(),
                            peer_token,
                            &outcome,
                            &resolved_root,
                            resolved_batch,
                            cx,
                        )
                    });
                    let finish = move |this: &mut Self, accepted: bool, cx: &mut Context<Self>| {
                        if peer_pane && woke_root {
                            if !accepted {
                                if let Body::WslStopped { waking, .. } = &mut this.body {
                                    *waking = false;
                                }
                                cx.notify();
                                return;
                            }
                            if let FilesRootOutcome::Root(root) = &outcome {
                                this.context.peer_root =
                                    Some(crate::surfaces::side_panel::PeerRootSpec {
                                        root: resolved_root
                                            .clone()
                                            .unwrap_or_else(|| root.path.clone()),
                                        tree_filter: root.cwd.clone().filter(|s| !s.is_empty()),
                                        normalized_root: resolved_root.clone(),
                                    });
                            }
                        }
                        let client = this.client.clone();
                        let event_target = this.target.clone();
                        this.apply_outcome_resolved(
                            Ok(outcome),
                            identity,
                            Some(chosen_base),
                            None,
                            cx,
                        );
                        if woke_root {
                            files::hub(&client, cx).update(cx, |_, cx| {
                                cx.emit(FilesEvent::RootChanged {
                                    target: event_target,
                                    subject: panel_subject,
                                    origin,
                                });
                            });
                        }
                    };
                    if let Some(accepted) = accepted {
                        let change = this.root_change;
                        cx.spawn(async move |this, cx| {
                            let accepted = accepted.await;
                            let _ = this.update(cx, |this, cx| {
                                if this.root_change == change {
                                    finish(this, accepted, cx);
                                }
                            });
                        })
                        .detach();
                    } else {
                        finish(this, true, cx);
                    }
                }
                Err(wake_error) => {
                    if let Body::WslStopped { waking, error, .. } = &mut this.body {
                        *waking = false;
                        *error = Some(wake_error.to_string().into());
                        cx.notify();
                    } else {
                        this.apply_outcome_resolved(Err(wake_error), None, None, None, cx);
                    }
                }
            },
        );
    }

    pub(super) fn show_choose_screen(&mut self, cx: &mut Context<Self>) {
        self.root_identity = None;
        self.body = Body::Choose;
        self.load_recent(cx);
        self.watched_root_changed(cx);
        self.notify_owner(cx);
        cx.notify();
    }

    fn load_recent(&mut self, cx: &mut Context<Self>) {
        self.request(
            cx,
            |client| client.files_recent_folders(),
            |this, result, cx| {
                if let Ok(recent) = result {
                    this.recent = recent;
                    cx.notify();
                }
            },
        );
    }

    pub(super) fn apply_typed_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.choose_field.read(cx).text().to_owned();
        match picker::typed_path(&text, Self::home(cx).as_deref()) {
            Some(path) => {
                self.set_root(Some(path), cx);
                self.list_focus.focus(window, cx);
            }
            None => {
                self.error = Some(crate::i18n::text("ui.type_a_full_path").into());
                cx.notify();
            }
        }
    }

    pub(super) fn browse(&mut self, cx: &mut Context<Self>) {
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::i18n::text("ui.choose_folder").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = selected.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.set_root(Some(path), cx));
        })
        .detach();
    }

    // ── Watch & live events ────────────────────────────────────────────

    fn watched_root_changed(&mut self, cx: &mut Context<Self>) {
        self.watched_root_changed_with_refresh(false, cx);
    }

    fn watched_root_changed_with_refresh(
        &mut self,
        refresh_if_already_watching: bool,
        cx: &mut Context<Self>,
    ) {
        let wanted_key = self.watch_key();
        if !self.watch.desired_matches_key(wanted_key.as_ref()) {
            self.unwatch();
        }
        self.sync_watch_inner(refresh_if_already_watching, cx);
    }

    fn schedule_opening_snapshot(
        &mut self,
        sync: files::watch::WatchSync,
        reload_same_diff: bool,
        clear_error: bool,
        allow_preview_replace: bool,
        cx: &mut Context<Self>,
    ) {
        match sync {
            files::watch::WatchSync::Confirmed { .. } | files::watch::WatchSync::Failed { .. } => {
                if self.shown {
                    self.load_snapshot_inner(
                        reload_same_diff,
                        clear_error,
                        allow_preview_replace,
                        cx,
                    );
                }
            }
            files::watch::WatchSync::Pending(ready) => {
                let generation = self.generation;
                let watch_epoch = self.watch_epoch;
                cx.spawn(async move |this, cx| {
                    let Ok(outcome) = ready.await else {
                        return;
                    };
                    let root_gone_error = match &outcome {
                        files::watch::WatchOutcome::Acquired { .. } => false,
                        files::watch::WatchOutcome::Failed { error, .. } => {
                            let msg = error.to_string();
                            msg.contains("is not an existing folder") || msg.contains("is stopped")
                        }
                        _ => return,
                    };
                    let _ = this.update(cx, |this, cx| {
                        if this.generation == generation
                            && this.watch_epoch == watch_epoch
                            && this.shown
                        {
                            if root_gone_error {
                                this.unwatch();
                                this.resolve(cx);
                                return;
                            }
                            this.load_snapshot_inner(
                                reload_same_diff,
                                clear_error,
                                allow_preview_replace,
                                cx,
                            );
                        }
                    });
                })
                .detach();
            }
            files::watch::WatchSync::Idle => {}
        }
    }

    /// Sequences a watch-backed status fetch for the shared `UnifiedViewer`
    /// strictly after `ChangesView`'s `files_watch` attempt settles, avoiding a
    /// race against `RootWatch`'s initial `git status`.
    pub(crate) fn sync_viewer_watch_status(&mut self, cx: &mut Context<Self>) {
        if !self.shown || self.watched_wsl_stopped {
            return;
        }
        let Some(target_root) = self.watch.desired_root() else {
            return;
        };
        let root = target_root.path;
        let Some(watch_status_seq) = self
            .viewer
            .update(cx, |viewer, _| viewer.begin_watch_status_if_needed(&root))
        else {
            return;
        };
        self.spawn_viewer_watch_status(root, watch_status_seq, true, cx);
    }

    /// Refreshes the shared `UnifiedViewer`'s git status on `Resync` while
    /// `ChangesView` owns the watch: sequences `files_watched_status` after
    /// `files_watch` on reconnect (`rewatch == true`) or runs `files_status`
    /// without re-registering on lag (`rewatch == false`).
    fn sync_viewer_watch_status_resync(&mut self, rewatch: bool, cx: &mut Context<Self>) {
        if !self.shown || self.watched_wsl_stopped {
            return;
        }
        let Some(target_root) = self.watch.desired_root() else {
            return;
        };
        let root = target_root.path;
        let Some(watch_status_seq) = self.viewer.update(cx, |viewer, _| {
            viewer.begin_changes_rail_resync_status(&root, rewatch)
        }) else {
            return;
        };
        self.spawn_viewer_watch_status(root, watch_status_seq, rewatch, cx);
    }

    fn spawn_viewer_watch_status(
        &self,
        root: PathBuf,
        watch_status_seq: u64,
        use_watched_status: bool,
        cx: &mut Context<Self>,
    ) {
        let sync = use_watched_status.then(|| self.watch.wait_current());
        let fallback_client = self.client.clone();
        let viewer = self.viewer.clone();
        cx.spawn(async move |_, cx| {
            let client = match sync {
                Some(files::watch::WatchSync::Confirmed { client, .. }) => client,
                Some(files::watch::WatchSync::Failed { .. }) => fallback_client,
                Some(files::watch::WatchSync::Pending(ready)) => match ready.await {
                    Ok(files::watch::WatchOutcome::Acquired { client, .. }) => client,
                    Ok(files::watch::WatchOutcome::Failed { .. }) => fallback_client,
                    _ => {
                        viewer.update(cx, |viewer, _| {
                            viewer.finish_watch_status_request(watch_status_seq);
                        });
                        return;
                    }
                },
                Some(files::watch::WatchSync::Idle) => {
                    viewer.update(cx, |viewer, _| {
                        viewer.finish_watch_status_request(watch_status_seq);
                    });
                    return;
                }
                None => fallback_client,
            };
            let req_root = root.clone();
            let task = cx.background_spawn(async move {
                let res = if use_watched_status {
                    client.files_watched_status(&req_root)
                } else {
                    client.files_status(&req_root)
                };
                res.map(super::files::tree::PreparedStatus::new)
            });
            let result = task.await;
            viewer.update(cx, |viewer, cx| match result {
                Ok(status) => {
                    viewer.apply_watched_status_reply(&root, watch_status_seq, status, cx);
                }
                Err(_) => {
                    viewer.finish_watch_status_request(watch_status_seq);
                }
            });
        })
        .detach();
    }

    fn unwatch(&mut self) {
        self.watched_wsl_stopped = false;
        self.watch_epoch += 1;
        self.event_cursor.reset();
        if let Body::Root(state) = &mut self.body {
            state.opening_snapshot_started = false;
            state.last_flush_token = None;
        }
        self.watch.set_desired(None);
    }

    pub(super) fn sync_watch(&mut self, cx: &mut Context<Self>) {
        self.sync_watch_inner(false, cx);
    }

    fn sync_watch_inner(&mut self, refresh_if_already_watching: bool, cx: &mut Context<Self>) {
        let wanted = self.shown.then(|| self.watch_target()).flatten();
        let wanted_key = wanted.as_ref().map(|target_root| &target_root.key);
        let is_wsl_stopped = matches!(&self.body, Body::WslStopped { .. });
        let watch_matches = self.watch.desired_matches_key(wanted_key)
            && self.watched_wsl_stopped == is_wsl_stopped
            && !self.watch.needs_reconcile();
        if !watch_matches {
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
            let sync = self.watch.set_desired(Some(target_root));
            if let Body::Root(state) = &mut self.body
                && !state.opening_snapshot_started
            {
                state.opening_snapshot_started = true;
                self.schedule_opening_snapshot(sync, true, true, false, cx);
            }
            if !is_wsl_stopped {
                self.sync_viewer_watch_status(cx);
            }
            return;
        }

        if wanted.is_none() || is_wsl_stopped {
            return;
        }
        let started_opening = if let Body::Root(state) = &mut self.body
            && !state.opening_snapshot_started
        {
            state.opening_snapshot_started = true;
            true
        } else {
            false
        };
        if started_opening || refresh_if_already_watching {
            let sync = self.watch.wait_current();
            self.schedule_opening_snapshot(sync, true, true, false, cx);
        }
        self.sync_viewer_watch_status(cx);
    }

    pub(super) fn on_files_event(&mut self, event: &FilesEvent, cx: &mut Context<Self>) {
        match event {
            FilesEvent::Changed {
                target,
                root_key,
                changed,
            } => {
                if self.shown && target == &self.target && self.matches_event_root(root_key) {
                    if !self
                        .event_cursor
                        .accept_changed(changed.watch_id, changed.flush_seq)
                    {
                        return;
                    }
                    match &mut self.body {
                        Body::WslStopped { waking, .. } => {
                            if !*waking {
                                self.resolve(cx);
                            }
                        }
                        Body::Root(state) => {
                            if changed.root_missing {
                                self.unwatch();
                                self.resolve(cx);
                                return;
                            }
                            let flush_token = (changed.watch_id != 0)
                                .then_some(changed.flush_seq)
                                .flatten()
                                .map(|seq| (changed.watch_id, seq));
                            if let Some(token) = flush_token {
                                if state.last_flush_token == Some(token) {
                                    return;
                                }
                                state.last_flush_token = Some(token);
                            }
                            self.load_snapshot_with_flush(true, true, true, flush_token, cx);
                        }
                        _ => {}
                    }
                }
            }
            FilesEvent::Status {
                target,
                root_key,
                watch_id,
                flush_seq,
                initial,
                ..
            } => {
                if self.shown && target == &self.target && self.matches_event_root(root_key) {
                    match &mut self.body {
                        Body::WslStopped { waking, .. } => {
                            if !*waking {
                                self.resolve(cx);
                            }
                        }
                        Body::Root(state) => {
                            if !self.event_cursor.accept_status(
                                *watch_id,
                                *flush_seq,
                                *initial,
                                state.opening_snapshot_started,
                            ) {
                                return;
                            }
                            let flush_token = (*watch_id != 0)
                                .then_some(*flush_seq)
                                .flatten()
                                .map(|seq| (*watch_id, seq));
                            if let Some(token) = flush_token {
                                if state.last_flush_token == Some(token) {
                                    return;
                                }
                                state.last_flush_token = Some(token);
                            }
                            self.load_snapshot_with_flush(true, true, true, flush_token, cx);
                        }
                        _ => {}
                    }
                }
            }
            FilesEvent::Viewed {
                target,
                checkout_top_key,
                checkout_top_normalized,
                viewed,
            } => {
                if target == &self.target {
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
                if !matches!(self.body, Body::Root(_)) {
                    if *rewatch {
                        self.event_cursor.reset();
                        self.watch.note_reconnect_without_rewatch();
                    }
                    self.resolve(cx);
                    return;
                }
                if !self.shown {
                    if *rewatch {
                        self.event_cursor.reset();
                        self.watch.note_reconnect_without_rewatch();
                    }
                    return;
                }
                if *rewatch {
                    self.watched_wsl_stopped = false;
                    self.watch_epoch += 1;
                    self.event_cursor.reset();
                    let wanted = self.watch_target();
                    let sync = self.watch.on_reconnect_with_desired(wanted);
                    if let Body::Root(state) = &mut self.body {
                        state.opening_snapshot_started = true;
                        state.last_flush_token = None;
                    }
                    self.schedule_opening_snapshot(sync, true, true, false, cx);
                    self.sync_viewer_watch_status_resync(true, cx);
                } else {
                    self.load_snapshot(cx);
                    self.sync_viewer_watch_status_resync(false, cx);
                }
            }
        }
    }

    // ── Snapshot & diff loading ────────────────────────────────────────

    pub(super) fn recover_from_root_error(
        &mut self,
        msg: &str,
        dir_missing: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let root_missing =
            dir_missing || msg.contains("is not an existing folder") || msg.contains("is stopped");
        if root_missing {
            self.unwatch();
            self.resolve(cx);
            return true;
        }
        if msg.contains("not inside a git checkout") || msg.contains("git is not on PATH") {
            self.root_identity = None;
            self.body = Body::NotInGit;
            self.watched_root_changed(cx);
            self.notify_owner(cx);
            cx.notify();
            return true;
        }
        false
    }
}
