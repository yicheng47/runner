use gpui::prelude::*;
use gpui::{
    div, px, rems, svg, AnyElement, ClipboardItem, CursorStyle, FontWeight, KeyDownEvent,
    MouseButton, SharedString, Window,
};
use runner_app::ui::{
    app_scrollbar_gutter, Button, ButtonSize, ButtonVariant, RoleAvatar, Tooltip,
};
use runner_core::model::QuestionOutcome;
use runner_core::protocol::model::Event;

use super::*;
use crate::surfaces::mission_workspace::feed_model::{message_target, FeedBlock};
use crate::ui::markdown::{
    reset_compact_press, CompactHeightHandler, FeedSelection, FeedSelectionHandler,
    FeedSelectionPhase, Position,
};
use crate::*;

pub(super) enum QuestionAction {
    Answer(String),
    Dismiss,
    Reopen,
}

impl MissionWorkspace {
    pub(super) fn session_title_tooltip(
        &self,
        session: &crate::surfaces::front_page::model::MissionMemberDisplay,
        cx: &App,
    ) -> String {
        if let Some(title) = self.presentation.remote_title_tooltip(session) {
            return title;
        }
        let runtime = runner_core::protocol::model::Runtime::parse(&session.runtime);
        let extract = |raw: &str| match runtime {
            Some(runtime) => runner_core::protocol::session_title::provider_title_for_runtime(
                raw,
                runtime,
                session.session.cwd.as_deref(),
            ),
            None => runner_core::protocol::session_title::provider_title(
                raw,
                session.session.cwd.as_deref(),
            ),
        };
        let title = self
            .attached
            .get(&session.session.id)
            .map(|chat| chat.terminal.title())
            .or_else(|| {
                self.app_store
                    .read(cx)
                    .bridge
                    .session(&session.session.id)
                    .map(|terminal| terminal.title())
            })
            .and_then(|title| extract(&title))
            .or_else(|| session.live_title.as_deref().and_then(extract));
        match title {
            Some(title) => format!("@{} · {title}", session.handle),
            None => format!("@{}", session.handle),
        }
    }

    pub(super) fn render_mission_tabs(
        &self,
        feed_active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let root = cx.entity();
        let feed_root = root.clone();
        let mut strip = div()
            .id("mission-tabs")
            .debug_selector(|| "MISSION_TABS".into())
            .h(rems(WORKSPACE_TABS_HEIGHT / 16.))
            .w_full()
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .gap_1()
            .overflow_x_scroll()
            .border_b_1()
            .border_color(theme::border())
            .map(|element| {
                #[cfg(test)]
                let element = crate::theme_snapshot::record_fill("MISSION_TABS", element);
                element
            })
            .child(
                mission_tab(
                    "mission-feed-tab",
                    crate::i18n::text("word.feed"),
                    feed_active,
                )
                .on_click(move |_, window, cx| {
                    feed_root.update(cx, |this, cx| this.select_mission_feed(window, cx));
                }),
            );
        if !self.archived() {
            let members = self.members();
            for session_id in &self.open_tabs {
                let Some(session) = members
                    .iter()
                    .find(|session| &session.session.id == session_id)
                else {
                    continue;
                };
                let active = self.active_tab == MissionTab::Session(session_id.clone());
                let status = self.slot_agent_status(session_id, cx);
                let rollup = runner_app::ui::agent_status::StatusRollup {
                    entries: vec![(session_id.clone(), status)],
                };
                let select_id = session_id.clone();
                let close_id = session_id.clone();
                let select_root = root.clone();
                let close_root = root.clone();
                let tab = Tooltip::new(
                    SharedString::from(format!("mission-tab-tooltip-{session_id}")),
                    self.session_title_tooltip(session, cx),
                    div()
                        .id(SharedString::from(format!("mission-tab-{session_id}")))
                        .debug_selector({
                            let session_id = session_id.clone();
                            move || format!("MISSION_TAB {session_id}")
                        })
                        .relative()
                        .h(rems(28. / 16.))
                        .min_w(px(0.))
                        .px(rems(12. / 16.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded_md()
                        .when(active, |tab| tab.bg(theme::panel()))
                        .cursor_pointer()
                        .text_size(theme::text_body())
                        .text_color(if active {
                            theme::text()
                        } else {
                            theme::muted()
                        })
                        .hover(|tab| tab.text_color(theme::text()))
                        .child(
                            svg()
                                .path("terminal.svg")
                                .size(rems(12. / 16.))
                                .flex_none()
                                .text_color(if active {
                                    theme::text()
                                } else {
                                    theme::muted()
                                }),
                        )
                        .child(
                            div()
                                .min_w(px(0.))
                                .max_w(rems(140. / 16.))
                                .truncate()
                                .font_family(theme::UI_MONOSPACE_FONT)
                                .child(format!("@{}", session.handle)),
                        )
                        .when(
                            !runner_core::protocol::model::Runtime::parse(&session.runtime)
                                .is_some_and(runner_core::protocol::model::Runtime::is_shell),
                            |tab| {
                                tab.child(rollup.render(SharedString::from(format!(
                                    "mission-tab-status-{session_id}"
                                ))))
                            },
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "close-mission-tab-{session_id}"
                                )))
                                .group("mission-tab-close")
                                .size_4()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_sm()
                                .text_color(theme::faint())
                                .hover(|button| {
                                    button.bg(theme::raised()).text_color(theme::text())
                                })
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    close_root.update(cx, |this, cx| {
                                        this.close_mission_session_tab(&close_id, window, cx)
                                    });
                                })
                                .child(
                                    svg()
                                        .flex_none()
                                        .path("close.svg")
                                        .size(rems(12. / 16.))
                                        .text_color(theme::faint())
                                        .group_hover("mission-tab-close", |icon| {
                                            icon.text_color(theme::text())
                                        }),
                                ),
                        )
                        .on_click(move |_, window, cx| {
                            select_root.update(cx, |this, cx| {
                                this.select_mission_session(&select_id, window, cx)
                            });
                        }),
                );
                strip = strip.child(
                    div()
                        .min_w(rems(MISSION_TAB_MIN_WIDTH / 16.))
                        .overflow_hidden()
                        .child(tab),
                );
            }
        }
        strip.into_any_element()
    }

    pub(super) fn render_mission_feed(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.begin_feed_image_render_pass();
        self.clear_visible_remote_thumbnails();
        self.feed_vertical_padding = px(48. * self.settings(cx).app_zoom);
        self.feed_was_near_bottom = self.feed_is_near_bottom();
        if self.feed_was_near_bottom {
            self.feed_has_new_messages = false;
        }
        let count = self.feed_item_count();
        let old_count = self.feed_list.item_count();
        if count != old_count {
            let start = count.min(old_count);
            self.splice_feed_items(start..old_count, count - start);
        }
        let scroll_root = cx.weak_entity();
        self.feed_list.set_scroll_handler(move |_, window, cx| {
            let root = scroll_root.clone();
            window.defer(cx, move |_, cx| {
                let _ = root.update(cx, |this, cx| {
                    this.feed_was_near_bottom = this.feed_is_near_bottom();
                    let cleared_unread = this.feed_was_near_bottom && this.feed_has_new_messages;
                    if cleared_unread {
                        this.feed_has_new_messages = false;
                    }
                    if cleared_unread
                        || this.feed_local_images.borrow().has_prunable_evictions()
                        || this.has_pending_remote_thumbnails()
                    {
                        cx.notify();
                    }
                });
            });
        });
        let empty_root = cx.weak_entity();
        let metrics_root = cx.weak_entity();
        let root = cx.entity();
        let pill_root = root.clone();
        let feed_up_root = root.clone();
        let feed_out_root = root.clone();
        let remote_feed = self.presentation.feed();
        let feed_state = remote_feed.as_ref().map(|feed| {
            let feed = feed.read(cx);
            (
                feed.loading,
                feed.older_loading,
                feed.before.is_some(),
                feed.can_load_older(),
                feed.error.clone(),
            )
        });
        let pane = div()
            .relative()
            .min_h(px(0.))
            .flex_1()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .children(feed_state.map(|(loading, older_loading, older, can_load_older, error)| {
                let feed = remote_feed.unwrap().downgrade();
                let retry = feed.clone();
                let failed = error.is_some();
                div()
                    .flex_none().px_4().py_1().flex().items_center().gap_2()
                    .children(error.map(|error| div().text_color(theme::danger()).text_size(theme::text_meta()).child(error)))
                    .children((loading || older_loading).then(|| crate::i18n::text("ui.loading")))
                    .children((older && !loading).then(|| {
                        Button::new("remote-feed-older", crate::i18n::text("mission.load_older"))
                            .variant(ButtonVariant::Ghost).disabled(!can_load_older)
                            .on_press(move |_, cx| { let _ = feed.update(cx, |feed, cx| feed.older(cx)); })
                    }))
                    .children(failed.then(|| {
                        Button::new("remote-feed-refresh", crate::i18n::text("ui.retry"))
                            .variant(ButtonVariant::Ghost).disabled(loading || older_loading)
                            .on_press(move |_, cx| { let _ = retry.update(cx, |feed, cx| feed.retry(cx)); })
                    }))
            }))
            .child(
                div()
                    .id("mission-feed-scroll")
                    .key_context("MissionFeed")
                    .track_focus(&self.root_focus)
                    .min_h(px(0.))
                    .flex_1()
                    .overflow_hidden()
                    .px_6()
                    .flex()
                    .flex_col()
                    .child(
                        gpui::list(self.feed_list.clone(), move |index, _, cx| {
                            root.update(cx, |this, cx| {
                                let entry = this.feed_projection.feed_rows.get(index).copied();
                                let row = if let Some(entry) = entry {
                                    this.render_mission_feed_row(entry, cx)
                                } else if this.feed_projection.feed_rows.is_empty() && index == 0 {
                                    if this.show_empty_feed_notice(cx) {
                                        div()
                                            .debug_selector(|| "MISSION_NO_EVENTS".into())
                                            .px_4()
                                            .text_size(theme::text_ui())
                                            .text_color(theme::faint())
                                            .child(crate::i18n::text("ui.no_events_yet"))
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }
                                } else {
                                    this.render_empty_mission(cx)
                                };
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .when(index >= this.feed_projection.feed_rows.len().max(1), |row| {
                                        row.min_h(this.feed_empty_panel_min_height.get())
                                    })
                                    .when(index > 0 && !matches!(entry, Some(FeedRow::Message { event, part, .. }) if event > 0 || part > 0), |row| row.pt(rems(18. / 16.)))
                                    .child(row)
                                    .into_any_element()
                            })
                        })
                        .min_h(px(0.))
                        .flex_1()
                        .w_full()
                        .py_6(),
                    )
                    .on_action(cx.listener(Self::copy_feed_selection))
                    .on_key_down(cx.listener(Self::on_feed_key_down))
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        feed_up_root.update(cx, |this, _| {
                            this.feed_selecting = false;
                        });
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        reset_compact_press(cx);
                        feed_out_root.update(cx, |this, _| {
                            this.feed_selecting = false;
                        });
                    }),
            )
            .child(
                gpui::canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| {
                        let root = metrics_root.clone();
                        window.defer(cx, move |_, cx| {
                            let _ = root.update(cx, |this, cx| {
                                this.reconcile_visible_remote_thumbnails(cx);
                                let width = this.feed_list.viewport_bounds().size.width;
                                if this.feed_measured_width != Some(width) {
                                    this.feed_measured_width = Some(width);
                                    // GPUI discards height hints on width changes, including the first layout.
                                    this.feed_list.clone().with_uniform_item_height(px(
                                        FEED_ROW_HEIGHT_HINT * this.settings(cx).app_zoom,
                                    ));
                                    this.feed_needs_height_hints.set(false);
                                    cx.notify();
                                    return;
                                }
                                let metrics = this.measure_feed_scrollbar();
                                let previous = this.feed_scrollbar_metrics.replace(metrics);
                                if previous != metrics {
                                    this.feed_scrollbar.update(cx, |_, cx| cx.notify());
                                    if (previous.content - previous.viewport >= 1.)
                                        != (metrics.content - metrics.viewport >= 1.)
                                    {
                                        cx.notify();
                                    }
                                }
                            });
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(
                (self.feed_scrollbar_metrics.get().content
                    - self.feed_scrollbar_metrics.get().viewport
                    >= 1.)
                    .then(|| {
                        let track = div()
                            .id("mission-feed-scrollbar")
                            .debug_selector(|| "MISSION_FEED_SCROLLBAR".into())
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .w(app_scrollbar_gutter())
                            .capture_any_mouse_down(cx.listener(
                                |this, event: &gpui::MouseDownEvent, _, cx| {
                                    if event.button == MouseButton::Left
                                        && this.feed_scrollbar.read(cx).is_visible()
                                    {
                                        this.feed_selecting = false;
                                        this.prepare_feed_scrollbar(cx);
                                        this.feed_list.scrollbar_drag_started();
                                    }
                                },
                            ))
                            .capture_any_mouse_up(cx.listener(
                                |this, event: &gpui::MouseUpEvent, _, cx| {
                                    if event.button == MouseButton::Left {
                                        this.end_feed_scrollbar_drag(cx);
                                    }
                                },
                            ))
                            .on_mouse_up_out(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| this.end_feed_scrollbar_drag(cx)),
                            )
                            .on_scroll(cx.listener(
                                |this, event: &gpui::ScrollEvent, _, cx| {
                                    this.prepare_feed_scrollbar(cx);
                                    let position =
                                        -f32::from(
                                            this.feed_list.scroll_px_offset_for_scrollbar().y,
                                        ) - f32::from(event.delta.pixel_delta(px(20.)).y);
                                    this.feed_list.set_offset_from_scrollbar(gpui::point(
                                        px(0.),
                                        px(-position.max(0.)),
                                    ));
                                    cx.stop_propagation();
                                    cx.notify();
                                },
                            ));
                        div()
                            .absolute()
                            .inset_0()
                            .child(track)
                            .child(self.feed_scrollbar.clone())
                    }),
            )
            .children((count > self.feed_projection.feed_rows.len().max(1)).then(|| {
                gpui::canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| {
                        let root = empty_root.clone();
                        let padding = window.rem_size() * 3.;
                        window.defer(cx, move |_, cx| {
                            let _ = root.update(cx, |this, cx| {
                                if this.feed_item_count()
                                    <= this.feed_projection.feed_rows.len().max(1)
                                {
                                    return;
                                }
                                let panel = this.feed_item_count() - 1;
                                if let Some(bounds) = this.feed_list.bounds_for_item(panel) {
                                    let viewport = this.feed_list.viewport_bounds();
                                    let prefix = bounds.top()
                                        - viewport.top()
                                        - this.feed_list.scroll_px_offset_for_scrollbar().y;
                                    let height =
                                        (viewport.size.height - padding - prefix).max(px(0.));
                                    if (height - this.feed_empty_panel_min_height.get()).abs()
                                        > px(0.5)
                                    {
                                        this.feed_empty_panel_min_height.set(height);
                                        this.splice_feed_items(panel..panel + 1, 1);
                                        cx.notify();
                                    }
                                }
                            });
                        });
                    },
                )
                .absolute()
                .inset_0()
            }))
            .children(self.feed_has_new_messages.then(|| {
                div()
                    .absolute()
                    .bottom_4()
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("mission-feed-new-messages")
                            .debug_selector(|| "mission-feed-new-messages".into())
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .bg(theme::accent())
                            .text_size(theme::text_ui())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::accent_ink())
                            .shadow_md()
                            .cursor_pointer()
                            .hover(|pill| pill.opacity(0.9))
                            .on_click(move |_, _, cx| {
                                pill_root.update(cx, |this, cx| {
                                    this.scroll_feed_to_bottom();
                                    cx.notify();
                                });
                            })
                            .child(crate::i18n::text("ui.new_messages")),
                    )
            }));
        pane.into_any_element()
    }

    fn prepare_feed_scrollbar(&self, cx: &App) {
        if self.feed_needs_height_hints.replace(false) {
            // GPUI splices omit size hints; repair once per interaction, rather than per append.
            self.feed_list
                .clone()
                .with_uniform_item_height(px(FEED_ROW_HEIGHT_HINT * self.settings(cx).app_zoom));
            self.feed_scrollbar_metrics
                .set(self.measure_feed_scrollbar());
        }
    }

    pub(super) fn measure_feed_scrollbar(&self) -> ScrollbarMetrics {
        let viewport = self.feed_list.viewport_bounds();
        let position = -self.feed_list.scroll_px_offset_for_scrollbar().y;
        let content = if !self.feed_list.is_scrollbar_dragging() {
            self.feed_list
                .bounds_for_item(self.feed_list.item_count().saturating_sub(1))
                .map(|bounds| {
                    bounds.bottom() - viewport.top() + position + self.feed_vertical_padding
                })
        } else {
            None
        }
        .unwrap_or(
            viewport.size.height
                + self.feed_list.max_offset_for_scrollbar().y
                + self.feed_vertical_padding,
        );
        ScrollbarMetrics {
            viewport: f32::from(viewport.size.height),
            content: f32::from(content),
            position: f32::from(position)
                .clamp(0., f32::from((content - viewport.size.height).max(px(0.)))),
        }
    }

    fn end_feed_scrollbar_drag(&mut self, cx: &mut Context<Self>) {
        if self.feed_list.is_scrollbar_dragging() {
            self.feed_list.scrollbar_drag_ended();
            cx.notify();
        }
    }

    fn show_empty_feed_notice(&self, cx: &App) -> bool {
        !self.presentation.is_remote()
            || self
                .presentation
                .feed()
                .is_some_and(|feed| feed.read(cx).history_loaded)
    }

    pub(super) fn feed_item_count(&self) -> usize {
        self.feed_projection.feed_rows.len().max(1)
            + usize::from(
                self.mission_composer_roster().is_empty()
                    && !self.loading
                    && mission_slot_actions_available(
                        self.mission_view().as_ref().map(|mission| mission.status),
                        self.archived(),
                        self.secondary,
                    )
                    && (!self.presentation.is_remote()
                        || (self.remote_supports(&["catalog", "addMissionRole"])
                            && self.remote_feed_history_loaded)),
            )
    }

    fn render_empty_mission(&self, cx: &mut Context<Self>) -> AnyElement {
        let shell = self.shell.clone();
        let workspace = cx.entity();
        let description = crate::i18n::text("ui.roles_join_one_at_a_time_each_as_a_worker_every_role_gets_the_goal_give_each_one_its_own_t");
        div()
            .debug_selector(|| "MISSION_NO_ROLES".into())
            .flex_1()
            .min_h(rems(220. / 16.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                svg()
                    .path("user-plus.svg")
                    .size(rems(28. / 16.))
                    .text_color(theme::faint()),
            )
            .child(
                div()
                    .text_size(theme::text_heading())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(crate::i18n::text("ui.no_roles_yet")),
            )
            .child(
                div()
                    .max_w(rems(360. / 16.))
                    .text_center()
                    .text_size(theme::text_ui())
                    .line_height(rems(20. / 16.))
                    .text_color(theme::muted())
                    .child(description),
            )
            .child(
                Button::new("empty-mission-add-role", crate::i18n::text("ui.add_role"))
                    .variant(ButtonVariant::Primary)
                    .icon("plus.svg")
                    .on_press(move |window, cx| {
                        if let Some(context) = workspace.read(cx).add_role_context(window, cx) {
                            let _ = shell.update(cx, |this, cx| {
                                this.open_add_role_modal(context, window, cx)
                            });
                        }
                    }),
            )
            .into_any_element()
    }

    pub(super) fn clear_feed_selection(&mut self) {
        self.feed_selection = None;
        self.feed_selecting = false;
    }

    pub(super) fn remeasure_feed_doc(&self, event_id: &str) {
        let mut start = None;
        let mut end = 0;
        for (index, row) in self.feed_projection.feed_rows.iter().enumerate() {
            let matches = match *row {
                FeedRow::Block(group) => match &self.feed_projection.feed_blocks[group] {
                    FeedBlock::PendingAsk(question) => {
                        question.markdown_id == event_id || question.id == event_id
                    }
                    other => other.id() == event_id,
                },
                FeedRow::Message { group, event, .. } => {
                    match &self.feed_projection.feed_blocks[group] {
                        FeedBlock::MessageGroup { events, .. } => events[event].id == event_id,
                        _ => false,
                    }
                }
            };
            if matches {
                start.get_or_insert(index);
                end = index + 1;
            } else if start.is_some() {
                break;
            }
        }
        if let Some(start) = start {
            self.feed_list.remeasure_items(start..end);
        }
    }

    fn update_feed_selection(
        &mut self,
        phase: FeedSelectionPhase,
        event_id: &str,
        position: Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match phase {
            FeedSelectionPhase::Begin => {
                self.feed_selection = Some(FeedSelection {
                    event_id: event_id.to_owned(),
                    anchor: position,
                    head: position,
                });
                self.feed_selecting = true;
                window.focus(&self.root_focus, cx);
                cx.notify();
            }
            FeedSelectionPhase::Extend if self.feed_selecting => {
                let Some(selection) = self.feed_selection.as_mut() else {
                    return;
                };
                if selection.event_id == event_id && selection.head != position {
                    selection.head = position;
                    cx.notify();
                }
            }
            FeedSelectionPhase::End => {
                if self.feed_selecting {
                    if let Some(selection) = self.feed_selection.as_mut() {
                        if selection.event_id == event_id {
                            selection.head = position;
                        }
                    }
                }
                if self
                    .feed_selection
                    .as_ref()
                    .is_some_and(|selection| selection.anchor == selection.head)
                {
                    self.feed_selection = None;
                }
                self.feed_selecting = false;
                cx.notify();
            }
            FeedSelectionPhase::Extend => {}
        }
    }

    fn feed_height_handler(&self, event_id: &str, cx: &Context<Self>) -> CompactHeightHandler {
        let root = cx.weak_entity();
        let event_id = event_id.to_owned();
        Rc::new(move |cx| {
            let _ = root.update(cx, |this, _| this.remeasure_feed_doc(&event_id));
        })
    }

    fn feed_selection_handler(&self, cx: &mut Context<Self>) -> FeedSelectionHandler {
        let root = cx.entity();
        FeedSelectionHandler::new(move |phase, event_id, position, window, cx| {
            root.update(cx, |this, cx| {
                this.update_feed_selection(phase, event_id, position, window, cx)
            });
        })
    }

    pub(super) fn cached_feed_markdown_in(
        cache: &RefCell<HashMap<String, Rc<FeedMarkdown>>>,
        mode: crate::ui::markdown::CompactImageMode,
        event_id: &str,
        text: &str,
    ) -> Rc<FeedMarkdown> {
        cache
            .borrow_mut()
            .entry(event_id.to_owned())
            .or_insert_with(|| Rc::new(FeedMarkdown::new_with_images(text, mode)))
            .clone()
    }

    pub(super) fn cached_feed_markdown(&self, event_id: &str, text: &str) -> Rc<FeedMarkdown> {
        let mode = self.feed_image_mode();
        if self.feed_markdown_image_mode.replace(mode) != mode {
            self.feed_markdown.borrow_mut().clear();
        }
        Self::cached_feed_markdown_in(&self.feed_markdown, mode, event_id, text)
    }

    fn render_feed_markdown(
        &self,
        event_id: &str,
        text: &str,
        lightbox_header: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handler = self.feed_selection_handler(cx);
        let height_handler = self.feed_height_handler(event_id, cx);
        let local_images = self.feed_local_images_context(event_id, lightbox_header, cx);
        let selection_color = crate::terminal::element::to_hsla(
            app_settings::terminal_palette(self.settings(cx), theme::active_variant()).selection,
            1.,
        );
        let markdown = self.cached_feed_markdown(event_id, text);
        markdown.render_all(
            event_id,
            cx.entity_id(),
            self.feed_selection.as_ref(),
            selection_color,
            Some(&handler),
            Some(&height_handler),
            local_images.as_ref(),
            cx,
        )
    }

    fn on_feed_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.feed_selection.is_some() {
            self.clear_feed_selection();
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn copy_feed_selection(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let Some(selection) = self.feed_selection.as_ref() else {
            return;
        };
        let Some(markdown) = self
            .feed_markdown
            .borrow()
            .get(&selection.event_id)
            .cloned()
        else {
            return;
        };
        let Some(text) = markdown.selected_text(selection) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.stop_propagation();
    }

    fn render_mission_feed_row(&self, row: FeedRow, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(test)]
        self.feed_block_builds.set(self.feed_block_builds.get() + 1);
        match row {
            FeedRow::Block(group) => {
                self.render_mission_feed_block(self.feed_projection.feed_blocks[group].clone(), cx)
            }
            FeedRow::Message { group, event, part } => {
                let FeedBlock::MessageGroup { author, events } =
                    &self.feed_projection.feed_blocks[group]
                else {
                    unreachable!()
                };
                self.render_mission_message_row(
                    author.clone(),
                    &events[0],
                    &events[event],
                    part,
                    event == 0 && part == 0,
                    cx,
                )
            }
        }
    }

    fn render_mission_feed_block(&self, block: FeedBlock, cx: &mut Context<Self>) -> AnyElement {
        let id = block.id().to_owned();
        match block {
            FeedBlock::PendingAsk(question) => self.render_question(question, cx),
            FeedBlock::Divider(event) => div()
                .id(SharedString::from(format!("mission-divider-{id}")))
                .px_4()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .h(rems(1. / 16.))
                        .min_w(px(0.))
                        .flex_1()
                        .bg(theme::border()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(theme::text_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::faint())
                        .when(
                            matches!(
                                event.signal_kind(),
                                Some(SignalKind::RoleJoined | SignalKind::RoleRemoved)
                            ),
                            |label| {
                                label.flex().items_center().gap_2().child(
                                    svg()
                                        .path(
                                            if event.signal_kind() == Some(SignalKind::RoleJoined) {
                                                "log-in.svg"
                                            } else {
                                                "log-out.svg"
                                            },
                                        )
                                        .size(rems(12. / 16.))
                                        .text_color(theme::faint()),
                                )
                            },
                        )
                        .child(mission_divider_label(&event)),
                )
                .child(
                    div()
                        .h(rems(1. / 16.))
                        .min_w(px(0.))
                        .flex_1()
                        .bg(theme::border()),
                )
                .into_any_element(),
            FeedBlock::MessageGroup { .. } => unreachable!(),
            FeedBlock::Signal(event) => self.render_mission_signal_row(event),
            FeedBlock::AskCard {
                event, question_id, ..
            } => self.render_mission_ask_card(event, question_id, cx),
            FeedBlock::Goal { id, ts, text } => {
                let time_label = ts
                    .with_timezone(&chrono::Local)
                    .format(crate::i18n::text("date.time"))
                    .to_string();
                let header_label = format!("{} · {time_label}", crate::i18n::text("heading.goal"));
                div()
                    .id(SharedString::from(format!("mission-goal-{id}")))
                    .px_4()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(RoleAvatar::new("human".to_owned(), 35.))
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::faint())
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::muted())
                                            .child(crate::i18n::text("heading.goal")),
                                    )
                                    .child(time_label),
                            )
                            .child(
                                div()
                                    .mt_1()
                                    .text_size(theme::text_body())
                                    .child(self.render_feed_markdown(&id, &text, header_label, cx)),
                            ),
                    )
                    .into_any_element()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_mission_message_row(
        &self,
        author: String,
        first: &Event,
        event: &Event,
        part: usize,
        header: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let markdown = self.feed_markdown.borrow()[&event.id].clone();
        let human = author == "human";
        let system = author == "runner";
        let author = if system { "system".to_owned() } else { author };
        let target = message_target(first, &self.feed_projection.askers_by_question);
        div()
            .id(SharedString::from(if header {
                format!("mission-message-group-{}", first.id)
            } else {
                format!("mission-message-part-{}-{part}", event.id)
            }))
            .when(header, |row| {
                row.debug_selector({
                    let id = first.id.clone();
                    move || format!("MISSION_MESSAGE_GROUP {id}")
                })
            })
            .px_4()
            .flex()
            .items_start()
            .gap_3()
            .child(if header {
                RoleAvatar::new(author.clone(), 35.).into_any_element()
            } else {
                div().w(rems(35. / 16.)).flex_none().into_any_element()
            })
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .when(cfg!(test), |body| {
                        let id = event.id.clone();
                        body.debug_selector(move || format!("MISSION_MESSAGE_BODY {id} {part}"))
                    })
                    .children(header.then(|| {
                        div()
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(theme::text_meta())
                            .text_color(theme::faint())
                            .child(
                                div()
                                    .truncate()
                                    .font_family(theme::UI_MONOSPACE_FONT)
                                    .text_size(theme::text_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(runner_app::ui::hue_for_seed(&author).color())
                                    .child(if human {
                                        crate::i18n::text("word.you").into()
                                    } else if system {
                                        crate::i18n::text("word.system").into()
                                    } else {
                                        format!("@{author}")
                                    }),
                            )
                            .children(target.map(|target| {
                                div()
                                    .debug_selector(|| format!("MISSION_MESSAGE_TARGET {target}"))
                                    .truncate()
                                    .font_family(theme::UI_MONOSPACE_FONT)
                                    .text_size(theme::text_meta())
                                    .text_color(theme::muted())
                                    .child(format!("→ @{target}"))
                            }))
                            .child(div().flex_none().child(format_event_time(first)))
                    }))
                    .child(
                        div()
                            .when(header, |body| body.mt_1())
                            .when(!header && part == 0, |body| body.pt_1())
                            .flex()
                            .flex_col()
                            .gap_1()
                            .text_size(theme::text_body())
                            .text_color(if system {
                                theme::muted()
                            } else {
                                theme::text()
                            })
                            .children({
                                if markdown.is_empty() {
                                    None
                                } else {
                                    let selection_color = crate::terminal::element::to_hsla(
                                        app_settings::terminal_palette(
                                            self.settings(cx),
                                            theme::active_variant(),
                                        )
                                        .selection,
                                        1.,
                                    );
                                    let lightbox_author = match event.from.as_str() {
                                        "human" => crate::i18n::text("word.you").to_owned(),
                                        "runner" => crate::i18n::text("word.system").to_owned(),
                                        handle => format!("@{handle}"),
                                    };
                                    let lightbox_header =
                                        format!("{lightbox_author} · {}", format_event_time(event));
                                    let local_images = self.feed_local_images_context(
                                        &event.id,
                                        lightbox_header,
                                        cx,
                                    );
                                    Some(markdown.render_row(
                                        part,
                                        &event.id,
                                        cx.entity_id(),
                                        self.feed_selection.as_ref(),
                                        selection_color,
                                        &self.feed_selection_handler(cx),
                                        Some(self.feed_height_handler(&event.id, cx)),
                                        local_images.as_ref(),
                                        cx,
                                    ))
                                }
                            })
                            .when(part + 1 == markdown.row_count(), |body| {
                                body.children(self.render_feed_attachments(event, cx))
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_mission_signal_row(&self, event: Event) -> AnyElement {
        let event_id = event.id.clone();
        let signal = event
            .signal_type
            .as_ref()
            .map(|kind| kind.as_str())
            .unwrap_or("?");
        let interrupted = event.signal_kind() == Some(SignalKind::SessionInterrupted);
        let warning = event.signal_kind() == Some(SignalKind::MissionWarning) || interrupted;
        let accent = if interrupted {
            theme::warning()
        } else {
            theme::danger()
        };
        let restart_summary = slot_restart_signal_summary(&event);
        let payload = if interrupted {
            mission_signal_body(&event)
        } else if warning {
            event
                .payload
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        } else {
            serde_json::to_string_pretty(&event.payload)
                .unwrap_or_else(|_| event.payload.to_string())
        };
        let (author_seed, author_name) = if interrupted {
            ("system", "system".to_owned())
        } else {
            mission_signal_author(&event)
        };
        div()
            .id(SharedString::from(format!("mission-signal-{event_id}")))
            .px_4()
            .flex()
            .items_start()
            .gap_3()
            .child(RoleAvatar::new(author_seed.to_owned(), 35.))
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(theme::text_meta())
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(theme::UI_MONOSPACE_FONT)
                                    .text_size(theme::text_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(runner_app::ui::hue_for_seed(author_seed).color())
                                    .child(author_name),
                            )
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_color(if warning && !interrupted {
                                        theme::danger()
                                    } else {
                                        theme::faint()
                                    })
                                    .child(if let Some(summary) = restart_summary {
                                        format!("· {summary}")
                                    } else if warning {
                                        crate::i18n::tf(
                                            "format.warning",
                                            &[("time", (format_event_time(&event)).to_string())],
                                        )
                                    } else {
                                        crate::i18n::tf(
                                            "format.signal",
                                            &[
                                                ("signal", (signal).to_string()),
                                                (
                                                    "recipient",
                                                    if event.recipients().is_empty() {
                                                        String::new()
                                                    } else {
                                                        format!(
                                                            " → @{}",
                                                            event.recipients().join(", @")
                                                        )
                                                    },
                                                ),
                                                ("time", (format_event_time(&event)).to_string()),
                                            ],
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .mt_2()
                            .rounded_md()
                            .border_1()
                            .border_color(if interrupted {
                                theme::with_alpha(accent, 0.6)
                            } else if warning {
                                theme::with_alpha(accent, 0.3)
                            } else {
                                theme::border()
                            })
                            .bg(if interrupted {
                                theme::with_alpha(accent, 0.1)
                            } else if warning {
                                theme::with_alpha(accent, 0.05)
                            } else {
                                theme::panel()
                            })
                            .p_3()
                            .when(!warning, |payload| {
                                payload.font_family(theme::UI_MONOSPACE_FONT)
                            })
                            .text_size(theme::text_ui())
                            .line_height(rems(17. / 16.))
                            .text_color(if warning { accent } else { theme::muted() })
                            .when(interrupted, |body| {
                                body.flex().items_center().gap_3().child(
                                    svg()
                                        .flex_none()
                                        .path("circle-pause.svg")
                                        .size(rems(14. / 16.))
                                        .text_color(accent),
                                )
                            })
                            .child(div().min_w(px(0.)).flex_1().child(payload)),
                    ),
            )
            .into_any_element()
    }

    fn render_mission_ask_card(
        &self,
        event: Event,
        question_id: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let asker = self
            .feed_projection
            .askers_by_question
            .get(&question_id)
            .cloned()
            .unwrap_or_else(|| "?".into());
        let prompt = event
            .payload
            .get("prompt")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let choices = event
            .payload
            .get("choices")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .filter(|items| !items.is_empty())
            .unwrap_or_else(|| vec!["yes".into(), "no".into()]);
        let on_behalf = event
            .payload
            .get("on_behalf_of")
            .and_then(serde_json::Value::as_str);
        let chain = match on_behalf {
            Some(handle) if handle != asker => crate::i18n::tf(
                "format.you",
                &[
                    ("handle", (handle).to_string()),
                    ("asker", (asker).to_string()),
                ],
            ),
            _ => crate::i18n::text("ui.you").to_owned(),
        };
        self.render_question(
            crate::surfaces::front_page::model::MissionQuestionDisplay {
                id: question_id,
                markdown_id: event.id.clone(),
                asker,
                prompt,
                choices,
                chain,
                time: Some(format_event_time(&event)),
            },
            cx,
        )
    }

    pub(super) fn render_question(
        &self,
        question: crate::surfaces::front_page::model::MissionQuestionDisplay,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let crate::surfaces::front_page::model::MissionQuestionDisplay {
            id: question_id,
            markdown_id,
            asker,
            prompt,
            mut choices,
            chain,
            time,
        } = question;
        let outcome = self.feed_projection.resolved_asks.get(&question_id);
        let pending = outcome.is_none();
        if !pending || !self.remote_supports(&["answer"]) {
            choices.clear();
        }
        let available = !self.presentation.is_remote()
            || self
                .remote_summary()
                .is_some_and(|mission| mission.asks.iter().any(|ask| ask.question == question_id));
        let pending_choice = self.pending_ask_choices.get(&question_id).cloned();
        let submitting = self.submitting_asks.contains(&question_id)
            || !self.questions_enabled()
            || (pending && !available);
        let root = cx.entity();
        let id = question_id.clone();
        let header_button = |label, icon| {
            let label = crate::i18n::text(label);
            Button::new(
                SharedString::from(format!("mission-question-action-{question_id}")),
                label,
            )
            .aria_label(label)
            .icon(icon)
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Sm)
        };
        let action = match outcome {
            None if self.remote_supports(&["dismissQuestion"]) => Some(
                header_button("mission.question_dismiss", "close.svg")
                    .disabled(submitting)
                    .tooltip(crate::i18n::text("mission.question_dismiss_hint"))
                    .on_press(move |_, cx| {
                        root.update(cx, |this, cx| {
                            this.submit_question(id.clone(), QuestionAction::Dismiss, cx)
                        })
                    }),
            ),
            Some(QuestionOutcome::Dismissed) if self.remote_supports(&["reopenQuestion"]) => Some(
                header_button("mission.question_reopen", "undo-2.svg")
                    .disabled(submitting)
                    .on_press(move |_, cx| {
                        root.update(cx, |this, cx| {
                            this.submit_question(id.clone(), QuestionAction::Reopen, cx)
                        })
                    }),
            ),
            Some(QuestionOutcome::Replaced { replacement, .. }) => {
                let target = replacement.clone();
                Some(
                    header_button("mission.question_view", "arrow-down.svg").on_press(
                        move |_, cx| {
                            root.update(cx, |this, cx| this.scroll_to_question(&target, cx))
                        },
                    ),
                )
            }
            _ => None,
        }
        .map(|button| {
            let focus = self
                .question_focus
                .borrow_mut()
                .entry(question_id.clone())
                .or_insert_with(|| cx.focus_handle())
                .clone();
            div()
                .flex_none()
                .ml_auto()
                .child(button.focus_handle(focus))
        });
        let mut buttons = div().mt_3().flex().flex_col().gap_1();
        for (index, choice) in choices.into_iter().enumerate() {
            let action_root = cx.entity();
            let action_question = question_id.clone();
            let action_choice = choice.clone();
            let picked = pending_choice.as_deref() == Some(choice.as_str());
            buttons = buttons.child(
                div()
                    .id(SharedString::from(format!(
                        "mission-answer-{question_id}-{index}"
                    )))
                    .w_full()
                    .rounded_md()
                    .border_1()
                    .border_color(if index == 0 || picked {
                        theme::accent()
                    } else {
                        theme::border()
                    })
                    .bg(if index == 0 {
                        theme::accent()
                    } else {
                        theme::panel()
                    })
                    .px_3()
                    .py_2()
                    .cursor(if submitting {
                        CursorStyle::OperationNotAllowed
                    } else {
                        CursorStyle::PointingHand
                    })
                    .opacity(if submitting { 0.6 } else { 1. })
                    .text_size(theme::text_ui())
                    .font_weight(if index == 0 {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if index == 0 {
                        theme::accent_ink()
                    } else if picked {
                        theme::accent()
                    } else {
                        theme::text()
                    })
                    .when(!submitting, |button| {
                        button.hover(|button| button.border_color(theme::border_strong()))
                    })
                    .on_click(move |_, _, cx| {
                        action_root.update(cx, |this, cx| {
                            this.answer_mission_question(
                                action_question.clone(),
                                action_choice.clone(),
                                cx,
                            )
                        });
                    })
                    .child(choice),
            );
        }
        let lightbox_header = match &time {
            Some(t) => format!("@{asker} · {t}"),
            None => format!("@{asker}"),
        };
        let prompt = if prompt.is_empty() {
            div()
                .text_color(theme::faint())
                .child(crate::i18n::text("ui.no_prompt"))
                .into_any_element()
        } else {
            self.render_feed_markdown(&markdown_id, &prompt, lightbox_header, cx)
        };
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w(px(0.))
                    .truncate()
                    .font_family(theme::UI_MONOSPACE_FONT)
                    .text_size(theme::text_body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(runner_app::ui::hue_for_seed(&asker).color())
                    .child(format!("@{asker}")),
            )
            .when(pending, |header| {
                header.child(
                    div()
                        .flex_none()
                        .rounded_sm()
                        .bg(theme::with_alpha(theme::warning(), 0.1))
                        .px_1()
                        .py(rems(2. / 16.))
                        .text_size(theme::text_micro())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::warning())
                        .child(crate::i18n::text("ui.needs_your_input")),
                )
            })
            .child(
                div()
                    .truncate()
                    .font_family(theme::UI_MONOSPACE_FONT)
                    .text_size(theme::text_meta())
                    .text_color(theme::muted())
                    .child(chain),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .children(time),
            );
        let body = if let Some(outcome) = outcome {
            let (state, icon, detail) = match outcome {
                QuestionOutcome::Answered { choice, note } => (
                    "mission.question_answered",
                    "circle-check.svg",
                    runner_core::model::format_respond_text(choice, note.as_deref()),
                ),
                QuestionOutcome::Dismissed => (
                    "mission.question_dismissed",
                    "circle-minus.svg",
                    crate::i18n::tf("mission.question_no_reply", &[("asker", asker.clone())]),
                ),
                QuestionOutcome::Withdrawn { reason } => (
                    "mission.question_withdrawn",
                    "undo-2.svg",
                    format!("@{asker} · {reason}"),
                ),
                QuestionOutcome::Replaced { reason, .. } => (
                    "mission.question_replaced",
                    "arrow-right-left.svg",
                    format!("@{asker} · {reason}"),
                ),
            };
            header = header.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded_sm()
                    .bg(theme::raised())
                    .px(rems(6. / 16.))
                    .py(rems(2. / 16.))
                    .text_size(theme::text_meta())
                    .text_color(theme::text())
                    .child(
                        svg()
                            .path(icon)
                            .size(rems(12. / 16.))
                            .text_color(theme::muted()),
                    )
                    .child(crate::i18n::text(state)),
            );
            let answered = matches!(outcome, QuestionOutcome::Answered { .. });
            let resolution = div()
                .flex()
                .items_center()
                .gap(rems(6. / 16.))
                .text_size(theme::text_ui())
                .text_color(if answered {
                    theme::text()
                } else {
                    theme::muted()
                })
                .when(answered, |row| {
                    row.font_weight(FontWeight::MEDIUM).child(
                        svg()
                            .flex_none()
                            .path("check.svg")
                            .size(rems(13. / 16.))
                            .text_color(theme::accent()),
                    )
                })
                .child(div().min_w(px(0.)).flex_1().child(detail));
            div()
                .flex()
                .flex_col()
                .gap(rems(5. / 16.))
                .child(prompt)
                .child(resolution)
        } else {
            div()
                .rounded_lg()
                .border_1()
                .border_color(theme::with_alpha(theme::warning(), 0.6))
                .bg(theme::with_alpha(theme::warning(), 0.1))
                .p_4()
                .child(prompt)
                .child(buttons)
        };
        div()
            .id(SharedString::from(format!("mission-ask-{question_id}")))
            .px_4()
            .flex()
            .items_start()
            .gap_3()
            .child(RoleAvatar::new(asker, 35.))
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(rems(5. / 16.))
                    .text_size(theme::text_body())
                    .text_color(theme::text())
                    .child(header.children(action))
                    .child(body),
            )
            .into_any_element()
    }

    fn scroll_to_question(&self, target: &str, cx: &mut Context<Self>) {
        let index = self
            .feed_projection
            .feed_blocks
            .iter()
            .position(|block| match block {
                FeedBlock::AskCard { question_id, .. } => question_id == target,
                FeedBlock::PendingAsk(ask) => ask.id == target,
                _ => false,
            });
        if let Some(index) = index {
            self.feed_list.scroll_to(gpui::ListOffset {
                item_ix: self.feed_projection.feed_block_starts[index],
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    fn questions_enabled(&self) -> bool {
        mission_slot_actions_available(
            self.mission_view().map(|mission| mission.status),
            self.archived(),
            self.secondary,
        )
    }

    pub(super) fn answer_mission_question(
        &mut self,
        question_id: String,
        choice: String,
        cx: &mut Context<Self>,
    ) {
        self.submit_question(question_id, QuestionAction::Answer(choice), cx)
    }

    pub(super) fn submit_question(
        &mut self,
        question_id: String,
        action: QuestionAction,
        cx: &mut Context<Self>,
    ) {
        let Some(mission_id) = self.mission_id.clone() else {
            return;
        };
        let (feature, label) = match &action {
            QuestionAction::Answer(_) => ("answer", "action.answer"),
            QuestionAction::Dismiss => ("dismissQuestion", "action.dismiss_question"),
            QuestionAction::Reopen => ("reopenQuestion", "action.reopen_question"),
        };
        let valid = match action {
            QuestionAction::Reopen => matches!(
                self.feed_projection.resolved_asks.get(&question_id),
                Some(QuestionOutcome::Dismissed)
            ),
            _ => {
                !self
                    .feed_projection
                    .resolved_asks
                    .contains_key(&question_id)
                    && (!self.client.is_remote()
                        || self.remote_summary().is_some_and(|mission| {
                            mission.asks.iter().any(|ask| ask.question == question_id)
                        }))
            }
        };
        if !valid
            || !self.questions_enabled()
            || !self.remote_supports(&[feature])
            || self.secondary_state(cx).secondary
            || !self.submitting_asks.insert(question_id.clone())
        {
            return;
        }
        if let QuestionAction::Answer(choice) = &action {
            self.pending_ask_choices
                .insert(question_id.clone(), choice.clone());
        }
        self.invalidate_feed_ask(&question_id);
        cx.notify();
        let core = self.client.clone();
        let guard = core.clone();
        let generation = self.generation;
        let post_question = question_id.clone();
        let task = cx.background_spawn(async move {
            match action {
                QuestionAction::Answer(choice) => core.answer(mission_id, post_question, choice),
                QuestionAction::Dismiss => {
                    core.set_question_dismissed(mission_id, post_question, true)
                }
                QuestionAction::Reopen => {
                    core.set_question_dismissed(mission_id, post_question, false)
                }
            }
            .map_err(|error| error.to_string())
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |this, cx| {
                if !guard.valid() || (guard.is_remote() && this.generation != generation) {
                    return;
                }
                this.submitting_asks.remove(&question_id);
                this.invalidate_feed_ask(&question_id);
                if let Err(error) = result {
                    this.pending_ask_choices.remove(&question_id);
                    if let Some(feed) = this.presentation.feed() {
                        feed.update(cx, |feed, cx| feed.refresh(cx));
                    } else {
                        this.resync_mission_events(cx);
                    }
                    this.report_error(action_failure(crate::i18n::message(label), error), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl remote::MissionPresentation {
    pub(super) fn remote_title_tooltip(
        &self,
        session: &crate::surfaces::front_page::model::MissionMemberDisplay,
    ) -> Option<String> {
        if self.is_remote() {
            return Some(
                session
                    .live_title
                    .as_ref()
                    .filter(|title| !title.is_empty())
                    .map(|title| format!("@{} · {title}", session.handle))
                    .unwrap_or_else(|| format!("@{}", session.handle)),
            );
        }
        None
    }
}
