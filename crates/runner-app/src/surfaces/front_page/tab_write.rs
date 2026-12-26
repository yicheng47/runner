use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{App, AppContext as _, Context, Window};
use runner_core::companion::{ActionKind, ActionTarget};
use runner_core::pane_layout::{FilesPaneNavigator, PaneLayout};
use runner_core::protocol::{node::NodeRow, ClientError, ClientResult};

use super::{client::LocalPlacement, FrontPageClient};
use crate::app_store::AppStore;
use crate::surfaces::start_chat::{launch::LaunchOrigin, launcher::TabStart};
use crate::NativeRoot;

#[derive(Default)]
pub(crate) struct LocalTabWrites {
    before: HashMap<String, Option<NodeRow>>,
    queued: HashMap<String, Vec<TabEdit>>,
    #[cfg(test)]
    pub(crate) reply: Option<crate::test_support::StagedReplyGate>,
    #[cfg(test)]
    pub(crate) refresh: Option<crate::test_support::StagedReplyGate>,
}

impl LocalTabWrites {
    pub(crate) fn pending(&self, id: &str) -> bool {
        self.before.contains_key(id)
    }

    // An event or another window's refresh can publish the new row before
    // the originating window has transferred its live/hidden Files bundle.
    pub(crate) fn visible_rows<'a>(&self, rows: &'a [NodeRow]) -> Cow<'a, [NodeRow]> {
        if self.before.is_empty() {
            return Cow::Borrowed(rows);
        }
        let mut visible = rows.to_vec();
        for (id, before) in &self.before {
            replace_row(&mut visible, id, before.as_ref());
        }
        Cow::Owned(visible)
    }
}

fn replace_row(rows: &mut Vec<NodeRow>, id: &str, row: Option<&NodeRow>) {
    match (rows.iter().position(|node| node.id == id), row) {
        (Some(index), Some(row)) => rows[index] = row.clone(),
        (Some(index), None) => {
            rows.remove(index);
        }
        (None, Some(row)) => rows.push(row.clone()),
        (None, None) => {}
    }
}

pub(crate) enum TabEdit {
    Navigator(String, PathBuf, FilesPaneNavigator),
    Filter(String, PathBuf, Option<String>),
    Split(String, [f32; 2]),
    DrawerHeight(f32),
}

impl TabEdit {
    fn same_field(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Navigator(a, ..), Self::Navigator(b, ..))
            | (Self::Filter(a, ..), Self::Filter(b, ..))
            | (Self::Split(a, _), Self::Split(b, _)) => a == b,
            (Self::DrawerHeight(_), Self::DrawerHeight(_)) => true,
            _ => false,
        }
    }

    fn apply(self, layout: &mut PaneLayout) {
        match self {
            Self::Split(id, sizes) => {
                layout.set_split_sizes(&id, sizes);
            }
            Self::DrawerHeight(height) => layout.set_drawer_height(height),
            Self::Navigator(ref id, ref root, _) | Self::Filter(ref id, ref root, _) => {
                let Some(state) = layout
                    .leaf_mut(id)
                    .and_then(|leaf| leaf.files_app_mut())
                    .filter(|state| state.root == *root)
                else {
                    return;
                };
                match self {
                    Self::Navigator(_, _, navigator) => state.navigator = navigator,
                    Self::Filter(_, _, filter) => state.tree_filter = filter,
                    _ => unreachable!(),
                }
            }
        }
    }
}

pub(crate) enum TabWrite {
    Save(PaneLayout),
    Create(PaneLayout),
    Place(PaneLayout, Option<String>),
    Archive(String),
}

impl TabWrite {
    fn id(&self) -> &str {
        match self {
            Self::Save(tab) | Self::Create(tab) | Self::Place(tab, _) => &tab.id,
            Self::Archive(id) => id,
        }
    }

    fn matches_row(&self, row: Option<&NodeRow>) -> bool {
        match self {
            Self::Archive(_) => row.is_none(),
            Self::Save(tab) | Self::Create(tab) | Self::Place(tab, _) => row
                .and_then(|row| PaneLayout::from_node_row(row).ok())
                .is_some_and(|saved| saved.root == tab.root),
        }
    }

    fn dispatch(
        &self,
        client: FrontPageClient,
        expected: &LocalPlacement,
        rows: &[NodeRow],
    ) -> ClientResult<Option<NodeRow>> {
        expected.check(rows.iter().find(|row| row.id == self.id()))?;
        match self {
            Self::Save(tab) | Self::Create(tab) => client.save_local_layout(tab).map(Some),
            Self::Place(tab, project) => client
                .place_launch_in(tab, project.clone(), Some(expected), rows)
                .map(Some),
            Self::Archive(id) => client
                .archive(ActionTarget {
                    kind: ActionKind::Tab,
                    id: id.clone(),
                })
                .map(|_| None),
        }
    }
}

impl AppStore {
    pub(crate) fn release_tab_start(
        store: &gpui::Entity<Self>,
        guard: Option<TabStart>,
        cx: &mut gpui::AsyncWindowContext,
    ) {
        drop(guard);
        // A surviving window may have queued edits while the launcher window closed.
        store.update(cx, |store, cx| {
            if !store.tab_writes.queued.is_empty() {
                store.revisions.tab_rows = store.revisions.tab_rows.wrapping_add(1);
                cx.notify();
            }
        });
    }

    fn reconcile_tab_write(
        &mut self,
        id: &str,
        expected: &LocalPlacement,
        result: &ClientResult<Option<NodeRow>>,
        attempted: Option<&TabWrite>,
        refreshed: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let connected = expected.check_connection().is_ok() && !self.daemon_disconnected;
        let before = self.tab_writes.before.remove(id).flatten();
        if connected
            && !refreshed
            && let Ok(row) = result
            && expected
                .check(self.nodes.iter().find(|row| row.id == id))
                .is_ok()
        {
            let mut nodes = std::mem::take(&mut self.nodes);
            replace_row(&mut nodes, id, row.as_ref());
            self.replace_nodes(nodes, cx);
        } else {
            self.revisions.tab_rows = self.revisions.tab_rows.wrapping_add(1);
            cx.notify();
        }
        let current = self.nodes.iter().find(|row| row.id == id);
        if !(connected || refreshed) {
            return false;
        }
        match result {
            Ok(saved) => current.map(|row| &row.layout) == saved.as_ref().map(|row| &row.layout),
            Err(_) => {
                refreshed
                    && current.map(|row| &row.layout) != before.as_ref().map(|row| &row.layout)
                    && attempted.is_some_and(|write| write.matches_row(current))
            }
        }
    }
}

impl NativeRoot {
    fn files_launch_key(&self) -> String {
        format!("new-files:{}", self.window_label)
    }

    pub(crate) fn reject_pending_files_launch(&mut self, cx: &mut Context<Self>) -> bool {
        let pending = self
            .app_store
            .read(cx)
            .launcher_tabs_pending
            .lock()
            .unwrap()
            .contains_key(&self.files_launch_key());
        if pending {
            self.show_chat_error(crate::i18n::message("ui.tab_change_pending"), cx);
        }
        pending
    }

    pub(crate) fn reject_pending_tab(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if !self.launcher_tab_pending(id, cx) {
            return false;
        }
        if self.remote_client.is_local() {
            self.show_chat_error(crate::i18n::message("ui.tab_change_pending"), cx);
        }
        true
    }

    pub(crate) fn edit_local_tab(&mut self, id: &str, edit: TabEdit, cx: &mut Context<Self>) {
        self.app_store.update(cx, |store, _| {
            let edits = store.tab_writes.queued.entry(id.to_owned()).or_default();
            edits.retain(|prior| !prior.same_field(&edit));
            edits.push(edit);
        });
        self.flush_tab_edits(cx);
    }

    pub(crate) fn flush_tab_edits(&mut self, cx: &mut Context<Self>) {
        let store = self.app_store.read(cx);
        if store.tab_writes.queued.is_empty() {
            return;
        }
        let ready = {
            let pending = store.launcher_tabs_pending.lock().unwrap();
            store
                .tab_writes
                .queued
                .keys()
                .filter(|id| !pending.contains_key(&format!("local:{id}")))
                .cloned()
                .collect::<Vec<_>>()
        };
        for id in ready {
            let edits = self
                .app_store
                .update(cx, |store, _| store.tab_writes.queued.remove(&id).unwrap());
            let Some(before) = self
                .app_store
                .read(cx)
                .nodes
                .iter()
                .find(|row| row.id == id)
                .and_then(|row| PaneLayout::from_node_row(row).ok())
            else {
                continue;
            };
            let mut draft = before.clone();
            for edit in edits {
                edit.apply(&mut draft);
            }
            if draft != before {
                self.write_local_tab(TabWrite::Save(draft), None, |_, _, _, _| {}, cx);
            }
        }
    }

    pub(crate) fn write_local_tab(
        &mut self,
        write: TabWrite,
        window: Option<&Window>,
        committed: impl FnOnce(&mut Self, &mut Window, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.write_checked_tab(write, None, window, |_, _| true, committed, cx);
    }

    pub(crate) fn write_checked_tab(
        &mut self,
        write: TabWrite,
        source: Option<String>,
        window: Option<&Window>,
        valid_source: impl FnOnce(&Self, &App) -> bool + 'static,
        committed: impl FnOnce(&mut Self, &mut Window, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = self.peer_files.window_handle else {
            return;
        };
        let store = self.app_store.clone();
        let state = store.read(cx);
        if self.closing || state.daemon_disconnected {
            self.show_chat_error("Daemon connection changed", cx);
            return;
        }
        let id = write.id().to_owned();
        let creating = matches!(write, TabWrite::Create(_));
        let expected = LocalPlacement::capture(state, (!creating).then_some(&id));
        let source = source.filter(|source| *source != id);
        let origin_row = source
            .as_ref()
            .map(|source| LocalPlacement::capture(state, Some(source)));
        let pending = state.launcher_tabs_pending.clone();
        let mut reservations = Vec::new();
        for key in std::iter::once(format!("local:{id}"))
            .chain(source.as_ref().map(|source| format!("local:{source}")))
            .chain((creating && source.is_none()).then(|| self.files_launch_key()))
        {
            let Some(guard) = TabStart::reserve(pending.clone(), key) else {
                self.show_chat_error(crate::i18n::message("ui.tab_change_pending"), cx);
                return;
            };
            reservations.push(guard);
        }
        let client = FrontPageClient::local(state.client.clone());
        let before = state.nodes.iter().find(|row| row.id == id).cloned();
        let origin = window.map(|window| LaunchOrigin::capture(self, window, cx));
        let active_window = window.is_some_and(Window::is_window_active);
        let seq = self.peer_files.open_seq;
        let host = self.remote_client.ui.epoch;
        store.update(cx, |store, _| {
            store.tab_writes.before.insert(id.clone(), before);
        });
        #[cfg(test)]
        let gate = store.update(cx, |store, _| store.tab_writes.reply.take());
        let check = expected.clone();
        let read = client.clone();
        let preflight = cx.background_spawn(async move {
            check.check_connection()?;
            let rows = read.local_daemon().node_list()?;
            if let (Some(source), Some(origin_row)) = (source, origin_row) {
                origin_row.check(rows.iter().find(|row| row.id == source))?;
            }
            Ok::<_, ClientError>(rows)
        });
        cx.spawn(async move |weak, cx| {
            let mut superseded = false;
            let (result, attempted) = match preflight.await {
                Ok(rows) => {
                    let valid = weak
                        .update(cx, |root, cx| {
                            let current = root
                                .app_store
                                .read(cx)
                                .nodes
                                .iter()
                                .find(|row| row.id == id);
                            if expected.check(current).is_err() {
                                return false;
                            }
                            superseded = root.closing
                                || !valid_source(root, cx)
                                || (origin.is_some()
                                    && (!root.remote_client.is_local()
                                        || root.remote_client.ui.epoch != host));
                            !superseded
                        })
                        .unwrap_or(false);
                    if valid {
                        let check = expected.clone();
                        cx.background_spawn(async move {
                            (write.dispatch(client, &check, &rows), Some(write))
                        })
                        .await
                    } else {
                        (
                            Err(ClientError::msg(crate::i18n::text(
                                "ui.the_target_tab_is_no_longer_active",
                            ))),
                            None,
                        )
                    }
                }
                Err(error) => (Err(error), None),
            };
            #[cfg(test)]
            let _ack = match gate {
                Some(gate) => Some(gate.wait().await),
                None => None,
            };
            let refreshed = AppStore::refresh_after_write(&store, false, cx).await;
            cx.update(|cx| {
                let applied = store.update(cx, |store, cx| {
                    store.reconcile_tab_write(
                        &id,
                        &expected,
                        &result,
                        attempted.as_ref(),
                        refreshed.is_ok(),
                        cx,
                    )
                });
                drop(reservations);
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = weak.update(cx, |root, cx| {
                        if root.closing {
                            return;
                        }
                        let focus = applied
                            && result.is_ok()
                            && (!active_window || window.is_window_active())
                            && root.peer_files.open_seq == seq
                            && root.remote_client.ui.epoch == host
                            && origin.is_some_and(|origin| {
                                origin.current(root, window, cx, |tab| tab.id == id)
                            });
                        // Archive completion lands on a recent tab only if the
                        // deleted tab was still selected just before reconciliation.
                        let inactive_archive = matches!(attempted, Some(TabWrite::Archive(_)))
                            && root.tabs.active_tab_id() != Some(&id);
                        root.peer_files.committing_tab = Some(id);
                        root.apply_tab_rows(cx);
                        if applied && !inactive_archive {
                            committed(root, window, focus, cx);
                        }
                        root.peer_files.committing_tab = None;
                        root.peer_files.prune_for_tabs(root.tabs.tabs(), cx);
                        if !superseded && let Err(error) = result.map(drop).and(refreshed) {
                            root.show_chat_error(error.to_string(), cx);
                        }
                        root.flush_tab_edits(cx);
                        root.drain_ready_launches(window, cx);
                        cx.notify();
                    });
                });
            });
        })
        .detach();
        cx.notify();
    }
}
