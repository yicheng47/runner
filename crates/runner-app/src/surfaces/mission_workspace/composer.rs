use std::rc::Rc;

use gpui::prelude::*;
use gpui::{canvas, div, px, rems, AnyElement, CursorStyle, FontWeight, Window};

use super::*;
use crate::surfaces::mission_workspace::composer_model::{
    key_down as composer_key_down, mention_options, select_target as select_composer_target,
    ComposerPost, ComposerState, DraftEdit, RosterEntry as ComposerRosterEntry,
    UploadProgressState,
};
use crate::*;

impl MissionWorkspace {
    pub(super) fn mission_composer_roster(&self) -> Vec<ComposerRosterEntry> {
        self.presentation
            .composer_roster(self.mission_id.as_deref(), &self.sessions, &self.roster)
    }

    fn composer_popup_content(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let roster = self.mission_composer_roster();
        let options = mention_options(&self.composer, &roster);
        if options.is_empty() {
            return None;
        }
        let active_index = self
            .composer
            .active_index
            .min(options.len().saturating_sub(1));
        let picker_root = cx.entity();
        let rows = options.into_iter().enumerate().map(|(index, entry)| {
            let option_root = picker_root.clone();
            let handle = entry.handle.clone();
            div()
                .id(("mission-composer-option", index))
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .rounded_sm()
                .border_1()
                .border_color(if index == active_index {
                    theme::border_strong()
                } else {
                    gpui::transparent_black()
                })
                .bg(if index == active_index {
                    theme::raised()
                } else {
                    gpui::transparent_black()
                })
                .px_2()
                .py_1()
                .cursor_pointer()
                .hover(|row| row.bg(theme::raised()))
                .on_click(move |_, window, cx| {
                    option_root.update(cx, |this, cx| {
                        this.select_mission_composer_target(handle.clone(), window, cx)
                    });
                })
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(theme::text_ui())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::accent())
                        .child(format!("@{}", entry.handle)),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .truncate()
                        .text_size(theme::text_meta())
                        .text_color(theme::muted())
                        .child(if entry.role.is_empty() {
                            entry.runtime
                        } else {
                            format!("{} · {}", entry.role, entry.runtime)
                        }),
                )
                .children((index == active_index).then(|| {
                    div()
                        .ml_auto()
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(theme::text_caption())
                        .text_color(theme::faint())
                        .child("↵")
                }))
        });
        let menu = div()
            .id("mission-composer-roster")
            .relative()
            .max_h(rems(240. / 16.))
            .overflow_hidden()
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel())
            .p_1()
            .shadow_xl()
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .pb(rems(2. / 16.))
                    .text_size(theme::text_caption())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::faint())
                    .child(crate::i18n::text("heading.roster")),
            )
            .child(
                div()
                    .id("mission-composer-roster-scroll")
                    .max_h(rems(205. / 16.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element();
        Some(menu)
    }

    pub(super) fn render_mission_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.composer_focused(window, cx) {
            self.composer_was_focused = true;
        }
        let roster = self.mission_composer_roster();
        let placeholder = self.presentation.composer_placeholder(&self.roster);
        let disabled = self.mission_composer_roster().is_empty() || self.composer.posting;
        self.composer_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, cx);
            input.set_disabled(disabled, cx);
        });
        let options = if self.composer_input.read(cx).is_composing() {
            Vec::new()
        } else {
            mention_options(&self.composer, &roster)
        };
        let picker_open = !options.is_empty();
        let targets = self.composer.targets.clone();
        let posting = self.composer.posting;
        let upload = self.composer.upload.clone();
        let can_send = !disabled
            && !self.composer.preparing
            && (!self.composer.draft.trim().is_empty() || !self.composer.items.is_empty());
        let show_attach = !self.client.is_remote() || self.supports_remote_feed_send_attachments();
        let attach_disabled = disabled || self.composer.preparing;
        let root = cx.entity();
        let anchor_root = root.clone();
        let target_root = root.clone();
        let send_root = root.clone();
        let cancel_root = root.clone();
        let input = self.composer_input.clone();
        let progress_hairline = upload.as_ref().map(|progress| {
            let fraction = if progress.committing || progress.total_bytes == 0 {
                1.0f32
            } else {
                (progress.sent_bytes as f64 / progress.total_bytes as f64).clamp(0.0, 1.0) as f32
            };
            div()
                .debug_selector(|| "MISSION_UPLOAD_PROGRESS_BAR".into())
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(2.))
                .rounded_t_lg()
                .overflow_hidden()
                .bg(theme::with_alpha(theme::accent(), 0.16))
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(fraction))
                        .bg(theme::accent()),
                )
        });
        let upload_status_label = upload.as_ref().map(|progress| {
            let label = if progress.committing {
                crate::i18n::text("ui.sending").to_owned()
            } else {
                let done = progress.completed_items.min(progress.total_items);
                crate::i18n::tf(
                    "mission.upload_progress",
                    &[
                        ("done", done.to_string()),
                        ("total", progress.total_items.to_string()),
                        (
                            "sent",
                            crate::surfaces::files::format_size(progress.sent_bytes),
                        ),
                        (
                            "total_size",
                            crate::surfaces::files::format_size(progress.total_bytes),
                        ),
                    ],
                )
            };
            div()
                .debug_selector(|| "MISSION_UPLOAD_STATUS".into())
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(theme::text_meta())
                .text_color(theme::muted())
                .child(runner_app::ui::button::spinner(
                    "mission-upload-spinner",
                    12.,
                    theme::accent(),
                ))
                .child(label)
        });
        let action_button = if let Some(progress) = upload.as_ref() {
            let cancel_disabled = progress.committing;
            div()
                .id("mission-composer-cancel")
                .debug_selector(|| "MISSION_COMPOSER_CANCEL".into())
                .flex_none()
                .rounded_md()
                .border_1()
                .border_color(theme::border_strong())
                .bg(theme::raised())
                .px_3()
                .py_1()
                .opacity(if cancel_disabled { 0.5 } else { 1. })
                .cursor(if cancel_disabled {
                    CursorStyle::OperationNotAllowed
                } else {
                    CursorStyle::PointingHand
                })
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(theme::text_ui())
                .text_color(theme::text())
                .when(!cancel_disabled, |el| {
                    el.on_click(move |_, _, cx| {
                        cancel_root.update(cx, |this, cx| {
                            this.cancel_current_mission_upload(cx);
                        });
                    })
                })
                .child(crate::i18n::text("ui.cancel"))
                .into_any_element()
        } else {
            div()
                .id("mission-composer-send")
                .flex_none()
                .rounded_md()
                .bg(theme::accent())
                .map(|element| {
                    #[cfg(test)]
                    let element = crate::theme_snapshot::record_fill("MISSION_ACCENT", element);
                    element
                })
                .px_3()
                .py_1()
                .opacity(if can_send { 1. } else { 0.5 })
                .cursor(if can_send {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::OperationNotAllowed
                })
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(theme::text_ui())
                .text_color(theme::accent_ink())
                .on_click(move |_, window, cx| {
                    send_root.update(cx, |this, cx| {
                        this.post_current_mission_composer(window, cx)
                    });
                })
                .child(if posting {
                    crate::i18n::text("ui.sending")
                } else {
                    crate::i18n::text("ui.send")
                })
                .into_any_element()
        };
        let mut field = div()
            .id("mission-composer-field")
            .relative()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .px_4()
            .py_3()
            .on_key_down(cx.listener(Self::on_attachment_tab))
            .children(progress_hairline)
            .children(self.render_draft_tray(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(targets.into_iter().map(|target| {
                        let clear_root = target_root.clone();
                        let clear_target = target.clone();
                        div()
                            .id(SharedString::from(format!(
                                "mission-composer-target-{target}"
                            )))
                            .flex_none()
                            .rounded_sm()
                            .bg(theme::with_alpha(theme::accent(), 0.15))
                            .px_1()
                            .py(rems(2. / 16.))
                            .cursor(if posting {
                                CursorStyle::OperationNotAllowed
                            } else {
                                CursorStyle::PointingHand
                            })
                            .font_family(theme::UI_MONOSPACE_FONT)
                            .text_size(theme::text_ui())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::accent())
                            .on_click(move |_, window, cx| {
                                clear_root.update(cx, |this, cx| {
                                    this.clear_mission_composer_target(&clear_target, window, cx)
                                });
                            })
                            .child(format!("@{target}"))
                    }))
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .key_context("MissionComposer")
                            .capture_action(cx.listener(Self::paste_attachments))
                            .child(input),
                    )
                    .children(upload_status_label)
                    .children(show_attach.then(|| self.attach_files_button(attach_disabled, cx)))
                    .child(action_button),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, _, cx| {
                        anchor_root.update(cx, |this, _| this.composer_anchor = Some(bounds));
                    },
                )
                .absolute()
                .inset_0(),
            );

        if let (true, Some(anchor)) = (picker_open, self.composer_anchor) {
            let menu = self.composer_popup_content(window, cx).unwrap();
            let dismiss_root = root.clone();
            let dismiss: runner_app::ui::menu::DismissHandler = Rc::new(move |_, cx| {
                dismiss_root.update(cx, |this, cx| {
                    this.composer.picker_dismissed = true;
                    cx.notify();
                });
            });
            field = field.child(runner_app::ui::menu::popup_layer(
                anchor,
                window,
                px(380. * self.settings(cx).app_zoom),
                menu,
                dismiss,
            ));
        }

        div()
            .flex_none()
            .border_t_1()
            .border_color(theme::border())
            .bg(theme::bg())
            .px(rems(40. / 16.))
            .pt(rems(14. / 16.))
            .pb_5()
            .children(self.attachment_notice())
            .child(field)
            .into_any_element()
    }

    pub(super) fn on_mission_composer_key_down(
        &mut self,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer.posting
            || self.secondary_state(cx).secondary
            || self.composer_input.read(cx).is_composing()
        {
            return;
        }
        let transition =
            composer_key_down(&self.composer, &self.mission_composer_roster(), key, shift);
        if !transition.prevent_default {
            return;
        }
        self.apply_mission_composer_state(transition.state, transition.edit, cx);
        if let Some(post) = transition.post {
            self.post_mission_composer(post, window, cx);
        } else {
            self.composer_input
                .read(cx)
                .focus_handle()
                .focus(window, cx);
            cx.notify();
        }
    }

    fn apply_mission_composer_state(
        &mut self,
        state: ComposerState,
        edit: Option<DraftEdit>,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = edit {
            if !self.composer_input.update(cx, |input, input_cx| {
                input.replace_range(edit.range, &edit.text, input_cx)
            }) {
                return;
            }
        }
        self.composer = state;
    }

    fn select_mission_composer_target(
        &mut self,
        handle: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer.posting
            || self.secondary_state(cx).secondary
            || self.composer_input.read(cx).is_composing()
        {
            return;
        }
        let transition = select_composer_target(&self.composer, handle);
        self.apply_mission_composer_state(transition.state, transition.edit, cx);
        self.composer_input
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        cx.notify();
    }

    fn clear_mission_composer_target(
        &mut self,
        handle: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mission_composer_roster().is_empty()
            || self.composer.posting
            || self.secondary_state(cx).secondary
        {
            return;
        }
        self.composer.targets.retain(|target| target != handle);
        self.composer_input
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn post_current_mission_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.composer.draft.trim().to_owned();
        if text.is_empty() && self.composer.items.is_empty() {
            return;
        }
        self.post_mission_composer(
            ComposerPost {
                text,
                to: runner_core::Recipients::new(self.composer.targets.clone()),
            },
            window,
            cx,
        );
    }

    pub(super) fn post_mission_composer(
        &mut self,
        post: ComposerPost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mission_id) = self.mission_id.clone() else {
            return;
        };
        if self.composer.preparing
            || (post.text.trim().is_empty() && self.composer.items.is_empty())
            || !self.remote_supports(&["post"])
            || (self.client.is_remote()
                && !self
                    .mission_view()
                    .is_some_and(|mission| mission.status == MissionStatus::Running))
            || self.mission_composer_roster().is_empty()
            || self.composer.posting
            || self.secondary_state(cx).secondary
        {
            return;
        }
        let handles = self
            .mission_composer_roster()
            .into_iter()
            .map(|member| member.handle)
            .collect::<Vec<_>>();
        let resolved =
            match runner_core::addressing::resolve(&post.text, post.to.as_slice(), &handles) {
                Ok(resolved) => resolved,
                Err(error) => {
                    self.report_error(
                        action_failure(
                            crate::i18n::message("action.send_message"),
                            error.to_string(),
                        ),
                        cx,
                    );
                    cx.notify();
                    return;
                }
            };
        let items = self.composer.items.clone();
        let remote_with_attachments = self.client.is_remote() && !items.is_empty();
        if remote_with_attachments && !self.supports_remote_feed_send_attachments() {
            self.composer.errors = vec![self.remote_attach_update_message(cx)];
            cx.notify();
            return;
        }
        self.composer.posting = true;
        self.composer.errors.clear();
        self.composer_input
            .update(cx, |input, input_cx| input.set_disabled(true, input_cx));

        let op_id = if remote_with_attachments {
            let op_id = ulid::Ulid::new().to_string();
            let total_bytes: u64 = items.iter().map(|item| item.bytes).sum();
            self.composer.upload = Some(UploadProgressState {
                op_id: op_id.clone(),
                completed_items: 0,
                total_items: items.len(),
                sent_bytes: 0,
                total_bytes,
                committing: false,
            });
            Some(op_id)
        } else {
            self.composer.upload = None;
            None
        };
        cx.notify();

        let core = self.client.clone();
        let guard = core.clone();
        let submitted = mission_id.clone();
        let submitted_computer = self.client.target.computer_id().map(str::to_owned);
        let submitted_op_id = op_id.clone();
        let shell = self.shell.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = if let Some(op_id) = op_id {
                let sources: Vec<_> = items.iter().map(|item| item.source.clone()).collect();
                let to = resolved.recipients.as_slice().to_vec();
                let text = resolved.text;
                super::attachment_view::spawn_blocking_rpc("remote-mission-post-rpc", move || {
                    let out = core.post_remote_attachments(submitted, to, text, sources, op_id);
                    drop(items);
                    out
                })
                .await
                .unwrap_or_else(|| {
                    Err(runner_core::protocol::ClientError::upload(
                        runner_core::attachments::RemoteUploadError::Failed {
                            detail: "Upload worker exited unexpectedly.".into(),
                        },
                    ))
                })
            } else {
                let sources: Vec<_> = items.iter().map(|item| item.source.clone()).collect();
                cx.background_spawn(async move {
                    let out = core.post(
                        submitted,
                        resolved.recipients.as_slice().to_vec(),
                        resolved.text,
                        sources,
                    );
                    drop(items);
                    out
                })
                .await
            };
            if remote_with_attachments {
                let Some(ref op_id) = submitted_op_id else {
                    return;
                };
                enum DeliveryTarget {
                    LiveWorkspace(Entity<MissionWorkspace>),
                    SavedSnapshot,
                    None,
                }
                let target = submitted_computer
                    .as_deref()
                    .and_then(|computer_id| {
                        shell
                            .update_in(cx, |root, _window, _cx| {
                                if root.remote_client.computer_id() == Some(computer_id) {
                                    if let Some(ws) = root.remote_client.mission_workspace_entity()
                                    {
                                        return DeliveryTarget::LiveWorkspace(ws);
                                    }
                                }
                                if let Some(selection) =
                                    root.remote_client.ui.selections.get_mut(computer_id)
                                {
                                    if let Some(snapshot) = selection.mission_state.as_mut() {
                                        let host = crate::i18n::text(
                                            "mission.attach_remote_host_fallback",
                                        );
                                        let formatted = result.as_ref().err().map(|error| {
                                            if let Some(upload_err) = error.upload_error() {
                                                (
                                                    matches!(
                                                        upload_err,
                                                        runner_core::attachments::RemoteUploadError::Cancelled
                                                    ),
                                                    super::attachments::format_remote_upload_error_with_host(
                                                        upload_err, host,
                                                    ),
                                                )
                                            } else {
                                                (false, error.to_string())
                                            }
                                        });
                                        snapshot.apply_attachment_post_outcome(
                                            &mission_id,
                                            op_id,
                                            result.is_ok(),
                                            formatted,
                                        );
                                        return DeliveryTarget::SavedSnapshot;
                                    }
                                }
                                DeliveryTarget::None
                            })
                            .ok()
                    })
                    .unwrap_or(DeliveryTarget::None);
                match target {
                    DeliveryTarget::LiveWorkspace(ws) => {
                        let _ = ws.update_in(cx, |this, window, cx| {
                            this.apply_remote_attachment_post_outcome(
                                &mission_id,
                                op_id,
                                &result,
                                Some(window),
                                cx,
                            );
                        });
                    }
                    DeliveryTarget::SavedSnapshot => {}
                    DeliveryTarget::None => {
                        let _ = weak.update_in(cx, |this, window, cx| {
                            if this.client.target.computer_id() != submitted_computer.as_deref() {
                                return;
                            }
                            this.apply_remote_attachment_post_outcome(
                                &mission_id,
                                op_id,
                                &result,
                                Some(window),
                                cx,
                            );
                        });
                    }
                }
                return;
            }

            let _ = weak.update_in(cx, |this, window, cx| {
                if !guard.valid() {
                    return;
                }
                if this.mission_id.as_deref() != Some(&mission_id) {
                    match result {
                        Ok(()) => {
                            this.drafts.remove(&mission_id);
                        }
                        Err(_) => {
                            if let Some(draft) = this.drafts.get_mut(&mission_id) {
                                if draft.upload.is_none() {
                                    draft.posting = false;
                                }
                            }
                        }
                    }
                    return;
                }
                if this.composer.upload.is_some() {
                    return;
                }
                this.composer.posting = false;
                let roster_empty = this.mission_composer_roster().is_empty();
                this.composer_input.update(cx, |input, input_cx| {
                    input.set_disabled(roster_empty, input_cx)
                });
                match result {
                    Ok(_) => {
                        this.composer = ComposerState::default();
                        this.composer_input
                            .update(cx, |input, input_cx| input.reset("", input_cx));
                    }
                    Err(error) => {
                        this.report_error(
                            action_failure(
                                crate::i18n::message("action.send_message"),
                                error.to_string(),
                            ),
                            cx,
                        );
                    }
                }
                if this.active {
                    this.composer_input
                        .read(cx)
                        .focus_handle()
                        .focus(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn apply_remote_attachment_post_outcome(
        &mut self,
        mission_id: &str,
        op_id: &str,
        result: &runner_core::protocol::ClientResult<()>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let formatted_error = result.as_ref().err().map(|error| {
            if let Some(upload_err) = error.upload_error() {
                (
                    matches!(
                        upload_err,
                        runner_core::attachments::RemoteUploadError::Cancelled
                    ),
                    self.format_remote_mission_upload_error(upload_err, cx),
                )
            } else {
                (false, error.to_string())
            }
        });

        let active_matches = self.mission_id.as_deref() == Some(mission_id)
            && self
                .composer
                .upload
                .as_ref()
                .is_some_and(|upload| upload.op_id == op_id);
        if active_matches {
            self.composer.posting = false;
            self.composer.upload = None;
            let roster_empty = self.mission_composer_roster().is_empty();
            self.composer_input.update(cx, |input, input_cx| {
                input.set_disabled(roster_empty, input_cx)
            });
            match result {
                Ok(()) => {
                    self.composer = ComposerState::default();
                    self.composer_input
                        .update(cx, |input, input_cx| input.reset("", input_cx));
                }
                Err(_) => {
                    if let Some((cancelled, msg)) = formatted_error {
                        if cancelled {
                            self.composer.errors.clear();
                        } else {
                            self.composer.errors = vec![msg];
                        }
                    }
                }
            }
            if self.active {
                if let Some(window) = window {
                    self.composer_input
                        .read(cx)
                        .focus_handle()
                        .focus(window, cx);
                }
            }
            cx.notify();
            return true;
        }

        if let Some(draft) = self.drafts.get_mut(mission_id) {
            if draft
                .upload
                .as_ref()
                .is_some_and(|upload| upload.op_id == op_id)
            {
                match result {
                    Ok(()) => {
                        self.drafts.remove(mission_id);
                    }
                    Err(_) => {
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
                cx.notify();
                return true;
            }
        }
        false
    }

    pub(super) fn cancel_current_mission_upload(&mut self, _cx: &mut Context<Self>) {
        let Some(upload) = self.composer.upload.as_ref() else {
            return;
        };
        if upload.committing {
            return;
        }
        let op_id = upload.op_id.clone();
        let client = self.client.clone();
        super::attachment_view::spawn_detached_rpc("remote-mission-cancel-rpc", move || {
            let _ = client.cancel_remote_mission_post(op_id);
        });
    }
}

fn mission_composer_placeholder(roster: &[SlotWithRole]) -> &'static str {
    if roster.is_empty() {
        crate::i18n::text("ui.add_a_role_to_start_messaging")
    } else {
        crate::i18n::text("ui.message_everyone_handle_to_address_one")
    }
}

impl remote::MissionPresentation {
    pub(super) fn composer_roster(
        &self,
        mission_id: Option<&str>,
        sessions: &[SessionRow],
        roster: &[SlotWithRole],
    ) -> Vec<ComposerRosterEntry> {
        if self.is_remote() {
            return self
                .members(mission_id, sessions)
                .into_iter()
                .map(|member| ComposerRosterEntry {
                    handle: member.handle,
                    role: String::new(),
                    runtime: member.runtime,
                })
                .collect();
        }
        roster
            .iter()
            .map(|member| ComposerRosterEntry {
                handle: member.slot.slot_handle.clone(),
                role: member.role.handle.clone(),
                runtime: member
                    .slot
                    .runtime_override
                    .clone()
                    .unwrap_or_else(|| member.role.runtime.clone()),
            })
            .collect()
    }
}

impl remote::MissionPresentation {
    pub(super) fn composer_placeholder(&self, roster: &[SlotWithRole]) -> &'static str {
        if self.is_remote() {
            crate::i18n::text("ui.message_everyone_handle_to_address_one")
        } else {
            mission_composer_placeholder(roster)
        }
    }
}
