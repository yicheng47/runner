use super::*;
use crate::surfaces::front_page::model::{
    MissionMemberDisplay, MissionMemberSession, WorkspaceMission,
};
use crate::surfaces::front_page::{FrontPageClient, FrontPageTarget};
use crate::surfaces::remote_client::{feed::MissionFeed, model::ClientState};
use runner_core::companion::{FeedContent, FeedEntry, MissionState, Overview};

#[derive(Clone)]
struct SavedPresentation {
    layout: MissionLayout,
    active: MissionTab,
    open_handles: Vec<String>,
    known_handles: Vec<String>,
    selected_handle: Option<String>,
    rail: crate::surfaces::side_panel::PanelSelection,
    rail_open: Option<bool>,
    composer_was_focused: bool,
}

#[derive(Clone, Default)]
pub(crate) struct RemoteMissionSnapshot {
    presentations: HashMap<String, SavedPresentation>,
    pub(super) drafts: HashMap<String, ComposerState>,
}

impl RemoteMissionSnapshot {
    pub(super) fn apply_attachment_post_outcome(
        &mut self,
        mission_id: &str,
        op_id: &str,
        ok: bool,
        formatted_error: Option<(bool, String)>,
    ) {
        let Some(draft) = self.drafts.get_mut(mission_id) else {
            return;
        };
        if !draft
            .upload
            .as_ref()
            .is_some_and(|upload| upload.op_id == op_id)
        {
            return;
        }
        if ok {
            self.drafts.remove(mission_id);
        } else {
            draft.posting = false;
            draft.upload = None;
            if let Some((cancelled, msg)) = formatted_error {
                if cancelled {
                    draft.errors.clear();
                } else {
                    draft.errors = vec![msg];
                }
            }
        }
    }
}

fn reconcile_handles(
    open_handles: &mut Vec<String>,
    known_handles: &mut Vec<String>,
    members: &[&str],
) {
    open_handles.retain(|handle| members.iter().any(|member| *member == handle));
    known_handles.retain(|handle| members.iter().any(|member| *member == handle));
    for &handle in members {
        if !known_handles.iter().any(|known| known == handle) {
            known_handles.push(handle.to_owned());
            if !open_handles.iter().any(|open| open == handle) {
                open_handles.push(handle.to_owned());
            }
        }
    }
}

fn same_host(left: &FrontPageTarget, right: &FrontPageTarget) -> bool {
    match (left, right) {
        (
            FrontPageTarget::Remote {
                computer: left_computer,
                fingerprint: left_fingerprint,
                ..
            },
            FrontPageTarget::Remote {
                computer: right_computer,
                fingerprint: right_fingerprint,
                ..
            },
        ) => left_computer == right_computer && left_fingerprint == right_fingerprint,
        _ => left == right,
    }
}

pub(super) struct RemoteMission {
    pub(super) settings: Entity<AppSettings>,
    pub(super) terminal_sizes: HashMap<String, (u16, u16)>,
    pub(super) overview: Option<Overview>,
    presentations: HashMap<String, SavedPresentation>,
    pub(super) feed: Option<Entity<MissionFeed>>,
    pub(super) feed_subscription: Option<Subscription>,
    feed_ids: Vec<String>,
    feed_entries: Vec<FeedEntry>,
    feed_history_revision: u64,
    pub(super) feed_goal: Option<String>,
    pub(super) generic_signals: HashSet<String>,
    projected_asks: Option<Vec<runner_core::companion::Ask>>,
    pending: HashSet<String>,
    pub(super) shell_pending: bool,
    pub(super) shell_started: Arc<std::sync::Mutex<Option<String>>>,
    pub(super) drawer_expected: Option<(Vec<String>, Vec<String>)>,
    pub(super) activate_shell: Option<String>,
    dialog_focus_reset: bool,
    selected_handle: Option<String>,
}

impl MissionWorkspace {
    pub(crate) fn new_remote(
        window_label: String,
        shell: WeakEntity<NativeRoot>,
        app_store: Entity<AppStore>,
        client: FrontPageClient,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = app_store.read(cx).settings.clone();
        let mut workspace = Self::new(window_label, shell, app_store, window, cx);
        workspace.sidebar_collapsed = false;
        workspace.client = client;
        workspace.presentation = MissionPresentation::new_remote(settings, cx);
        workspace
    }

    pub(crate) fn snapshot_remote_state(&self) -> Option<RemoteMissionSnapshot> {
        let remote = self.presentation.remote()?;
        let mut presentations = remote.presentations.clone();
        // Preserve attachment drafts across computer switches (including in-flight uploads,
        // whose completion routes back to the saved snapshot or restored workspace), while
        // excluding plain-text in-flight posts and clearing stale `preparing` flags.
        let sanitize_draft = |draft: &ComposerState| -> Option<ComposerState> {
            if draft.posting && draft.upload.is_none() {
                return None;
            }
            let mut copy = draft.clone();
            copy.preparing = false;
            (copy != ComposerState::default()).then_some(copy)
        };
        let mut drafts: HashMap<String, ComposerState> = self
            .drafts
            .iter()
            .filter_map(|(id, draft)| sanitize_draft(draft).map(|copy| (id.clone(), copy)))
            .collect();
        if let Some(id) = &self.mission_id {
            let previous = self.members();
            let open_handles = self
                .open_tabs
                .iter()
                .filter_map(|session_id| {
                    previous
                        .iter()
                        .find(|member| &member.session.id == session_id)
                        .map(|member| member.handle.clone())
                })
                .collect();
            let known_handles = previous
                .iter()
                .map(|member| member.handle.clone())
                .collect();
            presentations.insert(
                id.clone(),
                SavedPresentation {
                    layout: self.layout.clone(),
                    active: self.active_tab.clone(),
                    open_handles,
                    known_handles,
                    selected_handle: remote.selected_handle.clone(),
                    rail: self.rail_surfaces.selection,
                    rail_open: self.rail_open,
                    composer_was_focused: self.composer_was_focused,
                },
            );
            if let Some(copy) = sanitize_draft(&self.composer) {
                drafts.insert(id.clone(), copy);
            } else {
                drafts.remove(id);
            }
        }
        Some(RemoteMissionSnapshot {
            presentations,
            drafts,
        })
    }

    pub(crate) fn restore_remote_state(&mut self, snapshot: RemoteMissionSnapshot) {
        if let Some(remote) = self.presentation.remote_mut() {
            remote.presentations = snapshot.presentations;
            self.drafts = snapshot.drafts;
        }
    }

    pub(crate) fn set_remote_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.presentation.set_sidebar_width(width, cx);
        cx.notify();
    }

    pub(crate) fn set_remote_terminal_sizes(&mut self, sizes: HashMap<String, (u16, u16)>) {
        self.presentation.set_terminal_sizes(sizes);
    }

    pub(crate) fn sync_remote_shell_titles(
        &mut self,
        overview: Option<Overview>,
        changed: &HashSet<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(remote) = self.presentation.remote_mut() {
            remote.overview = overview;
        }
        self.notify_drawer_strip_titles(changed, cx);
    }

    pub(crate) fn sync_remote(
        &mut self,
        client: FrontPageClient,
        mission_id: Option<String>,
        overview: Option<Overview>,
        clients: Entity<ClientState>,
        cx: &mut Context<Self>,
    ) {
        let previous = self.members();
        let mut open_handles = self
            .open_tabs
            .iter()
            .filter_map(|id| {
                previous
                    .iter()
                    .find(|member| &member.session.id == id)
                    .map(|member| member.handle.clone())
            })
            .collect::<Vec<_>>();
        let mut known_handles = previous
            .iter()
            .map(|member| member.handle.clone())
            .collect::<Vec<_>>();
        let changed = self.mission_id != mission_id;
        let target_changed = self.client.target != client.target;
        let host_changed = !same_host(&self.client.target, &client.target);
        if changed || target_changed {
            self.drawer_was_focused = false;
            self.drawer_close_focus_token = self.drawer_close_focus_token.wrapping_add(1);
            self.drawer_close_focus_subscription = None;
            let had_dialog = self.rename_modal.is_some()
                || self.stop_all_confirm
                || self.restart_confirm.is_some()
                || self.remove_confirm.is_some();
            self.rename_modal = None;
            self.stop_all_confirm = false;
            self.restart_confirm = None;
            self.remove_confirm = None;
            self.restore_fallback = None;
            self.presentation.reset_dialog_focus(had_dialog);
        }
        if host_changed {
            self.cancel_remote_attachment_work(cx);
            self.presentation.clear_presentations();
            self.drafts.clear();
            self.composer = Default::default();
            self.composer_was_focused = false;
        }
        let mut restored = false;
        if changed {
            self.cancel_remote_attachment_work(cx);
            let saved = self.presentation.switch_mission(
                self.mission_id.as_deref().filter(|_| !host_changed),
                mission_id.as_deref(),
                SavedPresentation {
                    layout: self.layout.clone(),
                    active: self.active_tab.clone(),
                    open_handles: open_handles.clone(),
                    known_handles: known_handles.clone(),
                    selected_handle: None,
                    rail: self.rail_surfaces.selection,
                    rail_open: self.rail_open,
                    composer_was_focused: self.composer_was_focused,
                },
            );
            if let Some(id) = mission_id.clone() {
                self.prepare_mission(id.clone());
                self.flush_feed_image_texture_drops(cx);
                if let Some(saved) = saved {
                    self.layout = saved.layout;
                    self.active_tab = saved.active;
                    self.rail_surfaces.selection = saved.rail;
                    self.rail_open = saved.rail_open;
                    self.composer_was_focused = saved.composer_was_focused;
                    self.presentation.set_selected_handle(saved.selected_handle);
                    open_handles = saved.open_handles;
                    known_handles = saved.known_handles;
                    restored = true;
                }
            } else {
                self.generation += 1;
                self.active = false;
                self.composer_was_focused = false;
                self.switch_draft(None);
                self.mission_id = None;
                self.remote_feed_history_loaded = false;
            }
        }
        if changed || host_changed {
            self.restore_draft_input(cx);
        }
        if !self.presentation.is_remote() {
            return;
        }
        if target_changed {
            self.generation += 1;
            self.stopping = false;
            self.resuming = false;
            self.archiving = false;
            if self.composer.upload.is_none() {
                self.composer.posting = false;
            }
            for draft in self.drafts.values_mut() {
                if draft.upload.is_none() {
                    draft.posting = false;
                }
            }
            self.reset_pending_remote_thumbnails();
            self.submitting_asks.clear();
            self.slot_actions.clear();
        }
        self.client = client.clone();
        self.presentation.update_overview(overview, target_changed);
        self.active = mission_id.is_some();
        self.loading = false;
        let members = self.members();
        let actions_available = mission_slot_actions_available(
            self.mission_view().as_ref().map(|mission| mission.status),
            self.archived(),
            self.secondary,
        );
        if let Some(remove_id) = self.remove_confirm.as_ref() {
            if !actions_available || !members.iter().any(|member| &member.session.id == remove_id) {
                self.remove_confirm = None;
                self.presentation.reset_dialog_focus(true);
            }
        }
        if let Some(fallback) = self.restore_fallback.as_ref() {
            let valid_mission =
                !self.archived() && !self.secondary && self.mission_view().is_some();
            let stale = !self.client.valid()
                || !self.client.supports_worktree_restore()
                || self.client.target != fallback.target
                || self.mission_id.as_deref() != Some(fallback.mission_id.as_str())
                || match fallback.slot_session_id.as_deref() {
                    Some(slot_id) => {
                        !actions_available
                            || !members.iter().any(|member| {
                                member.session.id == slot_id
                                    && member.session.status != SessionStatus::Running
                            })
                    }
                    None => {
                        !valid_mission
                            || members
                                .iter()
                                .any(|member| member.session.status == SessionStatus::Running)
                    }
                };
            if stale {
                self.restore_fallback = None;
            }
        }
        if changed || !actions_available || mission_id.is_none() {
            let shell = self.shell.clone();
            let target = self.client.target.clone();
            let active_running_mission =
                actions_available.then(|| self.mission_id.clone()).flatten();
            cx.defer(move |cx| {
                let _ = shell.update(cx, |root, cx| {
                    root.close_stale_remote_add_role_modal(
                        &target,
                        active_running_mission.as_deref(),
                        cx,
                    );
                });
            });
        }
        self.open_tabs = if changed && !restored {
            members
                .iter()
                .map(|member| member.session.id.clone())
                .collect()
        } else {
            let handles = members
                .iter()
                .map(|member| member.handle.as_str())
                .collect::<Vec<_>>();
            if self.remote_summary().is_some() {
                reconcile_handles(&mut open_handles, &mut known_handles, &handles);
            } else {
                open_handles.clear();
            }
            open_handles
                .iter()
                .filter_map(|handle| {
                    members
                        .iter()
                        .find(|member| &member.handle == handle)
                        .map(|member| member.session.id.clone())
                })
                .collect()
        };
        if let MissionTab::Session(id) = &self.active_tab {
            if !members.iter().any(|member| &member.session.id == id) {
                self.active_tab = self
                    .presentation
                    .selected_handle()
                    .and_then(|handle| members.iter().find(|member| &member.handle == handle))
                    .map(|member| MissionTab::Session(member.session.id.clone()))
                    .unwrap_or(MissionTab::Feed);
            }
        }
        let selected_handle = match &self.active_tab {
            MissionTab::Session(id) => members
                .iter()
                .find(|member| &member.session.id == id)
                .map(|member| member.handle.clone()),
            MissionTab::Feed => None,
        };
        self.presentation.set_selected_handle(selected_handle);
        self.presentation
            .sync_drawer(self.mission_id.as_deref(), &mut self.layout);
        if !self.layout.drawer.open() {
            self.drawer_was_focused = false;
        }
        self.presentation.bind_feed(client, mission_id, clients, cx);
        self.sync_remote_feed(cx);
        cx.notify();
    }

    pub(crate) fn reset_remote_dialog_focus(&mut self) {
        self.presentation.reset_dialog_focus(true);
    }

    pub(crate) fn restore_remote_dialog_focus(
        &mut self,
        fallback: Option<&gpui::FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.presentation.take_dialog_focus_reset()
            || self.rename_modal.is_some()
            || self.stop_all_confirm
            || self.restart_confirm.is_some()
            || self.remove_confirm.is_some()
        {
            return;
        }
        let Some(fallback) = fallback else {
            return;
        };
        if self.active {
            self.focus_active_mission_terminal(window, cx);
        } else {
            fallback.focus(window, cx);
        }
    }

    pub(super) fn remote_summary(&self) -> Option<&runner_core::companion::Mission> {
        self.presentation.summary(self.mission_id.as_deref())
    }

    pub(super) fn mission_view(&self) -> Option<WorkspaceMission> {
        self.presentation.mission_view(
            self.mission_id.as_deref(),
            self.mission.as_ref(),
            &self.sessions,
        )
    }

    pub(super) fn members(&self) -> Vec<MissionMemberDisplay> {
        self.presentation
            .members(self.mission_id.as_deref(), &self.sessions)
    }

    pub(super) fn remote_supports(&self, features: &[&str]) -> bool {
        self.client.supports(features) && (!self.client.is_remote() || self.active)
    }

    pub(crate) fn remote_visible_sessions(&self) -> Vec<String> {
        if !self.active {
            return Vec::new();
        }
        let mut ids = match &self.active_tab {
            MissionTab::Session(id) => vec![id.clone()],
            MissionTab::Feed => Vec::new(),
        };
        if self.layout.drawer.open() {
            if let Some(id) = self.layout.drawer.active_shell() {
                ids.push(id.into());
            }
        }
        ids
    }

    pub(crate) fn remote_all_control_sessions(&self, cx: &App) -> Vec<String> {
        if !self.active {
            return Vec::new();
        }
        self.control_session_ids(cx)
    }

    pub(crate) fn remote_split_control_sessions(&self, cx: &App) -> (Vec<String>, Vec<String>) {
        if !self.active {
            return (Vec::new(), Vec::new());
        }
        self.split_control_session_ids(cx)
    }

    pub(crate) fn active_member_session_id(&self) -> Option<&str> {
        match &self.active_tab {
            MissionTab::Session(id) => Some(id.as_str()),
            MissionTab::Feed => None,
        }
    }

    pub(crate) fn active_drawer_shell_id(&self) -> Option<&str> {
        self.layout.drawer.active_shell()
    }

    pub(crate) fn is_drawer_visible(&self) -> bool {
        self.drawer_visible()
    }

    fn sync_remote_feed(&mut self, cx: &mut Context<Self>) {
        let prev_history_loaded = self.remote_feed_history_loaded;
        self.remote_feed_history_loaded = self
            .presentation
            .feed()
            .is_some_and(|feed| feed.read(cx).history_loaded);
        let mut events_changed = false;
        if let Some((appended, metadata_events, events)) = self
            .presentation
            .feed_events(self.mission_id.as_deref(), cx)
        {
            for event in appended {
                self.handle_feed_append(&event);
            }
            self.prune_missing_remote_thumbnails(&metadata_events);
            self.events = events;
            events_changed = true;
        }
        let asks_changed = self
            .presentation
            .update_projected_asks(self.mission_id.as_deref());
        let item_count_changed = self.feed_item_count() != self.feed_list.item_count();
        if events_changed
            || asks_changed
            || prev_history_loaded != self.remote_feed_history_loaded
            || item_count_changed
        {
            self.rebuild_event_projection();
        }
        cx.notify();
    }

    pub(super) fn append_remote_questions(&mut self) {
        let Some(mission) = self.remote_summary().cloned() else {
            return;
        };
        for ask in mission.asks {
            // Feed updates can arrive before the overview drops a retired question.
            let represented = self.feed_blocks.iter().any(|block| match block {
                FeedBlock::AskCard {
                    question_id, event, ..
                } => question_id == &ask.question || event.payload["replaces"] == ask.question,
                FeedBlock::MessageGroup { events, .. } => events.iter().any(|event| {
                    event.signal_kind() == Some(SignalKind::Respond)
                        && event.payload["question_id"] == ask.question
                }),
                _ => false,
            });
            if !represented {
                self.feed_blocks.push(FeedBlock::PendingAsk(
                    crate::surfaces::front_page::model::MissionQuestionDisplay {
                        id: ask.question.clone(),
                        markdown_id: ask.question,
                        asker: if ask.from == "router" {
                            "?".into()
                        } else {
                            ask.from
                        },
                        prompt: ask.prompt,
                        choices: ask
                            .choices
                            .filter(|choices| !choices.is_empty())
                            .unwrap_or_else(|| vec!["yes".into(), "no".into()]),
                        chain: crate::i18n::text("ui.you").into(),
                        time: None,
                    },
                ));
            }
        }
    }

    pub(super) fn remote_terminal_content(
        &self,
        id: &str,
        passive_framing: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let secondary = self.secondary;
        self.shell
            .upgrade()
            .map(|shell| {
                shell.update(cx, |shell, cx| {
                    shell.remote_client.render_remote_terminal_content(
                        id,
                        !secondary,
                        passive_framing,
                        false,
                        secondary,
                        window,
                        cx,
                    )
                })
            })
            .unwrap_or_else(|| div().into_any_element())
    }

    pub(super) fn remote_navigation_changed(&self, cx: &mut Context<Self>) {
        if !self.presentation.is_remote() {
            return;
        }
        let shell = self.shell.clone();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.remote_client.attach_remote_panes(cx);
                shell.remote_client.reconcile_auto_take(cx);
                shell.mark_remote_sessions_viewed_if_unobstructed(cx);
                cx.notify();
            });
        });
    }
}

pub(super) fn remote_event(mission: &str, entry: &FeedEntry) -> Option<Event> {
    let ts = chrono::DateTime::parse_from_rfc3339(&entry.ts)
        .ok()?
        .with_timezone(&chrono::Utc);
    let (kind, signal_type, payload) = match &entry.content {
        FeedContent::Message {
            text,
            attachment_count,
            attachments,
            ..
        } => {
            let mut payload = serde_json::json!({"text":text});
            if *attachment_count > 0 {
                payload["attachment_count"] = serde_json::json!(attachment_count);
            }
            if !attachments.is_empty() {
                payload["remote_attachments"] =
                    serde_json::to_value(attachments).unwrap_or_default();
            }
            (EventKind::Message, None, payload)
        }
        FeedContent::Ask {
            question,
            prompt,
            choices,
            replaces,
            reason,
            outcome,
        } => (
            EventKind::Signal,
            Some(SignalKind::Ask.into()),
            serde_json::json!({"question_id": question, "prompt": prompt, "choices": choices, "replaces":replaces, "reason":reason, "outcome":outcome}),
        ),
        FeedContent::QuestionUpdate {
            question,
            status,
            reason,
            asker,
            prompt,
        } => (
            EventKind::Signal,
            Some(
                match status {
                    runner_core::companion::QuestionUpdateStatus::Dismissed => {
                        SignalKind::DismissQuestion
                    }
                    runner_core::companion::QuestionUpdateStatus::Reopened => {
                        SignalKind::ReopenQuestion
                    }
                    runner_core::companion::QuestionUpdateStatus::Withdrawn => {
                        SignalKind::WithdrawQuestion
                    }
                }
                .into(),
            ),
            serde_json::json!({"question_id":question,"reason":reason,"asker":asker,"prompt":prompt}),
        ),
        FeedContent::Answer {
            question,
            text,
            note,
        } => (
            EventKind::Signal,
            Some(SignalKind::Respond.into()),
            serde_json::json!({"question_id": question, "choice": text, "note":note}),
        ),
        FeedContent::Signal { signal, payload } => (
            EventKind::Signal,
            Some(signal.as_str().into()),
            payload.clone(),
        ),
        FeedContent::Unknown(payload) => {
            (EventKind::Signal, Some("unknown".into()), payload.clone())
        }
    };
    Some(Event {
        id: entry.id.clone(),
        ts,
        crew_id: None,
        mission_id: mission.into(),
        kind,
        from: entry.from.clone(),
        to: runner_core::Recipients::new(entry.to.clone()),
        signal_type,
        payload,
    })
}

pub(super) struct MissionAction {
    client: FrontPageClient,
    generation: u64,
    key: String,
    remote: bool,
}

impl MissionWorkspace {
    pub(super) fn prepare_mission_action(
        &mut self,
        feature: &str,
        key: String,
    ) -> Option<MissionAction> {
        self.presentation
            .prepare_action(&self.client, self.active, self.generation, feature, key)
    }

    pub(super) fn complete_mission_action<T>(
        &mut self,
        action: MissionAction,
        result: Result<T, String>,
        remote_ids: impl FnOnce(T) -> Vec<String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<T, String>> {
        self.complete_mission_action_observed(action, result, remote_ids, |_, _, _| false, cx)
    }

    pub(super) fn complete_mission_action_observed<T>(
        &mut self,
        action: MissionAction,
        result: Result<T, String>,
        remote_ids: impl FnOnce(T) -> Vec<String>,
        observe: impl FnOnce(&mut Self, bool, &mut Context<Self>) -> bool,
        cx: &mut Context<Self>,
    ) -> Option<Result<T, String>> {
        let succeeded = result.is_ok();
        if !action.remote {
            if self.generation != action.generation
                || self.client.target != action.client.target
                || !action.client.valid()
            {
                return None;
            }
            let _ = observe(self, succeeded, cx);
            return Some(result);
        }
        let done = self.presentation.complete_action(
            action,
            &self.client,
            self.generation,
            self.mission_id.as_deref(),
            result,
            remote_ids,
        )?;
        let handled_by_fallback = observe(self, succeeded, cx);
        let MissionCompletion {
            key,
            client: guard,
            generation,
            result,
        } = done;
        match key.as_str() {
            "stopMission" => self.stopping = false,
            "resumeMission" => self.resuming = false,
            "archive" => self.archiving = false,
            "rename" => {
                if let Some(modal) = &mut self.rename_modal {
                    modal.submitting = false;
                    modal.error = result.as_ref().err().cloned();
                }
                if result.is_ok() {
                    self.rename_modal = None;
                }
            }
            id => {
                self.slot_actions.remove(id);
            }
        }
        if let Ok(ids) = &result {
            if !ids.is_empty() {
                let ids = ids.clone();
                let shell = self.shell.clone();
                let workspace = cx.weak_entity();
                cx.defer(move |cx| {
                    if !workspace
                        .upgrade()
                        .is_some_and(|workspace| workspace.read(cx).generation == generation)
                    {
                        return;
                    }
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.remote_client.reopen_sessions(&guard.target, ids) {
                            shell.sync_remote_state(cx);
                        }
                    });
                });
            }
        }
        if key != "rename" && !handled_by_fallback {
            if let Err(error) = result {
                self.report_error(
                    action_failure(crate::i18n::message("mission.update_action"), error),
                    cx,
                );
            }
        }

        cx.notify();
        None
    }
}

pub(super) enum MissionPresentation {
    Local,
    Remote(Box<RemoteMission>),
}

impl MissionPresentation {
    pub(super) fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }
    pub(super) fn remote(&self) -> Option<&RemoteMission> {
        match self {
            Self::Local => None,
            Self::Remote(remote) => Some(remote),
        }
    }
    fn remote_mut(&mut self) -> Option<&mut RemoteMission> {
        match self {
            Self::Local => None,
            Self::Remote(remote) => Some(remote),
        }
    }
    /// Whether the host's tab holding `chat` is pinned; `None` when no tab
    /// holds it or the window is local.
    pub(super) fn chat_tab_pinned(&self, chat: &str) -> Option<bool> {
        self.remote()?
            .overview
            .as_ref()?
            .tabs
            .iter()
            .find(|tab| pane_holds_session(&tab.panes, chat))
            .map(|tab| tab.pinned)
    }
    pub(super) fn chat_tab_is_direct_role_chat(&self, chat: &str) -> bool {
        let Some(overview) = self.remote().and_then(|remote| remote.overview.as_ref()) else {
            return false;
        };
        overview.tabs.iter().any(|tab| {
            pane_holds_session(&tab.panes, chat)
                && overview.sidebar.as_ref().is_none_or(|nodes| {
                    nodes.iter().any(|node| {
                        node.id == tab.id
                            && node.kind.effective() == runner_core::companion::SidebarNodeKind::Tab
                    })
                })
                && crate::surfaces::sidebar::unique_remote_pane_role_key(
                    &tab.panes,
                    &overview.sessions,
                )
                .is_some()
        })
    }
    pub(super) fn summary(
        &self,
        mission_id: Option<&str>,
    ) -> Option<&runner_core::companion::Mission> {
        let id = mission_id?;
        self.remote()?
            .overview
            .as_ref()?
            .missions
            .iter()
            .find(|mission| mission.id == id)
    }
    pub(super) fn mission_view(
        &self,
        mission_id: Option<&str>,
        local: Option<&Mission>,
        sessions: &[SessionRow],
    ) -> Option<WorkspaceMission> {
        if !self.is_remote() {
            return local.map(WorkspaceMission::from);
        }
        let mission = self.summary(mission_id)?;
        let members = self.members(mission_id, sessions);
        Some(WorkspaceMission {
            id: mission.id.clone(),
            title: mission.title.clone(),
            status: match mission.state {
                MissionState::Running => MissionStatus::Running,
                MissionState::Stopped | MissionState::Unrecognized(_) => MissionStatus::Completed,
            },
            cwd: mission
                .cwd
                .clone()
                .or_else(|| members.iter().find_map(|member| member.session.cwd.clone())),
            project_id: mission.project.clone(),
            started_at: None,
            archived: false,
            pinned: mission.pinned,
            linked_chat: mission.linked_chat.clone().map(|chat| {
                runner_core::protocol::LinkedChat {
                    session_id: chat.session_id,
                    title: chat.title,
                    archived: chat.archived,
                    reports: chat.reports,
                }
            }),
        })
    }
    pub(super) fn members(
        &self,
        mission_id: Option<&str>,
        sessions: &[SessionRow],
    ) -> Vec<MissionMemberDisplay> {
        let Some(remote) = self.remote() else {
            return sessions.iter().map(MissionMemberDisplay::from).collect();
        };
        let Some(mission) = self.summary(mission_id) else {
            return Vec::new();
        };
        let Some(overview) = &remote.overview else {
            return Vec::new();
        };
        members_from_overview(mission, overview)
    }
}

pub(super) fn members_from_overview(
    mission: &runner_core::companion::Mission,
    overview: &runner_core::companion::Overview,
) -> Vec<MissionMemberDisplay> {
    mission
        .members
        .iter()
        .map(|member| {
            let session = overview.sessions.get(&member.session);
            MissionMemberDisplay {
                session: MissionMemberSession {
                    id: member.session.clone(),
                    status: session
                        .map(|session| match session.status.status.effective() {
                            runner_core::companion::Status::Stopped => SessionStatus::Stopped,
                            runner_core::companion::Status::Error => SessionStatus::Crashed,
                            _ => SessionStatus::Running,
                        })
                        .unwrap_or(SessionStatus::Stopped),
                    cwd: session.and_then(|session| session.cwd.clone()),
                    execution_target: session
                        .map(|session| session.execution_target.clone())
                        .unwrap_or_default(),
                },
                handle: member.handle.clone(),
                runtime: session
                    .map(|session| {
                        if session.kind == runner_core::companion::SessionKind::Shell {
                            "shell".into()
                        } else {
                            session.runtime.clone().unwrap_or_default()
                        }
                    })
                    .unwrap_or_default(),
                agent_model: session.and_then(|session| session.model.clone()),
                agent_effort: session.and_then(|session| session.effort.clone()),
                live_title: session.map(|session| session.title.clone()),
                agent_session_key: None,
                resumability: match session.and_then(|session| session.resumable) {
                    Some(true) => crate::surfaces::front_page::model::SlotResumability::Saved,
                    Some(false) => crate::surfaces::front_page::model::SlotResumability::Fresh,
                    None => crate::surfaces::front_page::model::SlotResumability::Unknown,
                },
                unsupported_launch_definition_version: None,
            }
        })
        .collect()
}

impl MissionPresentation {
    pub(super) fn settings<'a>(
        &self,
        app_store: &Entity<AppStore>,
        cx: &'a App,
    ) -> &'a AppSettings {
        self.remote()
            .map(|remote| remote.settings.read(cx))
            .unwrap_or(&app_store.read(cx).settings)
    }
    pub(super) fn update_app_settings(
        &self,
        app_store: &Entity<AppStore>,
        cx: &mut Context<MissionWorkspace>,
        persist: bool,
        update: impl FnOnce(&mut AppSettings) -> bool,
    ) -> bool {
        if let Some(remote) = self.remote() {
            return remote.settings.update(cx, |settings, _| update(settings));
        }
        app_store.update(cx, |store, store_cx| {
            store.update_settings(update, persist, store_cx)
        })
    }
    pub(super) fn drawer_session_entry(
        &self,
        app_store: &Entity<AppStore>,
        client: &FrontPageClient,
        session_id: &str,
        cx: &App,
    ) -> Option<crate::surfaces::front_page::model::SessionDisplay> {
        use crate::surfaces::front_page::model::SessionDisplay;
        if let Some(remote) = self.remote() {
            let session = remote.overview.as_ref()?.sessions.get(session_id)?;
            return Some(SessionDisplay::remote(
                session_id,
                session,
                false,
                false,
                client.supports(&["resume"]),
            ));
        }
        app_store
            .read(cx)
            .sessions
            .iter()
            .find(|entry| entry.session_id == session_id)
            .map(SessionDisplay::local)
    }
    pub(super) fn slot_status(
        &self,
        session_id: &str,
    ) -> Option<runner_core::protocol::status::AgentStatus> {
        let remote = self.remote()?;
        Some(
            remote
                .overview
                .as_ref()
                .and_then(|overview| overview.sessions.get(session_id))
                .map(|session| crate::surfaces::remote_client::model::agent_status(&session.status))
                .unwrap_or_default(),
        )
    }
}

impl MissionPresentation {
    pub(super) fn selected_handle(&self) -> Option<&String> {
        self.remote()?.selected_handle.as_ref()
    }
    pub(super) fn set_selected_handle(&mut self, handle: Option<String>) {
        if let Some(remote) = self.remote_mut() {
            remote.selected_handle = handle;
        }
    }
    pub(super) fn feed(&self) -> Option<Entity<MissionFeed>> {
        self.remote()?.feed.clone()
    }
    fn feed_events(
        &mut self,
        mission_id: Option<&str>,
        cx: &App,
    ) -> Option<(Vec<Event>, Vec<Event>, Vec<Event>)> {
        let remote = self.remote_mut()?;
        let (entries, goal, history_revision) = remote
            .feed
            .as_ref()
            .map(|feed| {
                let feed = feed.read(cx);
                (
                    feed.entries.clone(),
                    feed.goal.clone(),
                    feed.history_revision,
                )
            })
            .unwrap_or_default();
        let reloaded = history_revision != remote.feed_history_revision;
        if remote.feed_entries == entries && remote.feed_goal == goal && !reloaded {
            return None;
        }
        let ids = entries
            .iter()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
        remote.feed_goal = goal;
        remote.feed_history_revision = history_revision;
        // A host-rejected signal must stay generic even if its name matches a typed card.
        remote.generic_signals = entries
            .iter()
            .filter(|entry| {
                matches!(&entry.content, FeedContent::Signal { signal, .. }
                    if SignalKind::from_name(signal).is_some_and(SignalKind::is_question))
            })
            .map(|entry| entry.id.clone())
            .collect();
        let appended = remote
            .feed_ids
            .last()
            .and_then(|id| entries.iter().position(|entry| &entry.id == id))
            .map(|tail| {
                entries[tail + 1..]
                    .iter()
                    .filter(|entry| !remote.generic_signals.contains(&entry.id))
                    .filter_map(|entry| remote_event(mission_id?, entry))
                    .collect()
            })
            .unwrap_or_default();
        let prev_entries: HashMap<&str, &FeedEntry> = remote
            .feed_entries
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect();
        let metadata_events: Vec<Event> = if reloaded {
            entries
                .iter()
                .filter_map(|entry| remote_event(mission_id?, entry))
                .collect()
        } else {
            entries
                .iter()
                .filter(|entry| prev_entries.get(entry.id.as_str()) != Some(entry))
                .filter_map(|entry| remote_event(mission_id?, entry))
                .collect()
        };
        remote.feed_ids = ids;
        remote.feed_entries = entries.clone();
        let events = entries
            .iter()
            .filter_map(|entry| remote_event(mission_id?, entry))
            .collect();
        Some((appended, metadata_events, events))
    }
    pub(super) fn terminal_size(&self, tab: &MissionTab) -> Option<(u16, u16)> {
        let MissionTab::Session(id) = tab else {
            return None;
        };
        self.remote()?.terminal_sizes.get(id).copied()
    }
    pub(super) fn refresh_settings(
        &self,
        store: &Entity<AppStore>,
        cx: &mut Context<MissionWorkspace>,
    ) {
        let Some(remote) = self.remote() else {
            return;
        };
        let mut global = store.read(cx).settings.clone();
        let own = remote.settings.read(cx);
        global.sidebar_width = own.sidebar_width;
        global.mission_rail_width = own.mission_rail_width;
        global
            .last_mission_terminal_ids
            .clone_from(&own.last_mission_terminal_ids);
        remote.settings.update(cx, |settings, cx| {
            *settings = global;
            cx.notify();
        });
    }
}

struct MissionCompletion {
    key: String,
    client: FrontPageClient,
    generation: u64,
    result: Result<Vec<String>, String>,
}
impl MissionPresentation {
    fn switch_mission(
        &mut self,
        previous: Option<&str>,
        next: Option<&str>,
        mut snapshot: SavedPresentation,
    ) -> Option<SavedPresentation> {
        let remote = self.remote_mut()?;
        snapshot.selected_handle = remote.selected_handle.clone();
        if let Some(id) = previous {
            remote.presentations.insert(id.into(), snapshot);
        }
        remote.feed = None;
        remote.feed_subscription = None;
        remote.feed_ids.clear();
        remote.feed_entries.clear();
        remote.feed_history_revision = 0;
        remote.feed_goal = None;
        remote.generic_signals.clear();
        remote.projected_asks = None;
        remote.reset_actions();
        remote.selected_handle = None;
        next.and_then(|id| remote.presentations.get(id)).cloned()
    }
    fn reset_dialog_focus(&mut self, had_dialog: bool) {
        if let Some(remote) = self.remote_mut() {
            remote.dialog_focus_reset |= had_dialog;
        }
    }
    fn take_dialog_focus_reset(&mut self) -> bool {
        self.remote_mut()
            .is_some_and(|remote| std::mem::take(&mut remote.dialog_focus_reset))
    }
    fn clear_presentations(&mut self) {
        if let Some(remote) = self.remote_mut() {
            remote.presentations.clear();
        }
    }
    fn update_overview(&mut self, overview: Option<Overview>, changed: bool) {
        let Some(remote) = self.remote_mut() else {
            return;
        };
        if changed {
            remote.reset_actions();
            remote.projected_asks = None;
        }
        if let Some(overview) = overview.as_ref() {
            for (mission_id, saved) in &mut remote.presentations {
                let Some(mission) = overview
                    .missions
                    .iter()
                    .find(|mission| &mission.id == mission_id)
                else {
                    continue;
                };
                let handles = mission
                    .members
                    .iter()
                    .map(|member| member.handle.as_str())
                    .collect::<Vec<_>>();
                reconcile_handles(&mut saved.open_handles, &mut saved.known_handles, &handles);
            }
        }
        remote.overview = overview;
    }
    fn sync_drawer(&mut self, mission_id: Option<&str>, layout: &mut MissionLayout) {
        let Some(summary) = self.summary(mission_id).cloned() else {
            return;
        };
        let remote = self.remote_mut().unwrap();
        if remote
            .drawer_expected
            .as_ref()
            .is_some_and(|(before, expected)| {
                summary.shells == *expected || summary.shells != *before
            })
        {
            remote.drawer_expected = None;
        }
        let was_open = layout.drawer.open();
        let active = layout.drawer.active_shell().map(str::to_owned);
        let active_index = active
            .as_deref()
            .and_then(|id| layout.drawer.shells().iter().position(|shell| shell == id));
        let previous_shells = layout.drawer.shells().to_vec();
        let height = layout.drawer.height();
        let mut drawer = MissionLayout::default().drawer;
        for shell in &summary.shells {
            drawer.add(shell.clone());
        }
        if let Some(active) = active {
            if !drawer.activate(&active) {
                if let Some(index) = active_index {
                    // Match `TerminalDrawer::remove`: prefer the nearest surviving predecessor
                    // before the removed active index, then the first surviving shell after it.
                    let successor = previous_shells[..index]
                        .iter()
                        .rev()
                        .chain(previous_shells[index + 1..].iter())
                        .find(|id| summary.shells.contains(*id))
                        .cloned()
                        .or_else(|| {
                            drawer
                                .shells()
                                .get(
                                    index
                                        .saturating_sub(1)
                                        .min(drawer.shells().len().saturating_sub(1)),
                                )
                                .cloned()
                        });
                    if let Some(successor) = successor {
                        drawer.activate(&successor);
                    }
                }
            }
        }
        drawer.set_height(height);
        drawer.set_open(was_open && !drawer.shells().is_empty());
        layout.drawer = drawer;
        remote.activate_drawer(layout);
    }
    fn bind_feed(
        &mut self,
        client: FrontPageClient,
        mission: Option<String>,
        clients: Entity<ClientState>,
        cx: &mut Context<MissionWorkspace>,
    ) {
        let Some(id) = mission.filter(|_| client.supports(&["feed", "follow", "unfollow"])) else {
            return;
        };
        let feed = clients.update(cx, |state, cx| state.mission_feed(client, id, cx));
        let Some(remote) = self.remote_mut() else {
            return;
        };
        if remote.feed.as_ref() != Some(&feed) {
            remote.feed_subscription =
                Some(cx.observe(&feed, |workspace, _, cx| workspace.sync_remote_feed(cx)));
            remote.feed = Some(feed);
        }
    }
    pub(super) fn release_feed(&mut self) -> bool {
        let Some(remote) = self.remote_mut() else {
            return false;
        };
        remote.feed = None;
        remote.feed_subscription = None;
        true
    }
    fn set_sidebar_width(&self, width: f32, cx: &mut Context<MissionWorkspace>) {
        if let Some(remote) = self.remote() {
            remote
                .settings
                .update(cx, |settings, _| settings.sidebar_width = width);
        }
    }
    fn set_terminal_sizes(&mut self, sizes: HashMap<String, (u16, u16)>) {
        if let Some(remote) = self.remote_mut() {
            remote.terminal_sizes = sizes;
        }
    }
    fn prepare_action(
        &mut self,
        client: &FrontPageClient,
        active: bool,
        generation: u64,
        feature: &str,
        key: String,
    ) -> Option<MissionAction> {
        if !client.supports(&[feature]) || (client.is_remote() && !active) {
            return None;
        }
        if let Some(remote) = self.remote_mut() {
            if !remote.pending.insert(key.clone()) {
                return None;
            }
        }
        Some(MissionAction {
            client: client.clone(),
            generation,
            key,
            remote: self.is_remote(),
        })
    }
    fn complete_action<T>(
        &mut self,
        action: MissionAction,
        current: &FrontPageClient,
        generation: u64,
        mission_id: Option<&str>,
        result: Result<T, String>,
        remote_ids: impl FnOnce(T) -> Vec<String>,
    ) -> Option<MissionCompletion> {
        if generation != action.generation
            || !action.client.valid()
            || current.target != action.client.target
        {
            return None;
        }
        let result = result.map(remote_ids);
        let before = action
            .key
            .strip_prefix("shell-close:")
            .filter(|_| result.is_ok())
            .and_then(|id| {
                self.summary(mission_id)
                    .map(|mission| (id.to_owned(), mission.shells.clone()))
            })
            .filter(|(id, shells)| shells.contains(id));
        let remote = self.remote_mut()?;
        remote.pending.remove(&action.key);
        if let Some((id, before)) = before {
            let after = before
                .iter()
                .filter(|shell| **shell != id)
                .cloned()
                .collect();
            remote.drawer_expected = Some((before, after));
        }
        Some(MissionCompletion {
            key: action.key,
            client: action.client,
            generation: action.generation,
            result,
        })
    }
    pub(super) fn begin_shell(&mut self) -> Option<Arc<std::sync::Mutex<Option<String>>>> {
        let remote = self.remote_mut()?;
        if remote.shell_pending || remote.drawer_expected.is_some() {
            return None;
        }
        remote.shell_pending = true;
        Some(remote.shell_started.clone())
    }
    pub(super) fn complete_shell(
        &mut self,
        mission_id: Option<&str>,
        before: Vec<String>,
        layout: &mut MissionLayout,
        result: runner_core::protocol::ClientResult<(String, Vec<String>)>,
    ) -> Option<runner_core::protocol::ClientResult<()>> {
        let current = self
            .summary(mission_id)
            .map(|summary| summary.shells.clone());
        let remote = self.remote_mut()?;
        remote.shell_pending = false;
        Some(result.map(|(id, shells)| {
            *remote.shell_started.lock().unwrap() = None;
            remote.activate_shell = Some(id);
            if current.as_ref() == Some(&before) && before != shells {
                remote.drawer_expected = Some((before, shells));
            }
            remote.activate_drawer(layout);
        }))
    }
    pub(super) fn drawer_actions_available(&self) -> bool {
        self.remote()
            .is_none_or(|remote| !remote.shell_pending && remote.drawer_expected.is_none())
    }
    pub(super) fn shell_pending(&self) -> bool {
        self.remote().is_some_and(|remote| remote.shell_pending)
    }
    pub(super) fn staged_shell_id(&self) -> Option<String> {
        self.remote()
            .and_then(|remote| remote.shell_started.lock().unwrap().clone())
    }
}
impl RemoteMission {
    fn reset_actions(&mut self) {
        self.pending.clear();
        self.shell_pending = false;
        self.shell_started = Arc::new(std::sync::Mutex::new(None));
        self.drawer_expected = None;
        self.activate_shell = None;
    }
    fn activate_drawer(&mut self, layout: &mut MissionLayout) {
        if let Some(id) = self
            .activate_shell
            .clone()
            .filter(|id| layout.drawer.shells().contains(id))
        {
            layout.drawer.activate(&id);
            layout.drawer.set_open(true);
            self.activate_shell = None;
        }
    }
}

impl MissionPresentation {
    pub(super) fn terminal_style(
        &self,
        settings: &AppSettings,
        cx: &App,
    ) -> crate::terminal::element::TerminalStyle {
        let host = self
            .remote()
            .and_then(|remote| remote.overview.as_ref()?.terminal_palette.clone());
        let mut style = crate::surfaces::app_shell::terminal_style_for(settings, cx);
        if let Some(palette) = host {
            style.palette = runner_terminal::terminal::palette_from_wire(palette.into());
        }
        style
    }
}

#[cfg(test)]
impl MissionPresentation {
    pub(super) fn remote_for_test(&self) -> Option<&RemoteMission> {
        self.remote()
    }
}

impl MissionPresentation {
    fn update_projected_asks(&mut self, mission_id: Option<&str>) -> bool {
        let current = self
            .summary(mission_id)
            .map(|mission| mission.asks.clone())
            .unwrap_or_default();
        let Some(remote) = self.remote_mut() else {
            return false;
        };
        if remote.projected_asks.as_ref() == Some(&current) {
            return false;
        }
        remote.projected_asks = Some(current);
        true
    }
    fn new_remote(settings: AppSettings, cx: &mut Context<MissionWorkspace>) -> Self {
        MissionPresentation::Remote(Box::new(RemoteMission {
            settings: cx.new(|_| settings),
            terminal_sizes: HashMap::new(),
            overview: None,
            presentations: HashMap::new(),
            feed: None,
            feed_subscription: None,
            feed_ids: Vec::new(),
            feed_entries: Vec::new(),
            feed_history_revision: 0,
            feed_goal: None,
            generic_signals: HashSet::new(),
            projected_asks: None,
            pending: HashSet::new(),
            shell_pending: false,
            shell_started: Arc::new(std::sync::Mutex::new(None)),
            drawer_expected: None,
            activate_shell: None,
            dialog_focus_reset: false,
            selected_handle: None,
        }))
    }
}

fn pane_holds_session(pane: &runner_core::companion::Pane, chat: &str) -> bool {
    match pane {
        runner_core::companion::Pane::Split { a, b, .. } => {
            pane_holds_session(a, chat) || pane_holds_session(b, chat)
        }
        runner_core::companion::Pane::Leaf { session } => session.as_deref() == Some(chat),
        runner_core::companion::Pane::Unknown(_) => false,
    }
}
