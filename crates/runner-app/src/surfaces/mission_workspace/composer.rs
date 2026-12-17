use std::rc::Rc;

use gpui::prelude::*;
use gpui::{canvas, div, px, rems, AnyElement, CursorStyle, FontWeight, Window};

use super::*;
use crate::surfaces::mission_workspace::composer_model::{
    key_down as composer_key_down, mention_options, select_target as select_composer_target,
    ComposerPost, ComposerState, DraftEdit, RosterEntry as ComposerRosterEntry,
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
        let can_send = !disabled
            && !self.composer.preparing
            && (!self.composer.draft.trim().is_empty() || !self.composer.items.is_empty());
        let root = cx.entity();
        let anchor_root = root.clone();
        let target_root = root.clone();
        let send_root = root.clone();
        let input = self.composer_input.clone();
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
                            .cursor_pointer()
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
                    .children(
                        (!self.client.is_remote()).then(|| self.attach_files_button(disabled, cx)),
                    )
                    .child(
                        div()
                            .id("mission-composer-send")
                            .flex_none()
                            .rounded_md()
                            .bg(theme::accent())
                            .map(|element| {
                                #[cfg(test)]
                                let element =
                                    crate::theme_snapshot::record_fill("MISSION_ACCENT", element);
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
                            }),
                    ),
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

    fn post_current_mission_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        if self.sessions.iter().any(|session| {
            session.session.status == runner_core::protocol::model::SessionStatus::Running
                && (resolved.recipients.is_empty()
                    || resolved.recipients.as_slice().contains(&session.handle))
                && self
                    .attached
                    .get(&session.session.id)
                    .map(|chat| chat.terminal.clone())
                    .or_else(|| self.app_store.read(cx).bridge.session(&session.session.id))
                    .is_some_and(|terminal| !terminal.control().desktop())
        }) {
            return;
        }
        let items = self.composer.items.clone();
        self.composer.posting = true;
        if !self.client.is_remote() {
            self.composer_input
                .update(cx, |input, input_cx| input.set_disabled(true, input_cx));
        }
        cx.notify();
        let core = self.client.clone();
        let guard = core.clone();
        let submitted = mission_id.clone();
        let task = cx.background_spawn(async move {
            core.post(
                submitted,
                resolved.recipients.as_slice().to_vec(),
                resolved.text,
                items.iter().map(|item| item.source.clone()).collect(),
            )
            .map_err(|error| error.to_string())
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if !guard.valid() {
                    return;
                }
                if this.mission_id.as_deref() != Some(&mission_id) {
                    match result {
                        Ok(()) => {
                            this.drafts.remove(&mission_id);
                        }
                        Err(error) => {
                            if let Some(draft) = this.drafts.get_mut(&mission_id) {
                                draft.posting = false;
                                draft.errors = vec![error];
                            }
                        }
                    }
                    return;
                }
                this.composer.posting = false;
                if !guard.is_remote() {
                    this.composer_input.update(cx, |input, input_cx| {
                        input.set_disabled(this.roster.is_empty(), input_cx)
                    });
                }
                match result {
                    Ok(_) => {
                        this.composer = ComposerState::default();
                        this.composer_input
                            .update(cx, |input, input_cx| input.reset("", input_cx));
                    }
                    Err(error) => {
                        this.report_error(
                            action_failure(crate::i18n::message("action.send_message"), error),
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
