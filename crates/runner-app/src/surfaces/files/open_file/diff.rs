use super::*;

impl UnifiedViewer {
    fn expected_hunk_blobs(&self, key: &TabKey) -> Option<(Option<String>, Option<String>)> {
        if key.target == SelectedTarget::Uncommitted
            && let Some(entry) = self
                .uncommitted_files
                .as_ref()
                .and_then(|files| files.get(&key.path))
            && (entry.old_blob_id.is_some() || entry.new_blob_id.is_some())
        {
            return Some((entry.old_blob_id.clone(), entry.new_blob_id.clone()));
        }
        let doc = self.docs.get(key)?;
        if doc.hint_old_blob_id.is_some() || doc.hint_new_blob_id.is_some() {
            Some((doc.hint_old_blob_id.clone(), doc.hint_new_blob_id.clone()))
        } else {
            None
        }
    }

    pub(super) fn reconcile_diff_tabs(
        &mut self,
        refresh_active_diffs: bool,
        viewed_snapshot_rev: Option<u64>,
        authoritative_uncommitted: bool,
        flush_token: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) {
        let clean_keys: Vec<TabKey> = self
            .docs
            .iter()
            .filter(|(key, doc)| {
                !key.is_outside()
                    && key.target == SelectedTarget::Uncommitted
                    && ((!doc.has_changes_target && matches!(doc.content, Content::Deleted(_)))
                        || ((!doc.has_changes_target || authoritative_uncommitted)
                            && self.has_uncommitted_diff(&key.path) == Some(false)))
            })
            .map(|(k, _)| k.clone())
            .collect();
        let mut to_read = Vec::new();
        for key in clean_keys {
            if let Some(doc) = self.docs.get_mut(&key) {
                let was_diff = doc.mode == DocMode::Diff;
                doc.mode = DocMode::Code;
                doc.clear_uncommitted_diff_hints();
                if was_diff || matches!(doc.content, Content::Idle) {
                    to_read.push(key.clone());
                }
            }
            if !self.changes_rail_shown
                && let Some(idx) = self.tabs.position_key(&key)
            {
                self.tabs.pin(idx);
            }
        }
        for key in to_read {
            self.read_file(key, cx);
        }
        // Apply fresh authoritative metadata and viewed marks from `changes_files(Uncommitted)`
        // atomically per blob pair so a newer viewed toggle on an older version can never
        // attach to a newer blob pair.
        if let Some(started_rev) = viewed_snapshot_rev
            && let Some(files) = self.uncommitted_files.as_ref()
        {
            for (key, doc) in &mut self.docs {
                if key.is_outside() || key.target != SelectedTarget::Uncommitted {
                    continue;
                }
                let Some(entry) = files.get(&key.path) else {
                    continue;
                };
                doc.working_tree_missing = Some(entry.status == FileStatus::Deleted);
                doc.apply_list_entry_viewed(entry, started_rev, &mut self.viewed_revision, cx);
            }
        }
        // Only fetch Code-mode hunks for modified files whose blob pair is not yet cached,
        // and invalidate stale cached diffs while skipping duplicate hunk loads when a
        // same-flush diff load is already in flight (which will also populate hunks).
        let mut code_hunk_keys: Vec<TabKey> = Vec::new();
        for (key, doc) in &mut self.docs {
            if key.is_outside()
                || doc.mode != DocMode::Code
                || key.target != SelectedTarget::Uncommitted
                || doc.is_working_tree_deleted(key)
            {
                continue;
            }
            let Some(entry) = self
                .uncommitted_files
                .as_ref()
                .and_then(|files| files.get(&key.path))
            else {
                continue;
            };
            let entry_key = DiffMetaKey::from_entry(&key.target, None, entry);
            let matches_loaded = entry_key.has_blobs()
                && matches!(
                    &doc.diff,
                    FileTabDiff::Loaded(loaded)
                        if DiffMetaKey::from_loaded(loaded) == entry_key
                );
            let same_flush_diff_in_flight = doc.diff_reading
                && flush_token.is_some()
                && doc.diff_started_flush == flush_token
                && doc.diff_reading_meta.as_ref().is_none_or(|m| {
                    m.status == entry_key.status
                        && m.conflicted == entry_key.conflicted
                        && m.base == entry_key.base
                });
            if matches_loaded {
                doc.invalidate_conflicting_diff_flight(&entry_key, flush_token);
            } else if !same_flush_diff_in_flight {
                doc.diff = FileTabDiff::Idle;
                doc.diff_reading = false;
                doc.diff_reading_meta = None;
                doc.diff_started_flush = None;
                doc.diff_read += 1;
            }
            if same_flush_diff_in_flight {
                continue;
            }
            let blobs_known = entry.old_blob_id.is_some() || entry.new_blob_id.is_some();
            let needs_hunks = if !blobs_known {
                refresh_active_diffs || doc.hunk_lines.is_empty()
            } else {
                doc.hunk_blobs.as_ref()
                    != Some(&(entry.old_blob_id.clone(), entry.new_blob_id.clone()))
            };
            if needs_hunks {
                code_hunk_keys.push(key.clone());
            }
        }
        for key in code_hunk_keys {
            self.load_code_hunks_with(key, false, flush_token, cx);
        }

        let mut active_diff_keys: Vec<(TabKey, Option<DiffMetaKey>)> = Vec::new();
        for (key, doc) in &mut self.docs {
            if key.is_outside()
                || key.target != SelectedTarget::Uncommitted
                || doc.mode != DocMode::Diff
            {
                continue;
            }
            if let Some(entry) = self
                .uncommitted_files
                .as_ref()
                .and_then(|files| files.get(&key.path))
            {
                let entry_key = DiffMetaKey::from_entry(&key.target, None, entry);
                let matches_loaded = entry_key.has_blobs()
                    && matches!(
                        &doc.diff,
                        FileTabDiff::Loaded(loaded)
                            if DiffMetaKey::from_loaded(loaded) == entry_key
                    );
                if matches_loaded {
                    doc.invalidate_conflicting_diff_flight(&entry_key, flush_token);
                    continue;
                }
                let same_flush_in_flight = doc.diff_reading
                    && flush_token.is_some()
                    && doc.diff_started_flush == flush_token
                    && doc.diff_reading_meta.as_ref().is_none_or(|m| {
                        m.status == entry_key.status
                            && m.conflicted == entry_key.conflicted
                            && m.base == entry_key.base
                    });
                let same_meta_in_flight = doc.diff_reading
                    && entry_key.has_blobs()
                    && doc.diff_reading_meta.as_ref() == Some(&entry_key);
                if same_flush_in_flight || same_meta_in_flight {
                    continue;
                }
                if refresh_active_diffs || doc.diff_reading {
                    active_diff_keys.push((key.clone(), Some(entry_key)));
                }
            } else if refresh_active_diffs && !doc.diff_reading {
                active_diff_keys.push((key.clone(), None));
            }
        }
        for (key, meta) in active_diff_keys {
            self.load_tab_diff_with(key, false, flush_token, meta, cx);
        }
    }

    /// Lightweight diff-hunk fetch for Code mode so modified files opened
    /// directly from `Files` show the `[ ]` hunk indicator and support `[`/`]`
    /// without waiting for the user to visit Diff mode first.
    pub(super) fn load_code_hunks(&mut self, key: TabKey, cx: &mut Context<Self>) {
        self.load_code_hunks_with(key, false, None, cx);
    }

    pub(super) fn load_code_hunks_with(
        &mut self,
        key: TabKey,
        force: bool,
        flush_token: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) {
        if key.is_outside() {
            return;
        }
        let Some(root) = self.root_path().map(PathBuf::from) else {
            return;
        };
        let target_blobs = self.expected_hunk_blobs(&key);
        if !force && let Some(doc) = self.docs.get(&key) {
            if doc.mode != DocMode::Code {
                return;
            }
            if doc.diff_reading && flush_token.is_some() && doc.diff_started_flush == flush_token {
                return;
            }
            if doc.hunk_reading {
                let same_flush = flush_token.is_some() && doc.hunk_started_flush == flush_token;
                let same_blobs = target_blobs.is_none()
                    || doc.hunk_reading_blobs.is_none()
                    || doc.hunk_reading_blobs == target_blobs;
                if same_flush || same_blobs {
                    return;
                }
            } else if let Some(blobs) = target_blobs.as_ref()
                && doc.hunk_blobs.as_ref() == Some(blobs)
            {
                return;
            }
        }
        self.next_hunk_read += 1;
        let seq = self.next_hunk_read;
        let started_uncommitted_applied_seq = self.uncommitted_applied_seq;
        let requested_base = match self.docs.get_mut(&key) {
            Some(doc) if doc.mode == DocMode::Code => {
                doc.hunk_read = seq;
                doc.hunk_reading = true;
                doc.hunk_reading_blobs = target_blobs;
                doc.hunk_started_flush = flush_token;
                if flush_token.is_some() {
                    doc.hunk_last_flush = flush_token;
                }
                doc.expected_base(&key).map(str::to_owned)
            }
            _ => return,
        };
        #[cfg(test)]
        let hold_rx = self.hold_hunks.then(|| {
            let (tx, rx) = futures::channel::oneshot::channel();
            self.held_hunks.push(tx);
            rx
        });
        let relative = key.path.clone();
        let proto_target = key.target.to_protocol();
        let req_base = requested_base.clone();
        let client = self.client.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move {
            let diff =
                client.changes_diff(&root, &proto_target, &relative, req_base.as_deref(), false)?;
            let lines = match &diff.body {
                runner_core::protocol::changes::DiffBody::Text { hunks, .. } => {
                    hunks.iter().map(|h| h.new_start.max(1)).collect::<Vec<_>>()
                }
                _ => Vec::new(),
            };
            Ok::<_, ClientError>((lines, diff.old_blob_id, diff.new_blob_id))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            #[cfg(test)]
            if let Some(rx) = hold_rx {
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let Some(doc) = this.docs.get_mut(&key) else {
                    return;
                };
                if doc.hunk_read != seq || requested_base.as_deref() != doc.expected_base(&key) {
                    return;
                }
                doc.hunk_reading = false;
                doc.hunk_reading_blobs = None;
                doc.hunk_started_flush = None;
                if let Ok((lines, old_blob, new_blob)) = result {
                    let returned_blobs = (old_blob, new_blob);
                    doc.hunk_lines = lines;
                    doc.hunk_blobs = Some(returned_blobs.clone());
                    let needs_reconcile = key.target == SelectedTarget::Uncommitted
                        && doc.mode == DocMode::Code
                        && this.uncommitted_applied_seq > started_uncommitted_applied_seq
                        && this
                            .uncommitted_files
                            .as_ref()
                            .and_then(|files| files.get(&key.path))
                            .is_some_and(|entry| {
                                (entry.old_blob_id.is_some() || entry.new_blob_id.is_some())
                                    && (entry.old_blob_id != returned_blobs.0
                                        || entry.new_blob_id != returned_blobs.1)
                            });
                    cx.notify();
                    if needs_reconcile {
                        this.load_code_hunks_with(key, true, None, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn load_tab_diff(&mut self, key: TabKey, cx: &mut Context<Self>) {
        self.load_tab_diff_with(key, false, None, None, cx);
    }

    pub(super) fn load_tab_diff_with(
        &mut self,
        key: TabKey,
        force: bool,
        flush_token: Option<(u64, u64)>,
        expected_meta: Option<DiffMetaKey>,
        cx: &mut Context<Self>,
    ) {
        if key.is_outside() {
            return;
        }
        let Some(root) = self.root_path().map(PathBuf::from) else {
            return;
        };
        let meta = expected_meta.or_else(|| {
            self.docs
                .get(&key)
                .and_then(|doc| doc.current_hint_meta_key(&key))
        });
        if !force
            && let Some(doc) = self.docs.get(&key)
            && doc.diff_reading
        {
            let same_flush = flush_token.is_some()
                && doc.diff_started_flush == flush_token
                && meta.as_ref().is_none_or(|ek| {
                    doc.diff_reading_meta.as_ref().is_none_or(|m| {
                        m.status == ek.status && m.conflicted == ek.conflicted && m.base == ek.base
                    })
                });
            let same_meta = match (&doc.diff_reading_meta, &meta) {
                (Some(in_flight), Some(wanted)) => in_flight == wanted,
                (None, None) => true,
                _ => false,
            };
            if same_flush || same_meta {
                return;
            }
        }
        self.next_diff_read += 1;
        let seq = self.next_diff_read;
        let started_viewed_rev = self.viewed_revision;
        let started_uncommitted_applied_seq = self.uncommitted_applied_seq;
        let requested_base = match self.docs.get_mut(&key) {
            Some(doc) => {
                doc.diff_read = seq;
                doc.diff_reading = true;
                doc.diff_reading_meta = meta;
                doc.diff_started_flush = flush_token;
                if flush_token.is_some() {
                    doc.diff_last_flush = flush_token;
                }
                let req_base = doc.expected_base(&key).map(str::to_owned);
                let keep_existing = matches!(
                    &doc.diff,
                    FileTabDiff::Loaded(loaded)
                        if loaded.target == key.target
                            && loaded.base == req_base
                            && loaded.path == key.path
                );
                if !keep_existing {
                    doc.diff = FileTabDiff::Loading;
                }
                req_base
            }
            None => return,
        };
        #[cfg(test)]
        let hold_rx = self.hold_diffs.then(|| {
            let (tx, rx) = futures::channel::oneshot::channel();
            self.held_diffs.push(tx);
            rx
        });
        let relative = key.path.clone();
        let target_is_uncommitted = key.target == SelectedTarget::Uncommitted;
        let proto_target = key.target.to_protocol();
        let req_base = requested_base.clone();
        let want_bytes = raster_image_format(&relative).is_some();
        let client = self.client.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move {
            let diff = client.changes_diff(
                &root,
                &proto_target,
                &relative,
                req_base.as_deref(),
                want_bytes,
            )?;
            let working_tree_missing = if target_is_uncommitted {
                Some(diff.status == FileStatus::Deleted)
            } else if diff.status == FileStatus::Deleted {
                Some(matches!(
                    client.files_read(&root, &relative, false, None),
                    Ok(FileContent::Missing)
                ))
            } else {
                None
            };
            let prepared = prepare_diff_body(&diff);
            Ok((diff, prepared, working_tree_missing))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            #[cfg(test)]
            if let Some(rx) = hold_rx {
                let _ = rx.await;
            }
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.apply_tab_diff(
                        key,
                        seq,
                        started_viewed_rev,
                        started_uncommitted_applied_seq,
                        requested_base,
                        result,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_tab_diff(
        &mut self,
        key: TabKey,
        seq: u64,
        started_viewed_rev: u64,
        started_uncommitted_applied_seq: u64,
        requested_base: Option<String>,
        result: Result<(ChangesDiff, PreparedDiffBody, Option<bool>), ClientError>,
        cx: &mut Context<Self>,
    ) {
        let effective_mode = self.effective_diff_mode(cx);
        let weak = cx.weak_entity();
        let Some(doc) = self.docs.get_mut(&key) else {
            return;
        };
        if doc.diff_read != seq || requested_base.as_deref() != doc.expected_base(&key) {
            return;
        }
        doc.diff_reading = false;
        doc.diff_reading_meta = None;
        doc.diff_started_flush = None;
        let mut became_clean = false;
        let mut refresh_target_viewed = false;
        let mut reconcile_meta: Option<DiffMetaKey> = None;
        match result {
            Ok((diff, prepared, working_tree_missing)) => {
                if key.target == SelectedTarget::Branch {
                    doc.branch_name = diff.branch.clone();
                    doc.branch_known = true;
                    if diff.resolved_base.is_some() {
                        doc.resolved_base = diff.resolved_base.clone();
                    }
                }
                let has_head = diff.has_head;
                doc.has_head = has_head;
                if let Some(missing) = working_tree_missing {
                    doc.working_tree_missing = Some(missing);
                }
                // Bind viewed strictly to `(diff.old_blob_id, diff.new_blob_id)` and preserve
                // any newer viewed toggle/event that landed while this diff was in flight.
                let newer_event_viewed = doc.latest_viewed.as_ref().and_then(
                    |(rev, old_blob, new_blob, viewed, changed_since, _)| {
                        (*rev > started_viewed_rev
                            && *old_blob == diff.old_blob_id
                            && *new_blob == diff.new_blob_id)
                            .then_some((*viewed, *changed_since))
                    },
                );
                // If a viewed mutation changed on another blob pair of the same path — or cleared
                // on the same pair (where an earlier tracked mark may still keep it amber) — while
                // this diff was in flight, refresh authoritative flags from daemon `changes_files`.
                refresh_target_viewed = matches!(
                    key.target,
                    SelectedTarget::Uncommitted | SelectedTarget::Branch
                ) && doc.latest_viewed.as_ref().is_some_and(
                    |(rev, old_blob, new_blob, viewed, _, from_mutation)| {
                        *from_mutation
                            && *rev > started_viewed_rev
                            && (!*viewed
                                || *old_blob != diff.old_blob_id
                                || *new_blob != diff.new_blob_id)
                    },
                );
                let (viewed, changed_since_viewed) =
                    newer_event_viewed.unwrap_or((diff.viewed, diff.changed_since_viewed));
                doc.viewed_stale = false;
                let file_label: SharedString = file_name(&diff.path).to_owned().into();
                let grammar = super::highlight::grammar_for_path(&diff.path);
                let hunks_copy = match &diff.body {
                    runner_core::protocol::changes::DiffBody::Text { hunks, .. } => hunks.clone(),
                    _ => Vec::new(),
                };
                doc.hunk_lines = hunks_copy.iter().map(|h| h.new_start.max(1)).collect();
                doc.hunk_blobs = Some((diff.old_blob_id.clone(), diff.new_blob_id.clone()));
                let pending_line = doc.pending_diff_line.take();
                let (existing_unified, existing_canvas, existing_svg_source) = match &doc.diff {
                    FileTabDiff::Loaded(existing) => match &existing.kind {
                        LoadedDiffKind::Unified(e) => (Some(e.clone()), None, false),
                        LoadedDiffKind::Image { canvas, .. } => (None, Some(canvas.clone()), false),
                        LoadedDiffKind::Svg {
                            canvas,
                            unified,
                            source,
                            ..
                        } => (Some(unified.clone()), Some(canvas.clone()), *source),
                        _ => (None, None, false),
                    },
                    _ => (None, None, false),
                };
                let make_or_update_unified =
                    |existing: Option<Entity<UnifiedDiffView>>,
                     old_doc: Arc<Document>,
                     new_doc: Arc<Document>,
                     hunks: Vec<DiffHunk>,
                     cx: &mut Context<Self>| {
                        if let Some(entity) = existing {
                            entity.update(cx, |v, cx| {
                                v.set_show_viewed_footer(true);
                                v.set_mode(effective_mode, cx);
                                v.update_content(
                                    old_doc,
                                    new_doc,
                                    &hunks,
                                    grammar,
                                    file_label.clone(),
                                    viewed,
                                    changed_since_viewed,
                                    cx,
                                );
                                if let Some(line) = pending_line {
                                    v.scroll_to_new_line(line, cx);
                                }
                            });
                            entity
                        } else {
                            let esc_weak = weak.clone();
                            let toggle_weak = weak.clone();
                            let focus_weak = weak.clone();
                            let toggle_key = key.clone();
                            cx.new(|cx| {
                                let mut v = UnifiedDiffView::new(
                                    old_doc,
                                    new_doc,
                                    &hunks,
                                    grammar,
                                    file_label.clone(),
                                    viewed,
                                    changed_since_viewed,
                                    cx,
                                );
                                v.set_show_viewed_footer(true);
                                v.set_mode(effective_mode, cx);
                                if let Some(line) = pending_line {
                                    v.scroll_to_new_line(line, cx);
                                }
                                v.set_callbacks(
                                    Rc::new(move |window, cx| {
                                        let _ = esc_weak.update(cx, |this, cx| {
                                            this.escape_to_rail(window, cx);
                                        });
                                    }),
                                    Some(Rc::new(move |_, cx| {
                                        let toggle_key = toggle_key.clone();
                                        let _ = toggle_weak.update(cx, |this, cx| {
                                            this.toggle_viewed_for_tab(&toggle_key, cx);
                                        });
                                    })),
                                    Rc::new(move |window, cx| {
                                        let _ = focus_weak.update(cx, |this, cx| {
                                            if let Some(on_in) =
                                                this.chrome.on_diff_focus_in.clone()
                                            {
                                                on_in(window, cx);
                                            }
                                        });
                                    }),
                                );
                                v
                            })
                        }
                    };
                let make_or_update_canvas =
                    |existing: Option<Entity<ImageCanvas>>,
                     sides: image::DiffSides,
                     cx: &mut Context<Self>| {
                        if let Some(canvas) = existing {
                            canvas.update(cx, |canvas, cx| {
                                canvas.set_diff_sides(effective_mode, sides, cx);
                            });
                            canvas
                        } else {
                            let focus_weak = weak.clone();
                            cx.new(|cx| {
                                let mut canvas = ImageCanvas::new_diff(effective_mode, sides, cx);
                                canvas.set_on_focus_in(Some(Rc::new(move |window, cx| {
                                    let _ = focus_weak.update(cx, |this, cx| {
                                        if let Some(on_in) = this.chrome.on_diff_focus_in.clone() {
                                            on_in(window, cx);
                                        }
                                    });
                                })));
                                canvas
                            })
                        }
                    };
                let drop_unused_canvas = |canvas: Option<Entity<ImageCanvas>>, cx: &mut App| {
                    if let Some(canvas) = canvas {
                        canvas.update(cx, |canvas, cx| canvas.drop_atlas_textures(None, cx));
                    }
                };
                let kind = match prepared {
                    PreparedDiffBody::Unified {
                        old_doc,
                        new_doc,
                        hunks,
                    } => {
                        drop_unused_canvas(existing_canvas, cx);
                        LoadedDiffKind::Unified(make_or_update_unified(
                            existing_unified,
                            old_doc,
                            new_doc,
                            hunks,
                            cx,
                        ))
                    }
                    PreparedDiffBody::Image { sides } => {
                        let one_sided = sides.is_one_sided();
                        let canvas = make_or_update_canvas(existing_canvas, sides, cx);
                        LoadedDiffKind::Image { canvas, one_sided }
                    }
                    PreparedDiffBody::Svg {
                        old_doc,
                        new_doc,
                        hunks,
                        sides,
                    } => {
                        let one_sided = sides.is_one_sided();
                        let canvas = make_or_update_canvas(existing_canvas, sides, cx);
                        let unified =
                            make_or_update_unified(existing_unified, old_doc, new_doc, hunks, cx);
                        LoadedDiffKind::Svg {
                            canvas,
                            unified,
                            source: existing_svg_source,
                            one_sided,
                        }
                    }
                    PreparedDiffBody::CrlfOnly => {
                        drop_unused_canvas(existing_canvas, cx);
                        LoadedDiffKind::CrlfOnly
                    }
                    PreparedDiffBody::Binary { old_size, new_size } => {
                        drop_unused_canvas(existing_canvas, cx);
                        LoadedDiffKind::Binary { old_size, new_size }
                    }
                    PreparedDiffBody::TooLarge { old_size, new_size } => {
                        drop_unused_canvas(existing_canvas, cx);
                        LoadedDiffKind::TooLarge { old_size, new_size }
                    }
                    PreparedDiffBody::ModeOnly { old_mode, new_mode } => {
                        drop_unused_canvas(existing_canvas, cx);
                        LoadedDiffKind::ModeOnly { old_mode, new_mode }
                    }
                    PreparedDiffBody::Submodule {
                        old_commit,
                        new_commit,
                    } => {
                        drop_unused_canvas(existing_canvas, cx);
                        LoadedDiffKind::Submodule {
                            old_commit,
                            new_commit,
                        }
                    }
                };
                doc.hint_status = Some(diff.status.clone());
                doc.hint_counts = Some(diff.counts);
                doc.hint_viewed = Some((viewed, changed_since_viewed));
                doc.hint_old_blob_id = diff.old_blob_id.clone();
                doc.hint_new_blob_id = diff.new_blob_id.clone();
                let loaded = LoadedFileDiff {
                    path: diff.path,
                    target: key.target.clone(),
                    base: requested_base,
                    old_blob_id: diff.old_blob_id,
                    new_blob_id: diff.new_blob_id,
                    status: diff.status,
                    counts: diff.counts,
                    mode_change: diff.mode_change,
                    conflicted: diff.conflicted,
                    has_head,
                    viewed,
                    changed_since_viewed,
                    hunks: hunks_copy,
                    kind,
                };
                let loaded_key = DiffMetaKey::from_loaded(&loaded);
                let is_diff_mode = doc.mode == DocMode::Diff;
                doc.diff = FileTabDiff::Loaded(Box::new(loaded));
                if key.target == SelectedTarget::Uncommitted
                    && is_diff_mode
                    && self.uncommitted_applied_seq > started_uncommitted_applied_seq
                    && let Some(entry) = self
                        .uncommitted_files
                        .as_ref()
                        .and_then(|files| files.get(&key.path))
                {
                    let entry_key = DiffMetaKey::from_entry(&key.target, None, entry);
                    if entry_key.has_blobs() && entry_key != loaded_key {
                        reconcile_meta = Some(entry_key);
                    }
                }
            }
            Err(error) => {
                doc.diff.drop_image_textures(None, cx);
                let message = error.to_string();
                if message.contains("has no changes in target") {
                    if key.target == SelectedTarget::Uncommitted {
                        let was_diff = doc.mode == DocMode::Diff;
                        doc.mode = DocMode::Code;
                        doc.clear_uncommitted_diff_hints();
                        became_clean = true;
                        if was_diff || matches!(doc.content, Content::Idle) {
                            self.read_file(key.clone(), cx);
                        }
                    } else {
                        doc.diff = FileTabDiff::NoChanges;
                        doc.hint_status = None;
                        doc.hint_counts = None;
                        doc.hint_viewed = None;
                        doc.hint_old_blob_id = None;
                        doc.hint_new_blob_id = None;
                        doc.hunk_lines.clear();
                        doc.hunk_blobs = None;
                        doc.viewed_stale = false;
                    }
                } else {
                    doc.diff = FileTabDiff::Failed(message.into());
                }
            }
        }
        if became_clean {
            if !self.changes_rail_shown
                && let Some(idx) = self.tabs.position_key(&key)
            {
                self.tabs.pin(idx);
            }
            self.clear_uncommitted_path(&key.path);
            self.refresh_uncommitted_paths(false, cx);
        } else if let Some(entry_key) = reconcile_meta {
            self.load_tab_diff_with(key, true, None, Some(entry_key), cx);
        } else if refresh_target_viewed {
            match key.target {
                SelectedTarget::Uncommitted => self.refresh_uncommitted_paths(false, cx),
                SelectedTarget::Branch => self.refresh_non_uncommitted_targets(true, cx),
                SelectedTarget::Commit(_) => {}
            }
        }
        cx.notify();
    }
}
