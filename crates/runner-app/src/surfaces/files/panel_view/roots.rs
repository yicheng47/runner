//! Root resolution and selection, including the root picker and edge states.

use super::*;

const PICKER_WIDTH: f32 = 300.;

fn subject(context: &PanelContext) -> Option<FilesSubject> {
    match &context.subject {
        PanelSubject::Session(id) => Some(FilesSubject::Session(id.clone())),
        PanelSubject::Mission(id) => Some(FilesSubject::Mission(id.clone())),
        PanelSubject::PeerPane { .. } => None,
    }
}

/// The last two parts of a missing path, so the message names the folder
/// without the whole path: `…/.worktrees/fix-1116`.
pub(crate) fn compact_missing_path(path: &Path) -> String {
    let parts = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    if parts.len() <= 3 {
        return path.display().to_string();
    }
    format!(
        "…{}{}",
        std::path::MAIN_SEPARATOR,
        parts[parts.len() - 2..].join(std::path::MAIN_SEPARATOR_STR)
    )
}

impl FilesView {
    pub(crate) fn root_path(&self) -> Option<&Path> {
        match &self.body {
            Body::Root(state) => Some(&state.root.path),
            _ => None,
        }
    }

    pub(super) fn watch_path(&self) -> Option<&Path> {
        match &self.body {
            Body::Root(state) => Some(&state.root.path),
            Body::WslStopped { path, .. } => Some(path.as_path()),
            _ => None,
        }
    }

    pub(in super::super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(in super::super) fn is_remote(&self) -> bool {
        self.context.remote
    }

    pub(crate) fn changes_root_is_git(&self) -> Option<bool> {
        match &self.body {
            Body::Loading => None,
            Body::Remote | Body::WslStopped { .. } => Some(true),
            Body::Root(state) => Some(state.root.git.is_some()),
            Body::Choose | Body::Missing { .. } | Body::Failed(_) => Some(false),
        }
    }

    pub(in super::super) fn link_root(&self) -> LinkRoot {
        match &self.body {
            Body::Loading => LinkRoot::Pending,
            Body::Root(state) => LinkRoot::Root(state.root.path.clone()),
            Body::Remote
            | Body::Choose
            | Body::Missing { .. }
            | Body::WslStopped { .. }
            | Body::Failed(_) => LinkRoot::None,
        }
    }

    pub(super) fn watch_target(&self) -> Option<WatchTargetRoot> {
        if let Some(identity) = &self.root_identity {
            return Some(identity.watch_target());
        }
        self.watch_path()
            .map(|path| WatchTargetRoot::for_target_lexical(self.target.clone(), path))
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

    #[cfg(test)]
    pub(crate) fn root_identity(&self) -> Option<&ResolvedRootIdentity> {
        self.root_identity.as_ref()
    }

    pub(super) fn resolve(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let target = self.target.clone();
        if self.context.remote {
            self.body = Body::Remote;
            self.root_identity = None;
            self.sync_watch(cx);
            self.settle_links(cx);
            cx.notify();
            return;
        }
        if self.context.is_peer_pane() {
            let Some(path) = self.context.peer_root_path().map(Path::to_path_buf) else {
                self.apply_outcome_resolved(Ok(FilesRootOutcome::ChooseFolder), None, cx);
                return;
            };
            self.request(
                cx,
                move |client| {
                    let outcome = client.files_root_path(&path, false)?;
                    let identity = ResolvedRootIdentity::from_outcome_off_thread(target, &outcome);
                    Ok((outcome, identity))
                },
                |this, result, cx| match result {
                    Ok((outcome, identity)) => {
                        this.apply_outcome_resolved(Ok(outcome), identity, cx)
                    }
                    Err(error) => this.apply_outcome_resolved(Err(error), None, cx),
                },
            );
            return;
        }
        let Some(subject) = subject(&self.context) else {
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
                    if this.generation == generation {
                        match result {
                            Ok((outcome, identity)) => {
                                this.apply_outcome_resolved(Ok(outcome), identity, cx);
                            }
                            Err(error) => this.apply_outcome_resolved(Err(error), None, cx),
                        }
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
            |this, result, cx| match result {
                Ok((outcome, identity)) => this.apply_outcome_resolved(Ok(outcome), identity, cx),
                Err(error) => this.apply_outcome_resolved(Err(error), None, cx),
            },
        );
    }

    /// Saves `path` as the root. A path the daemon refuses leaves the view as
    /// it was, with the error shown, so another path can be tried.
    pub(crate) fn set_root(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.context.remote {
            return;
        }
        self.picker = None;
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
            let previous = self.root_chain.take();
            #[cfg(test)]
            let gate = self.root_change_gate.take();
            #[cfg(test)]
            let gate_completed = gate.as_ref().map(|g| std::sync::Arc::clone(&g.completed));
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
                let resolved_batch = peer_req
                    .as_ref()
                    .map(|req| req.batch.clone().resolve())
                    .unwrap_or_default();
                let peer_token = peer_req.map(|req| req.token);
                #[cfg(test)]
                if let Some(gate) = gate {
                    gate.entered
                        .store(true, std::sync::atomic::Ordering::Release);
                    let _ = gate.rx.await;
                }
                let _ = reply.send((res, peer_token, resolved_root, identity, resolved_batch));
            }));
            cx.spawn(async move |this, cx| {
                let Ok((result, peer_token, resolved_root, identity, resolved_batch)) =
                    result.await
                else {
                    #[cfg(test)]
                    if let Some(done) = gate_completed {
                        done.store(true, std::sync::atomic::Ordering::Release);
                    }
                    return;
                };
                let accepted = if let Ok(outcome) = &result {
                    let task = this.update(cx, |this, cx| {
                        if this.root_change != change {
                            return gpui::Task::ready(false);
                        }
                        PeerRootSelectCallback::accept(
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
                            this.apply_outcome_resolved(Ok(outcome), identity, cx);
                            crate::surfaces::files::hub(&client, cx).update(cx, |_, cx| {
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
                #[cfg(test)]
                if let Some(done) = gate_completed {
                    done.store(true, std::sync::atomic::Ordering::Release);
                }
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
        let previous = self.root_chain.take();
        #[cfg(test)]
        let gate = self.root_gate.take();
        let (reply, result) = futures::channel::oneshot::channel();
        self.root_chain = Some(cx.background_spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            let res = client.files_set_root(&subject, path.as_deref());
            let identity = res
                .as_ref()
                .ok()
                .and_then(|o| ResolvedRootIdentity::from_outcome_off_thread(target, o));
            let _ = reply.send((res, identity));
        }));
        cx.spawn(async move |this, cx| {
            let Ok((result, identity)) = result.await else {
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
                        this.apply_outcome_resolved(Ok(outcome), identity, cx);
                        crate::surfaces::files::hub(&client, cx).update(cx, |_, cx| {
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
        cx: &mut Context<Self>,
    ) {
        let same = match (&outcome, &self.body, &self.root_identity, &next_identity) {
            (Ok(FilesRootOutcome::Root(_)), Body::Root(_), Some(cur), Some(next)) => {
                cur.watch_key == next.watch_key
            }
            (Ok(FilesRootOutcome::Root(root)), Body::Root(state), _, _) => {
                root.path == state.root.path
            }
            _ => false,
        };
        if !same {
            self.generation += 1;
            self.event_cursor.reset();
        }
        self.root_identity = next_identity.clone();
        let sync_outcome = outcome.as_ref().ok().cloned();
        self.error = None;
        self.status_error = None;
        match outcome {
            Ok(FilesRootOutcome::Root(root)) => match &mut self.body {
                Body::Root(state) if same => {
                    let git_changed = state.root.git.is_some() != root.git.is_some();
                    state.root = root;
                    let filter_loads = if self.context.is_peer_pane() {
                        let desired_filter = self.context.peer_tree_filter().map(str::to_owned);
                        if state.tree.scope_prefix() != desired_filter.as_deref() {
                            state.tree.set_scope_prefix(desired_filter)
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    };
                    if !filter_loads.is_empty() {
                        self.load(filter_loads, cx);
                    }
                    if git_changed {
                        self.notify_owner(cx);
                    }
                }
                _ => {
                    self.reveal = None;
                    self.finder_root_changed();
                    let scope_prefix = self
                        .context
                        .is_peer_pane()
                        .then(|| self.context.peer_tree_filter().map(str::to_owned))
                        .flatten();
                    let tree = FileTree::new_scoped(root.cwd.clone(), scope_prefix);
                    let loads = tree.initial_loads();
                    self.body = Body::Root(Box::new(RootState {
                        root,
                        tree,
                        listed: Default::default(),
                        next_listing: 0,
                    }));
                    self.scroll = UniformListScrollHandle::new();
                    let owner = cx.entity_id();
                    let base = self.scroll.0.borrow().base_handle.clone();
                    self.scrollbar = cx.new(|_| Scrollbar::app(base, owner));
                    self.load(loads, cx);
                    if let Some(saved) = self.pending_restore.take() {
                        self.apply_saved_files(saved, cx);
                    }
                    self.notify_owner(cx);
                }
            },
            Ok(FilesRootOutcome::ChooseFolder) => {
                self.pending_restore = None;
                self.reveal = None;
                self.body = Body::Choose;
                self.load_recent(cx);
                self.notify_owner(cx);
            }
            Ok(FilesRootOutcome::Missing { path }) => {
                self.pending_restore = None;
                self.reveal = None;
                self.body = Body::Missing { path };
                self.notify_owner(cx);
            }
            Ok(FilesRootOutcome::WslStopped { path, distro }) => {
                self.pending_restore = None;
                self.reveal = None;
                self.body = Body::WslStopped {
                    path,
                    distro,
                    waking: false,
                    error: None,
                };
                self.notify_owner(cx);
            }
            Err(error) => {
                self.pending_restore = None;
                self.reveal = None;
                self.body = Body::Failed(error.to_string().into());
                self.notify_owner(cx);
            }
        }
        if let Some(root_outcome) = sync_outcome {
            self.viewer.update(cx, |viewer, cx| {
                viewer.sync_root_identity(root_outcome, next_identity, cx)
            });
        }
        if !self.searchable() {
            self.finder = None;
        }
        self.load_finder_index(cx);
        self.watched_root_changed(cx);
        self.settle_links(cx);
        cx.notify();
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
                let resolved_batch = peer_req
                    .as_ref()
                    .map(|req| req.batch.clone().resolve())
                    .unwrap_or_default();
                let peer_token = peer_req.map(|req| req.token);
                Ok((outcome, peer_token, resolved_root, identity, resolved_batch))
            },
            move |this, result, cx| match result {
                Ok((outcome, peer_token, resolved_root, identity, resolved_batch)) => {
                    let woke_root = matches!(&outcome, FilesRootOutcome::Root(_));
                    let accepted = (peer_pane && woke_root).then(|| {
                        PeerRootSelectCallback::accept(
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
                        this.apply_outcome_resolved(Ok(outcome), identity, cx);
                        if woke_root {
                            crate::surfaces::files::hub(&client, cx).update(cx, |_, cx| {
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
                        this.apply_outcome_resolved(Err(wake_error), None, cx);
                    }
                }
            },
        );
    }

    fn load_recent(&mut self, cx: &mut Context<Self>) {
        self.request(
            cx,
            |client| client.files_recent_folders(),
            |this, result, cx| {
                if let Ok(recent) = result {
                    this.recent = recent;
                    this.rebuild_picker(cx);
                    cx.notify();
                }
            },
        );
    }

    /// "chat", "terminal" or "mission", for the copy that names the subject.
    pub(super) fn noun(&self) -> String {
        crate::i18n::text(match self.context.surface {
            PanelSurface::Chat => "noun.chat",
            PanelSurface::Terminal => "noun.terminal",
            PanelSurface::Mission => "noun.mission",
        })
        .to_owned()
    }

    fn projects(&self, cx: &App) -> Vec<(String, PathBuf)> {
        crate::app_store::global_app_store(cx)
            .read(cx)
            .projects
            .iter()
            .filter_map(|project| {
                let cwd = project
                    .cwd
                    .as_deref()
                    .filter(|cwd| !cwd.trim().is_empty())?;
                Some((project.name.clone(), PathBuf::from(cwd)))
            })
            .collect()
    }

    fn own_project(&self, cx: &App) -> Option<(String, PathBuf)> {
        let id = self.context.project.as_deref()?;
        crate::app_store::global_app_store(cx)
            .read(cx)
            .projects
            .iter()
            .find_map(|project| {
                if project.id != id {
                    return None;
                }
                let cwd = project
                    .cwd
                    .as_deref()
                    .filter(|cwd| !cwd.trim().is_empty())?;
                Some((project.name.clone(), PathBuf::from(cwd)))
            })
    }

    fn home(cx: &App) -> Option<PathBuf> {
        crate::app_store::global_app_store(cx)
            .read(cx)
            .home_dir
            .clone()
    }

    pub(super) fn apply_typed_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.choose_field.read(cx).text().to_owned();
        match picker::typed_path(&text, Self::home(cx).as_deref()) {
            Some(path) => {
                self.set_root(Some(path), cx);
                self.focus.focus(window, cx);
            }
            None => {
                self.error = Some(crate::i18n::text("ui.type_a_full_path").into());
                cx.notify();
            }
        }
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        self.picker = None;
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
        cx.notify();
    }

    // ── The picker ─────────────────────────────────────────────────────

    fn picker_base(&self, cx: &App) -> Option<PathBuf> {
        match &self.body {
            Body::Root(state) => Some(state.root.path.clone()),
            Body::Missing { .. } => self.own_project(cx).map(|(_, path)| path),
            _ => None,
        }
    }

    fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        let root = cx.weak_entity();
        let field = cx.new(move |field_cx| {
            let mut field = TextField::new(
                field_cx.focus_handle(),
                "",
                crate::i18n::message("ui.select_a_worktree_or_type_a_path"),
                false,
            )
            .text_size(theme::text_ui())
            .key_interceptor(Rc::new(move |event, window, cx| {
                root.update(cx, |this, cx| this.on_picker_key(event, window, cx))
                    .unwrap_or(false)
            }));
            field.set_bare(true, field_cx);
            field
        });
        let observe = cx.observe(&field, |this, field, cx| {
            let query = field.read(cx).text().to_owned();
            if let Some(picker) = &mut this.picker {
                if picker.query != query {
                    picker.query = query;
                    picker.moved = false;
                    picker.highlighted = picker::default_highlight(
                        picker::filter(&picker.items, &picker.query).len(),
                    );
                    picker.scroll.set_offset(gpui::Point::default());
                    cx.notify();
                }
            }
        });
        let initial_worktrees = match &self.body {
            Body::Root(state) => state
                .root
                .git
                .as_ref()
                .map(|git| git.worktrees.clone())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        field.read(cx).focus_handle().focus(window, cx);
        self.picker = Some(Picker {
            field,
            query: String::new(),
            worktrees: initial_worktrees,
            items: Vec::new(),
            highlighted: 0,
            moved: false,
            scroll: ScrollHandle::new(),
            reveal: Cell::new(false),
            _observe: observe,
        });
        self.rebuild_picker(cx);
        self.load_recent(cx);
        if let Some(base) = self.picker_base(cx) {
            self.request(
                cx,
                move |client| client.files_worktrees(&base),
                |this, result, cx| {
                    if let (Some(picker), Ok(worktrees)) = (&mut this.picker, result) {
                        picker.worktrees = worktrees;
                        this.rebuild_picker(cx);
                        cx.notify();
                    }
                },
            );
        }
        cx.notify();
    }

    fn rebuild_picker(&mut self, cx: &mut Context<Self>) {
        let (current, own_checkout_top) = match &self.body {
            Body::Root(state) => (state.root.path.clone(), state.root.own_checkout_top.clone()),
            Body::Missing { path } | Body::WslStopped { path, .. } => (path.clone(), None),
            _ => (PathBuf::new(), None),
        };
        let projects = if self.context.project.is_none() {
            self.projects(cx)
        } else {
            Vec::new()
        };
        let home = Self::home(cx);
        let context = self.context.clone();
        let Some(picker) = &mut self.picker else {
            return;
        };
        let session_labels = picker::collect_checkout_session_labels(
            &context,
            own_checkout_top.as_deref(),
            &picker.worktrees,
            cx,
        );
        picker.items = picker::picker_items(PickerSources {
            current: &current,
            worktrees: &picker.worktrees,
            session_labels: &session_labels,
            recent: &self.recent,
            projects: &projects,
            home: home.as_deref(),
            main_checkout_label: crate::i18n::text("ui.main_checkout"),
            detached_label: crate::i18n::text("ui.detached"),
            choose_folder_label: crate::i18n::text("ui.choose_folder"),
        });
        let visible = picker::filter(&picker.items, &picker.query).len();
        picker.highlighted = if picker.moved {
            picker.highlighted.min(visible.saturating_sub(1))
        } else {
            picker::default_highlight(visible)
        };
    }

    fn visible_picker_items(&self) -> Vec<usize> {
        self.picker
            .as_ref()
            .map(|picker| picker::filter(&picker.items, &picker.query))
            .unwrap_or_default()
    }

    fn on_picker_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let visible = self.visible_picker_items();
        let Some(picker) = &mut self.picker else {
            return false;
        };
        match event.keystroke.key.as_str() {
            "down" => {
                picker.highlighted = (picker.highlighted + 1).min(visible.len().saturating_sub(1));
                picker.moved = true;
                picker.reveal.set(true);
            }
            "up" => {
                picker.highlighted = picker.highlighted.saturating_sub(1);
                picker.moved = true;
                picker.reveal.set(true);
            }
            "escape" => {
                self.picker = None;
                self.focus.focus(window, cx);
            }
            "enter" => {
                let typed = picker::typed_path(&picker.query, Self::home(cx).as_deref());
                match typed {
                    Some(path) => self.set_root(Some(path), cx),
                    None => {
                        if let Some(index) = visible.get(picker.highlighted).copied() {
                            self.activate_picker_item(index, window, cx);
                        }
                    }
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn activate_picker_item(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self
            .picker
            .as_ref()
            .and_then(|picker| picker.items.get(index))
            .cloned()
        else {
            return;
        };
        match item.path {
            Some(path) => {
                let is_own_worktree = !self.context.is_peer_pane()
                    && matches!(item.kind, PickerKind::Worktree(_))
                    && matches!(
                        &self.body,
                        Body::Root(state)
                            if state
                                .root
                                .own_checkout_top
                                .as_deref()
                                .is_some_and(|own| picker::same_checkout_path(own, &path))
                    );
                self.set_root((!is_own_worktree).then_some(path), cx);
                self.focus.focus(window, cx);
            }
            None => self.browse(cx),
        }
    }

    fn open_root_overflow_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root_path) = self.root_path().map(Path::to_path_buf) else {
            return;
        };
        type RootMenuAction = Box<dyn Fn(&mut FilesView, &mut Window, &mut Context<FilesView>)>;
        let mut items = Vec::new();
        let mut actions: Vec<RootMenuAction> = Vec::new();
        items.push(MenuItem::new(crate::i18n::message("ui.copy_path")).icon("copy.svg"));
        let copied = root_path.clone();
        actions.push(Box::new(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(
                copied.to_string_lossy().into_owned(),
            ));
        }));
        items.push(MenuItem::new(reveal_label()).icon("app-window.svg"));
        let reveal_path = root_path;
        actions.push(Box::new(move |_, _, cx| {
            #[cfg(windows)]
            reveal_in_explorer(&reveal_path, cx);
            #[cfg(not(windows))]
            {
                let path = reveal_path.clone();
                let task = cx.background_spawn(async move { reveal(path) });
                cx.spawn(async move |this, cx| {
                    if let Err(error) = task.await {
                        let _ = this.update(cx, |this, cx| {
                            this.error = Some(error.into());
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }));
        if self.context.is_peer_pane() && self.tree_ref().and_then(FileTree::scope_prefix).is_some()
        {
            items.push(
                MenuItem::new(crate::i18n::message("ui.show_whole_checkout"))
                    .icon("folder-tree.svg"),
            );
            actions.push(Box::new(|this, _, cx| {
                this.apply_peer_tree_filter(None, cx);
            }));
        }
        items.push(
            MenuItem::new(crate::i18n::message("ui.choose_another_folder")).icon("folder.svg"),
        );
        actions.push(Box::new(|this, _, cx| {
            this.browse(cx);
        }));
        let actions = Rc::new(actions);
        let root = cx.weak_entity();
        let dismiss_root = root.clone();
        let return_focus = self.focus.clone();
        let menu = cx.new(move |menu_cx| {
            ContextMenu::new(
                "files-root-overflow-menu",
                menu_cx.focus_handle(),
                event.position,
                items,
                Rc::new(move |index, window, cx| {
                    let actions = actions.clone();
                    let _ = root.update(cx, |this, cx| {
                        if let Some(action) = actions.get(index) {
                            action(this, window, cx);
                        }
                    });
                }),
                Rc::new(move |_, cx| {
                    let _ = dismiss_root.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                    });
                }),
            )
            .return_focus(Some(return_focus))
        });
        menu.read(cx).focus_handle().focus(window, cx);
        self.menu = Some(menu);
        cx.notify();
    }

    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let (name, icon, missing) = match &self.body {
            Body::Root(state) => (
                state.root.name.clone(),
                match &state.root.git {
                    Some(git) if git.worktree == WorktreeKind::Linked => "git-branch.svg",
                    Some(_) => "folder-git-2.svg",
                    None => "folder.svg",
                },
                false,
            ),
            Body::Missing { path } => (picker::folder_name(path), "git-branch.svg", true),
            Body::WslStopped { path, .. } => (picker::folder_name(path), "folder.svg", true),
            _ => return div().into_any_element(),
        };
        let anchor = self.picker_anchor.clone();
        let open = self.picker.is_some();
        let ink = if missing {
            theme::faint()
        } else {
            theme::text()
        };
        let trigger = div()
            .id("files-root-picker")
            .when(cfg!(test), |element| {
                element.debug_selector(|| "FILES_ROOT_BUTTON".into())
            })
            .relative()
            .min_w(px(0.))
            .h(px(28.))
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded_md()
            .cursor_pointer()
            .text_color(ink)
            .when(open, |element| {
                element.bg(theme::with_alpha(theme::surface_selected(), 0.6))
            })
            .hover(|element| element.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_picker(window, cx)))
            .child(
                canvas(move |bounds, _, _| anchor.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(svg().flex_none().size(px(14.)).path(icon).text_color(ink))
            .child(
                div()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(theme::text_ui())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(
                svg()
                    .flex_none()
                    .size(px(12.))
                    .path("chevron-down.svg")
                    .text_color(theme::muted()),
            );

        let action_btn = |id: &'static str,
                          selector: &'static str,
                          icon_path: &'static str,
                          tip_key: &'static str| {
            div()
                .id(id)
                .when(cfg!(test), move |element| {
                    element.debug_selector(move || selector.into())
                })
                .flex_none()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .hover(|element| element.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                .tooltip(move |_, cx| {
                    runner_app::ui::tooltip::tooltip_view(crate::i18n::t(tip_key), cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    svg()
                        .size(px(13.))
                        .path(icon_path)
                        .text_color(theme::muted()),
                )
        };

        let top_row = div()
            .when(cfg!(test), |element| {
                element.debug_selector(|| "FILES_ROOT_HEADER".into())
            })
            .flex_none()
            .h(px(38.))
            .pl(px(8.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap_1()
            .text_size(theme::text_meta())
            .child(div().min_w(px(0.)).flex_shrink(1.).child(trigger))
            .child(div().flex_1())
            .when(!missing, |element| {
                element
                    .child(
                        action_btn(
                            "files-collapse-all",
                            "FILES_COLLAPSE_ALL",
                            "chevrons-down-up.svg",
                            "ui.collapse_all_folders",
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.collapse_all_folders(cx))),
                    )
                    .child(
                        action_btn(
                            "files-refresh",
                            "FILES_REFRESH",
                            "refresh-cw.svg",
                            "ui.refresh",
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_tree(cx))),
                    )
                    .child(
                        div()
                            .id("files-root-more")
                            .when(cfg!(test), |el| {
                                el.debug_selector(|| "FILES_ROOT_MORE".into())
                            })
                            .flex_none()
                            .size(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|el| el.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                            .tooltip(|_, cx| {
                                runner_app::ui::tooltip::tooltip_view(
                                    crate::i18n::t("ui.more_actions"),
                                    cx,
                                )
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.open_root_overflow_menu(event, window, cx);
                                }),
                            )
                            .child(
                                svg()
                                    .size(px(13.))
                                    .path("more-horizontal.svg")
                                    .text_color(theme::muted()),
                            ),
                    )
            });

        let following_bar = self.context.following.clone().map(|following| {
            div()
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "FILES_FOLLOWING_BADGE".into())
                })
                .flex_none()
                .px(px(10.))
                .py(px(4.))
                .bg(theme::with_alpha(theme::raised(), 0.45))
                .border_t_1()
                .border_color(theme::border())
                .text_size(theme::text_caption())
                .text_color(theme::muted())
                .truncate()
                .child(following)
        });

        let scope_bar = self
            .context
            .is_peer_pane()
            .then(|| {
                self.tree_ref()
                    .and_then(FileTree::scope_prefix)
                    .map(str::to_owned)
            })
            .flatten()
            .map(|scope| {
                div()
                    .when(cfg!(test), |el| {
                        let scope_copy = scope.clone();
                        el.debug_selector(move || format!("FILES_TREE_FILTER {scope_copy}"))
                    })
                    .flex_none()
                    .px(px(10.))
                    .py(px(4.))
                    .bg(theme::with_alpha(theme::raised(), 0.45))
                    .border_t_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(theme::text_caption())
                    .child(
                        svg()
                            .flex_none()
                            .size(px(11.))
                            .path("folder-tree.svg")
                            .text_color(theme::muted()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(theme::muted())
                            .child(scope),
                    )
                    .child(
                        div()
                            .id("files-show-whole-checkout")
                            .when(cfg!(test), |el| {
                                el.debug_selector(|| "FILES_SHOW_WHOLE_CHECKOUT".into())
                            })
                            .flex_none()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_color(theme::accent())
                            .hover(|el| el.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply_peer_tree_filter(None, cx);
                            }))
                            .child(crate::i18n::text("ui.show_whole_checkout")),
                    )
            });

        let controls = (!missing).then(|| {
            let is_git = self.root_is_git();
            let status = self.tree_ref().and_then(|tree| tree.status());
            let changed_count = status.map_or(0, |s| s.changed);
            let reading_status = is_git && status.is_none();
            let active_filter = if is_git { self.filter } else { TreeFilter::All };

            let segmented = is_git.then(|| {
                let seg = |id: &'static str,
                           selector: &'static str,
                           active: bool,
                           target: TreeFilter,
                           label: AnyElement| {
                    div()
                        .id(id)
                        .when(cfg!(test), move |el| {
                            el.debug_selector(move || {
                                if active {
                                    format!("{selector} active")
                                } else {
                                    selector.into()
                                }
                            })
                        })
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(22.))
                        .px(px(6.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.))
                        .cursor_pointer()
                        .text_size(theme::text_meta())
                        .when(active, |el| {
                            el.bg(theme::raised())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                        })
                        .when(!active, |el| {
                            el.text_color(theme::muted())
                                .hover(|h| h.text_color(theme::text()))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.filter != target {
                                this.filter = target;
                                cx.notify();
                            }
                        }))
                        .child(label)
                };

                let changed_label = div()
                    .when(cfg!(test) && changed_count > 0, |el| {
                        el.debug_selector(move || format!("FILES_CHANGED {changed_count}"))
                    })
                    .when(cfg!(test) && reading_status, |el| {
                        el.debug_selector(|| "FILES_STATUS_READING".into())
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .truncate()
                    .when(changed_count > 0, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .size(px(5.))
                                .rounded_full()
                                .bg(theme::warning()),
                        )
                    })
                    .when(reading_status, |el| {
                        el.child(
                            svg()
                                .flex_none()
                                .size(px(11.))
                                .path("loader.svg")
                                .text_color(theme::faint()),
                        )
                    })
                    .child(if changed_count > 0 {
                        crate::i18n::tf(
                            "files.changed_count",
                            &[("count", changed_count.to_string())],
                        )
                    } else {
                        crate::i18n::text("files.changed_tab").to_owned()
                    })
                    .into_any_element();

                div()
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "FILES_FILTER_TABS".into())
                    })
                    .p(px(2.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(seg(
                        "files-filter-all",
                        "FILES_FILTER_ALL",
                        active_filter == TreeFilter::All,
                        TreeFilter::All,
                        div()
                            .truncate()
                            .child(crate::i18n::text("files.all_files"))
                            .into_any_element(),
                    ))
                    .child(seg(
                        "files-filter-changed",
                        "FILES_FILTER_CHANGED",
                        active_filter == TreeFilter::Changed,
                        TreeFilter::Changed,
                        changed_label,
                    ))
            });

            let shortcut = crate::surfaces::files::settings(cx)
                .and_then(|s| crate::keymap::effective_binding("search-files", &s.keymap_overrides))
                .map(|combo| crate::keymap::format_combo(&combo));

            let find_bar = div()
                .id("files-search")
                .when(cfg!(test), |element| {
                    element.debug_selector(|| "FILES_SEARCH".into())
                })
                .h(px(28.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel())
                .cursor_pointer()
                .when(self.finder.is_some(), |element| {
                    element.bg(theme::surface_selected())
                })
                .hover(|element| element.bg(theme::with_alpha(theme::raised(), 0.7)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| this.toggle_finder(window, cx)))
                .child(
                    svg()
                        .flex_none()
                        .size(px(13.))
                        .path("search.svg")
                        .text_color(theme::faint()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(theme::text_meta())
                        .text_color(theme::faint())
                        .child(crate::i18n::text("ui.find_files")),
                )
                .children(shortcut.map(|combo| {
                    div()
                        .flex_none()
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(theme::text_micro())
                        .text_color(theme::faint())
                        .child(combo)
                }));

            div()
                .flex_none()
                .px(px(8.))
                .pb(px(8.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(segmented)
                .child(find_bar)
        });

        div()
            .flex_none()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(theme::border())
            .child(top_row)
            .children(following_bar)
            .children(scope_bar)
            .children(controls)
            .into_any_element()
    }

    pub(in super::super) fn root_is_git(&self) -> bool {
        matches!(&self.body, Body::Root(state) if state.root.git.is_some())
    }

    pub(super) fn render_picker(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let visible = picker::filter(&picker.items, &picker.query);
        let mut rows = Vec::new();
        let mut last_kind: Option<PickerKind> = None;
        for (position, index) in visible.iter().copied().enumerate() {
            let item = &picker.items[index];
            let section = match (last_kind, item.kind) {
                (Some(PickerKind::Project), PickerKind::Project)
                | (Some(PickerKind::Recent), PickerKind::Recent)
                | (Some(PickerKind::Worktree(_)), PickerKind::Worktree(_)) => None,
                (_, PickerKind::Project) => Some(crate::i18n::text("ui.projects")),
                (_, PickerKind::Recent) => Some(crate::i18n::text("ui.recent")),
                _ => None,
            };
            let divider = last_kind.is_some()
                && last_kind != Some(item.kind)
                && !matches!(
                    (last_kind, item.kind),
                    (Some(PickerKind::Worktree(_)), PickerKind::Worktree(_))
                );
            last_kind = Some(item.kind);
            if divider {
                rows.push(
                    div()
                        .my(px(4.))
                        .h(px(1.))
                        .bg(theme::border())
                        .into_any_element(),
                );
            }
            if let Some(section) = section {
                rows.push(
                    div()
                        .px(px(10.))
                        .pt(px(4.))
                        .pb(px(2.))
                        .text_size(theme::text_meta())
                        .text_color(theme::faint())
                        .child(section)
                        .into_any_element(),
                );
            }
            let highlighted = position == picker.highlighted;
            if highlighted && picker.reveal.replace(false) {
                picker.scroll.scroll_to_item(rows.len());
            }
            let icon = if item.current {
                "check.svg"
            } else {
                match item.kind {
                    PickerKind::Worktree(WorktreeKind::Main) => "folder-git-2.svg",
                    PickerKind::Worktree(WorktreeKind::Linked) => "git-branch.svg",
                    PickerKind::Recent | PickerKind::Project => "folder.svg",
                    PickerKind::ChooseFolder => "folder-search.svg",
                }
            };
            rows.push(
                div()
                    .id(("files-picker-item", position))
                    .when(cfg!(test), |element| {
                        element.debug_selector(move || format!("FILES_PICKER_ITEM {position}"))
                    })
                    .px(px(10.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded_md()
                    .cursor_pointer()
                    .when(highlighted, |element| element.bg(theme::surface_selected()))
                    .hover(|element| element.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_picker_item(index, window, cx)
                    }))
                    .child(
                        svg()
                            .flex_none()
                            .size(px(14.))
                            .path(icon)
                            .text_color(if item.current {
                                theme::accent()
                            } else {
                                theme::muted()
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_size(theme::text_ui())
                                            .text_color(theme::text())
                                            .child(item.title.clone()),
                                    )
                                    .when_some(item.session_label.as_ref(), |row, label| {
                                        row.child(
                                            div()
                                                .flex_none()
                                                .text_size(theme::text_meta())
                                                .text_color(if label.is_own {
                                                    theme::muted()
                                                } else {
                                                    theme::faint()
                                                })
                                                .child(label.text.clone()),
                                        )
                                    }),
                            )
                            .when(
                                !item.subtitle.is_empty() || item.uncommitted.is_some(),
                                |element| {
                                    element.child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .min_w(px(0.))
                                            .text_size(theme::text_meta())
                                            .text_color(theme::faint())
                                            .when(!item.subtitle.is_empty(), |sub| {
                                                sub.child(
                                                    div()
                                                        .min_w(px(0.))
                                                        .truncate()
                                                        .child(item.subtitle.clone()),
                                                )
                                            })
                                            .when_some(item.uncommitted, |sub, count| {
                                                let (text, color) = if count == 0 {
                                                    (
                                                        crate::i18n::text("changes.clean")
                                                            .to_owned(),
                                                        theme::faint(),
                                                    )
                                                } else {
                                                    (
                                                        crate::i18n::tn(
                                                            "changes.uncommitted_count",
                                                            count,
                                                        ),
                                                        theme::warning(),
                                                    )
                                                };
                                                sub.when(!item.subtitle.is_empty(), |s| {
                                                    s.child(div().flex_none().child("·"))
                                                })
                                                .child(
                                                    div().flex_none().text_color(color).child(text),
                                                )
                                            }),
                                    )
                                },
                            ),
                    )
                    .into_any_element(),
            );
        }
        let content = div()
            .when(cfg!(test), |element| {
                element.debug_selector(|| "FILES_PICKER".into())
            })
            .flex()
            .flex_col()
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::raised())
            .shadow_2xl()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_none()
                    .h(px(40.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        svg()
                            .flex_none()
                            .size(px(14.))
                            .path("search.svg")
                            .text_color(theme::faint()),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(picker.field.clone())),
            )
            .child(
                div()
                    .id("files-picker-list")
                    .when(cfg!(test), |element| {
                        element.debug_selector(|| "FILES_PICKER_LIST".into())
                    })
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .track_scroll(&picker.scroll)
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .into_any_element();
        let root = cx.entity();
        Some(popup_layer_sized(
            self.picker_anchor.get(),
            window,
            PopupWidth::Fixed(px(PICKER_WIDTH)),
            content,
            Rc::new(move |window, cx| {
                root.update(cx, |this, cx| {
                    this.picker = None;
                    this.focus.focus(window, cx);
                    cx.notify();
                })
            }),
        ))
    }

    pub(super) fn render_message(
        &self,
        selector: &'static str,
        icon: &'static str,
        title: &'static str,
        body: String,
        actions: Option<AnyElement>,
    ) -> AnyElement {
        div()
            .when(cfg!(test), |element| {
                element.debug_selector(move || selector.into())
            })
            .flex_1()
            .min_h(px(0.))
            .px(px(28.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .text_center()
            .child(svg().size(px(28.)).path(icon).text_color(theme::faint()))
            .child(
                div()
                    .text_size(theme::text_body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .map(|element| {
                        #[cfg(test)]
                        let element = crate::theme_snapshot::record_text("FILES_TITLE", element);
                        element
                    })
                    .child(title),
            )
            .child(
                div()
                    .text_size(theme::text_ui())
                    .text_color(theme::muted())
                    .map(|element| {
                        #[cfg(test)]
                        let element = crate::theme_snapshot::record_text("FILES_BODY", element);
                        element
                    })
                    .child(body),
            )
            .children(actions.map(|actions| div().pt(px(8.)).child(actions)))
            .into_any_element()
    }

    pub(super) fn render_choose(&self, cx: &mut Context<Self>) -> AnyElement {
        let home = Self::home(cx);
        let entry = |id: (&'static str, usize),
                     name: String,
                     path: PathBuf,
                     cx: &mut Context<Self>| {
            let subtitle = abbreviate_home(HomePath::Native(&path, home.as_deref()));
            div()
                .id(id)
                .when(cfg!(test), |element| {
                    element.debug_selector(move || format!("FILES_CHOOSE {} {}", id.0, id.1))
                })
                .px(px(10.))
                .py(px(7.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded_md()
                .cursor_pointer()
                .hover(|element| element.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_root(Some(path.clone()), cx)))
                .child(
                    svg()
                        .flex_none()
                        .size(px(16.))
                        .path("folder.svg")
                        .text_color(theme::muted()),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(theme::text_ui())
                                .text_color(theme::text())
                                .child(name),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(theme::text_meta())
                                .text_color(theme::faint())
                                .child(subtitle),
                        ),
                )
                .into_any_element()
        };
        let section = |label: &'static str| {
            div()
                .px(px(12.))
                .pt(px(14.))
                .pb(px(4.))
                .text_size(theme::text_meta())
                .text_color(theme::faint())
                .child(label)
        };
        let projects = self
            .projects(cx)
            .into_iter()
            .enumerate()
            .map(|(index, (name, path))| entry(("files-choose-project", index), name, path, cx))
            .collect::<Vec<_>>();
        let recent = self
            .recent
            .clone()
            .into_iter()
            .enumerate()
            .map(|(index, path)| {
                entry(
                    ("files-choose-recent", index),
                    picker::folder_name(&path),
                    path,
                    cx,
                )
            })
            .collect::<Vec<_>>();
        let browse = cx.entity();
        div()
            .id("files-choose")
            .when(cfg!(test), |element| {
                element.debug_selector(|| "FILES_CHOOSE".into())
            })
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .px(px(16.))
            .pt(px(28.))
            .pb(px(16.))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        svg()
                            .size(px(22.))
                            .path("folder-open.svg")
                            .text_color(theme::faint()),
                    )
                    .child(
                        div()
                            .pt(px(4.))
                            .text_size(theme::text_body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .map(|element| {
                                #[cfg(test)]
                                let element =
                                    crate::theme_snapshot::record_text("FILES_TITLE", element);
                                element
                            })
                            .child(crate::i18n::text("ui.choose_a_folder_to_show")),
                    )
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::muted())
                            .child(crate::i18n::tf(
                                "format.files_choose_folder_body",
                                &[("subject", self.noun())],
                            )),
                    ),
            )
            .child(
                div()
                    .pt(px(16.))
                    .relative()
                    .child(self.choose_field.clone())
                    .child(
                        div()
                            .absolute()
                            .top(px(16.))
                            .right(px(4.))
                            .bottom_0()
                            .flex()
                            .items_center()
                            .child(
                                IconButton::new("files-browse", "folder-search.svg")
                                    .tooltip(crate::i18n::text("ui.browse"))
                                    .on_press(move |_, cx| {
                                        browse.update(cx, |this, cx| this.browse(cx))
                                    }),
                            ),
                    ),
            )
            .when(!projects.is_empty(), |element| {
                element
                    .child(section(crate::i18n::text("ui.projects")))
                    .children(projects)
            })
            .when(!recent.is_empty(), |element| {
                element
                    .child(section(crate::i18n::text("ui.recent")))
                    .children(recent)
            })
            .into_any_element()
    }

    pub(super) fn render_missing(&self, path: &Path, cx: &mut Context<Self>) -> AnyElement {
        let project = self
            .own_project(cx)
            .filter(|(_, p)| !picker::same_checkout_path(p, path));
        let show_root = cx.entity();
        let choose_root = cx.entity();
        let peer_close = self.peer_close_callback.clone();
        let actions = div()
            .flex()
            .gap_2()
            .justify_center()
            .children(project.map(|(name, path)| {
                Button::new(
                    "files-show-main-checkout",
                    crate::i18n::tf("format.show_folder", &[("name", name)]),
                )
                .variant(ButtonVariant::Secondary)
                .debug_selector("FILES_SHOW_MAIN")
                .on_press(move |_, cx| {
                    let path = path.clone();
                    show_root.update(cx, |this, cx| this.set_root(Some(path), cx));
                })
            }))
            .child(
                Button::new("files-choose-root", crate::i18n::text("ui.choose_ellipsis"))
                    .variant(ButtonVariant::Outline)
                    .on_press(move |window, cx| {
                        choose_root.update(cx, |this, cx| this.toggle_picker(window, cx))
                    }),
            )
            .children(peer_close.map(|on_close| {
                Button::new("files-missing-close", crate::i18n::text("ui.close"))
                    .variant(ButtonVariant::Outline)
                    .debug_selector("FILES_MISSING_CLOSE")
                    .on_press(move |window, cx| on_close(window, cx))
            }))
            .into_any_element();
        let shown = compact_missing_path(path);
        self.render_message(
            "FILES_MISSING",
            "folder-x.svg",
            crate::i18n::text("ui.this_folder_no_longer_exists"),
            crate::i18n::tf("format.folder_was_moved_or_deleted", &[("path", shown)]),
            Some(actions),
        )
    }

    pub(super) fn render_wsl_stopped(
        &self,
        path: &Path,
        distro: &str,
        waking: bool,
        error: Option<&SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wake_root = cx.entity();
        let choose_root = cx.entity();
        let buttons = div()
            .flex()
            .gap_2()
            .justify_center()
            .child(
                Button::new(
                    "files-wake-wsl",
                    if waking {
                        crate::i18n::text("wsl.waking")
                    } else {
                        crate::i18n::text("wsl.wake_button")
                    },
                )
                .variant(ButtonVariant::Secondary)
                .loading(waking)
                .disabled(waking)
                .debug_selector("FILES_WAKE_WSL")
                .on_press(move |_, cx| {
                    wake_root.update(cx, |this, cx| this.wake_wsl_root(cx));
                }),
            )
            .child(
                Button::new("files-choose-root", crate::i18n::text("ui.choose_ellipsis"))
                    .variant(ButtonVariant::Outline)
                    .disabled(waking)
                    .on_press(move |window, cx| {
                        choose_root.update(cx, |this, cx| this.toggle_picker(window, cx))
                    }),
            );
        let actions = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .child(buttons)
            .children(error.map(|message| {
                div()
                    .text_size(theme::text_meta())
                    .text_color(theme::danger())
                    .child(message.clone())
            }))
            .into_any_element();
        let shown = compact_missing_path(path);
        self.render_message(
            "FILES_WSL_STOPPED",
            "folder.svg",
            crate::i18n::text("wsl.files_stopped_title"),
            crate::i18n::tf(
                "wsl.files_stopped_body",
                &[("distro", distro.to_owned()), ("path", shown)],
            ),
            Some(actions),
        )
    }
}
