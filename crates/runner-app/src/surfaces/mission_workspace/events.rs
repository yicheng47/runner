use std::collections::HashSet;
use std::time::Instant;

use gpui::prelude::*;
use gpui::Window;
use runner_core::protocol::model::Event;

use super::*;
use crate::*;

impl MissionWorkspace {
    pub(crate) fn handle_mission_workspace_event(
        &mut self,
        event: runner_core::protocol::ClientEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.name == "remote/mission-upload-progress" {
            if self.presentation.is_remote() {
                if let Ok(progress) = serde_json::from_value::<
                    runner_core::remote::RemoteMissionUploadProgress,
                >(event.payload)
                {
                    if self.client.target.computer_id() == Some(progress.computer.as_str()) {
                        let apply = |draft: &mut ComposerState| {
                            if let Some(upload) = draft.upload.as_mut() {
                                if upload.op_id == progress.op_id {
                                    upload.completed_items = progress.completed_items;
                                    upload.total_items = progress.total_items;
                                    upload.sent_bytes = progress.sent_bytes;
                                    upload.total_bytes = progress.total_bytes;
                                    upload.committing = progress.committing;
                                    return true;
                                }
                            }
                            false
                        };
                        let updated =
                            if self.mission_id.as_deref() == Some(progress.mission.as_str()) {
                                apply(&mut self.composer)
                            } else {
                                self.drafts.get_mut(&progress.mission).is_some_and(apply)
                            };
                        if updated {
                            cx.notify();
                        }
                    }
                }
            }
            return;
        }
        if event.name == "remote/attachment-download-progress" {
            if self.presentation.is_remote() {
                if let Ok(progress) = serde_json::from_value::<
                    runner_core::remote::RemoteAttachmentDownloadProgress,
                >(event.payload)
                {
                    self.apply_remote_download_progress(progress, cx);
                }
            }
            return;
        }
        if self.presentation.is_remote() || !self.is_active(cx) {
            return;
        }
        let Some(mission_id) = self.mission_id.clone() else {
            return;
        };
        if (event.name == "session/exit"
            || (event.name == "session/status"
                && event.payload.get("status").is_some_and(|status| {
                    status
                        .get("unread_since")
                        .is_some_and(|value| !value.is_null())
                        || status
                            .get("error_since")
                            .is_some_and(|value| !value.is_null())
                        || status
                            .get("failed_since")
                            .is_some_and(|value| !value.is_null())
                })))
            && event
                .payload
                .get("session_id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| self.active_tab == MissionTab::Session(id.to_owned()))
        {
            self.mark_active_session_viewed(window, cx);
        }
        match event.name.as_str() {
            "event/appended" => {
                if event
                    .payload
                    .get("mission_id")
                    .and_then(serde_json::Value::as_str)
                    != Some(mission_id.as_str())
                {
                    return;
                }
                let Some(value) = event.payload.get("event") else {
                    return;
                };
                let Ok(appended) = serde_json::from_value::<Event>(value.clone()) else {
                    return;
                };
                let refresh_roster = appended.from == "human"
                    && matches!(
                        appended.signal_kind(),
                        Some(SignalKind::RoleJoined | SignalKind::RoleRemoved)
                    );
                if self.append_event(appended) {
                    if refresh_roster {
                        self.refresh_open_mission(window, cx);
                    }
                    cx.notify();
                }
            }
            "session/warning" => {
                if event
                    .payload
                    .get("mission_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(mission_id.as_str())
                {
                    self.warning = event
                        .payload
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .map(|message| message.to_owned().into());
                    cx.notify();
                }
            }
            "session/input-error" => {
                let relevant = event
                    .payload
                    .get("session_id")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|session_id| {
                        self.sessions
                            .iter()
                            .any(|session| session.session.id == session_id)
                            || self
                                .layout
                                .drawer
                                .shells()
                                .iter()
                                .any(|shell_id| shell_id == session_id)
                    });
                if relevant {
                    if let Some(message) = event
                        .payload
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                    {
                        self.report_error(
                            action_failure(crate::i18n::message("action.write_terminal"), message),
                            cx,
                        );
                    }
                    cx.notify();
                }
            }
            "session/archived" => {
                if let Some(session_id) = event
                    .payload
                    .get("session_id")
                    .and_then(serde_json::Value::as_str)
                {
                    let relevant = self
                        .sessions
                        .iter()
                        .any(|session| session.session.id == session_id);
                    self.attached.remove(session_id);
                    self.transitions.remove(session_id);
                    if relevant {
                        self.refresh_open_mission(window, cx);
                    }
                }
            }
            "session/exit" | "session/spawned" | "session/updated" => {
                let session_id = event
                    .payload
                    .get("session_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let mission_event = event
                    .payload
                    .get("mission_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(mission_id.as_str());
                let drawer_event = session_id
                    .as_ref()
                    .is_some_and(|session_id| self.layout.drawer.shells().contains(session_id));
                if mission_event || drawer_event {
                    if event.name == "session/exit" {
                        if let Some(session_id) = session_id.as_deref() {
                            if self.transition_kind(session_id)
                                != Some(MissionTransitionKind::Restarting)
                            {
                                self.transitions.remove(session_id);
                            }
                            if mission_event {
                                self.slot_exit_codes.insert(
                                    session_id.to_owned(),
                                    event
                                        .payload
                                        .get("exit_code")
                                        .and_then(serde_json::Value::as_i64)
                                        .and_then(|code| i32::try_from(code).ok()),
                                );
                            }
                            self.closing_drawer_shells.remove(session_id);
                            if drawer_event {
                                let exit_code = event
                                    .payload
                                    .get("exit_code")
                                    .and_then(serde_json::Value::as_i64)
                                    .and_then(|code| i32::try_from(code).ok());
                                self.drawer_exit_codes
                                    .insert(session_id.to_owned(), exit_code);
                                if drawer_session_should_take_focus(&self.layout, session_id) {
                                    self.drawer_focus.focus(window, cx);
                                }
                            }
                        }
                    } else if event.name == "session/spawned" {
                        if let Some(session_id) = session_id.as_deref() {
                            let spawned_seq = chat_lifecycle::spawned_output_seq(&event.payload);
                            self.attached.remove(session_id);
                            self.drawer_exit_codes.remove(session_id);
                            self.slot_exit_codes.remove(session_id);
                            let existing = self.transitions.get_mut(session_id).map(|transition| {
                                if let Some(seq) = spawned_seq {
                                    transition.baseline_seq = seq;
                                }
                                transition.started_at = Instant::now();
                                transition.kind
                            });
                            if let Some(kind) = transition_to_begin_on_spawn(existing) {
                                self.begin_mission_transition(
                                    session_id,
                                    kind,
                                    Some(spawned_seq.unwrap_or(0)),
                                    window,
                                    cx,
                                );
                            }
                        }
                    }
                    if mission_event {
                        self.refresh_open_mission(window, cx);
                    } else {
                        self.refresh_store(StoreRefreshKind::All, cx);
                        if event.name != "session/exit" {
                            if let Some(session_id) = session_id.as_deref() {
                                if let Some(status) = self
                                    .drawer_session_entry(session_id, cx)
                                    .map(|entry| entry.status)
                                {
                                    if let Err(error) = self.ensure_mission_terminal_attached(
                                        session_id, status, window, cx,
                                    ) {
                                        self.report_error(error.to_string(), cx);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "mission/changed" => {
                let relevant = event
                    .payload
                    .get("mission_id")
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|changed| changed == mission_id);
                if relevant {
                    self.refresh_open_mission(window, cx);
                }
            }
            "mission/resync" => self.resync_mission_events(cx),
            _ => {}
        }
    }

    pub(super) fn resync_mission_events(&mut self, cx: &mut Context<Self>) {
        if self.presentation.is_remote() {
            return;
        }
        let Some(mission_id) = self.mission_id.clone() else {
            return;
        };
        let generation = self.generation;
        self.event_resync_generation += 1;
        let resync_generation = self.event_resync_generation;
        let core = self.core(cx).clone();
        let resync_id = mission_id.clone();
        let task = cx.background_spawn(async move {
            core.mission_events_replay(&resync_id)
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |this, cx| {
                if !this.is_current(&mission_id, generation)
                    || this.event_resync_generation != resync_generation
                {
                    return;
                }
                match result {
                    Ok(replayed) => {
                        let old_tail = this.events.last().map(|event| event.id.clone());
                        let mut seen = this
                            .events
                            .iter()
                            .map(|event| event.id.clone())
                            .collect::<HashSet<_>>();
                        for event in replayed {
                            if seen.insert(event.id.clone()) {
                                this.events.push(event);
                            }
                        }
                        this.events.sort_by(|a, b| a.id.cmp(&b.id));
                        let new_tail = this.events.last().cloned();
                        if new_tail.as_ref().map(|event| &event.id) != old_tail.as_ref() {
                            if let Some(tail) = new_tail.as_ref() {
                                this.handle_feed_append(tail);
                            }
                        }
                        this.rebuild_event_projection();
                    }
                    Err(error) => {
                        this.warning = Some(action_failure(
                            crate::i18n::message("action.resync_feed"),
                            error,
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn refresh_open_mission(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.is_remote() {
            return;
        }
        let Some(mission_id) = self.mission_id.clone() else {
            return;
        };
        let generation = self.generation;
        self.refresh_generation += 1;
        let refresh_generation = self.refresh_generation;
        let core = self.core(cx).clone();
        let refresh_id = mission_id.clone();
        let refresh = cx.background_spawn(async move {
            let mission = core
                .mission_get(&refresh_id)
                .map_err(|error| error.to_string())?;
            let sessions = core
                .session_list(&refresh_id)
                .map_err(|error| error.to_string())?;
            let roster = core
                .mission_roster(&refresh_id)
                .map_err(|error| error.to_string())?;
            Ok::<_, String>((mission, sessions, roster))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = refresh.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.is_current(&mission_id, generation)
                    || this.refresh_generation != refresh_generation
                    || !this.is_active(cx)
                {
                    return;
                }
                match result {
                    Ok((mission, sessions, roster)) => {
                        let was_archived = this
                            .mission
                            .as_ref()
                            .map(|mission| mission.archived_at.is_some());
                        let archived = mission.archived_at.is_some();
                        let valid_ids = sessions
                            .iter()
                            .map(|session| session.session.id.clone())
                            .collect::<HashSet<_>>();
                        let previous_ids = this
                            .sessions
                            .iter()
                            .map(|session| session.session.id.clone())
                            .collect::<HashSet<_>>();
                        this.open_tabs.extend(
                            sessions
                                .iter()
                                .filter(|session| !previous_ids.contains(&session.session.id))
                                .map(|session| session.session.id.clone()),
                        );
                        let rebuild = this.mission.as_ref().map(|m| &m.goal_override)
                            != Some(&mission.goal_override)
                            || this.mission.as_ref().map(|m| &m.cwd) != Some(&mission.cwd)
                            || this
                                .roster
                                .iter()
                                .map(|s| &s.slot.slot_handle)
                                .ne(roster.iter().map(|s| &s.slot.slot_handle));
                        this.mission = Some(mission);
                        this.sessions = sessions;
                        this.roster = roster;
                        if rebuild {
                            this.rebuild_event_projection();
                        }
                        let drawer_ids = this
                            .layout
                            .drawer
                            .shells()
                            .iter()
                            .cloned()
                            .collect::<HashSet<_>>();
                        this.transitions.retain(|session_id, _| {
                            valid_ids.contains(session_id) || drawer_ids.contains(session_id)
                        });
                        this.open_tabs
                            .retain(|session_id| valid_ids.contains(session_id));
                        if archived {
                            this.active_tab = MissionTab::Feed;
                            crate::notifications::view_changed(cx);
                            this.open_tabs.clear();
                            let removed_mission_id = mission_id.clone();
                            this.update_app_settings(cx, true, move |settings| {
                                settings
                                    .last_mission_terminal_ids
                                    .remove(&removed_mission_id);
                                true
                            });
                            this.leave_archived_mission(
                                &mission_id,
                                was_archived,
                                archived,
                                window,
                                cx,
                            );
                        } else if matches!(
                            &this.active_tab,
                            MissionTab::Session(session_id) if !valid_ids.contains(session_id)
                        ) {
                            this.active_tab = MissionTab::Feed;
                            crate::notifications::view_changed(cx);
                        }
                        this.sync_mission_copy_entities(cx);
                        if let Err(error) = this.ensure_mission_terminals_attached(window, cx) {
                            this.report_error(error.to_string(), cx);
                        }
                    }
                    Err(error) => this.report_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
