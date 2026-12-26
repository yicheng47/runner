use super::*;

impl ChangesView {
    pub(crate) fn receive(&mut self, event: FilesEvent, cx: &mut Context<Self>) {
        self.on_files_event(&event, cx);
        self.viewer
            .update(cx, |viewer, cx| viewer.on_files_event(&event, cx));
    }

    pub(crate) fn viewer(&self) -> Entity<UnifiedViewer> {
        self.viewer.clone()
    }

    pub(crate) fn widening(&self, cx: &App) -> Option<bool> {
        self.viewer.read(cx).widening()
    }

    pub(crate) fn selected_target(&self) -> Option<&SelectedTarget> {
        match &self.body {
            Body::Root(state) => Some(&state.selected_target),
            _ => None,
        }
    }

    pub(crate) fn chosen_base(&self) -> Option<&str> {
        match &self.body {
            Body::Root(state) => state.chosen_base.as_deref(),
            _ => None,
        }
    }

    pub(crate) fn selected_path(&self) -> Option<&str> {
        match &self.body {
            Body::Root(state) => state.selected_path.as_deref(),
            _ => None,
        }
    }

    pub(crate) fn focus_place(&self) -> FocusPlace {
        self.focus_place
    }

    pub(crate) fn unified_diff_view(&self, cx: &App) -> Option<Entity<UnifiedDiffView>> {
        self.viewer.read(cx).tab_diff_view()
    }

    pub(crate) fn set_hold_diffs(&mut self, hold: bool, cx: &mut Context<Self>) {
        self.viewer
            .update(cx, |viewer, _| viewer.set_hold_diffs(hold));
    }

    pub(crate) fn release_held_diffs(&mut self, cx: &mut Context<Self>) -> usize {
        self.viewer
            .update(cx, |viewer, _| viewer.release_held_diffs())
    }

    pub(crate) fn set_hold_snapshots(&mut self, hold: bool) {
        self.hold_snapshots = hold;
    }

    pub(crate) fn held_snapshots_len(&self) -> usize {
        self.held_snapshots.len()
    }

    pub(crate) fn release_held_snapshots(&mut self) -> usize {
        let mut released = 0;
        for tx in self.held_snapshots.drain(..) {
            let _ = tx.send(());
            released += 1;
        }
        released
    }

    pub(crate) fn release_one_held_snapshot(&mut self) -> bool {
        if !self.held_snapshots.is_empty() {
            let tx = self.held_snapshots.remove(0);
            let _ = tx.send(());
            true
        } else {
            false
        }
    }

    pub(crate) fn snapshot_launches(&self) -> usize {
        self.snapshot_launches
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn snapshot_launches_counter(
        &self,
    ) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        std::sync::Arc::clone(&self.snapshot_launches)
    }

    pub(crate) fn in_flight_snapshot_seq(&self) -> Option<u64> {
        match &self.body {
            Body::Root(state) => state.in_flight_snapshot_seq,
            _ => None,
        }
    }

    pub(crate) fn opening_snapshot_started(&self) -> bool {
        match &self.body {
            Body::Root(state) => state.opening_snapshot_started,
            _ => false,
        }
    }

    pub(crate) fn reload_diff_for_test(&mut self, path: &str, cx: &mut Context<Self>) {
        let target = match &self.body {
            Body::Root(state) => state.selected_target.clone(),
            _ => SelectedTarget::Uncommitted,
        };
        let key = TabKey::new(path, target);
        self.viewer
            .update(cx, |viewer, cx| viewer.force_reload_tab_diff(key, cx));
    }

    pub(crate) fn highlighted_row(&self) -> Option<&ListRow> {
        match &self.body {
            Body::Root(state) => state.list_rows.get(state.highlighted_list_row),
            _ => None,
        }
    }

    pub(crate) fn is_diff_loading(&self, cx: &App) -> bool {
        self.viewer.read(cx).is_diff_loading()
    }

    pub(crate) fn watched(&self) -> Option<PathBuf> {
        self.watch.confirmed_root()
    }

    pub(crate) fn watch_registration(&self) -> &crate::surfaces::files::watch::WatchRegistration {
        &self.watch
    }

    pub(crate) fn is_watch_settled(&self) -> bool {
        (!self.shown || !matches!(self.body, Body::Loading)) && self.watch.is_idle()
    }

    pub(crate) fn uncommitted_count(&self) -> Option<usize> {
        match &self.body {
            Body::Root(state) => Some(state.uncommitted_count),
            _ => None,
        }
    }

    pub(crate) fn file_viewed_state(&self, path: &str) -> Option<(bool, bool)> {
        match &self.body {
            Body::Root(state) => state
                .files
                .iter()
                .find(|file| file.path == path)
                .map(|file| (file.viewed, file.changed_since_viewed)),
            _ => None,
        }
    }

    pub(crate) fn file_blobs(&self, path: &str) -> Option<(Option<String>, Option<String>)> {
        match &self.body {
            Body::Root(state) => state
                .files
                .iter()
                .find(|file| file.path == path)
                .map(|file| (file.old_blob_id.clone(), file.new_blob_id.clone())),
            _ => None,
        }
    }

    pub(crate) fn root_identity(&self) -> Option<&ResolvedRootIdentity> {
        self.root_identity.as_ref()
    }

    pub(crate) fn is_wsl_stopped(&self) -> bool {
        matches!(self.body, Body::WslStopped { .. })
    }

    pub(crate) fn trigger_wake_wsl_root(&mut self, cx: &mut Context<Self>) {
        self.wake_wsl_root(cx);
    }

    pub(crate) fn trigger_recover_from_root_error(
        &mut self,
        dir_missing: bool,
        cx: &mut Context<Self>,
    ) {
        self.recover_from_root_error("simulated root error", dir_missing, cx);
    }

    pub(crate) fn trigger_recover_not_in_git(&mut self, cx: &mut Context<Self>) {
        self.recover_from_root_error("not inside a git checkout", false, cx);
    }

    pub(crate) fn trigger_show_choose_screen(&mut self, cx: &mut Context<Self>) {
        self.show_choose_screen(cx);
    }

    pub(crate) fn is_choose(&self) -> bool {
        matches!(self.body, Body::Choose)
    }
}
