use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    div, px, rems, AnyElement, App, DragMoveEvent, FontWeight, MouseButton, SharedString, Window,
    WindowControlArea,
};
use runner_app::ui::resize::{resize_strip, resize_strip_inset, ResizeAxis};
use runner_app::ui::{
    Button, ButtonSize, IconButton, SessionControl, SessionControlKind, SessionControlVariant,
    SessionOverlay, SessionOverlayKind,
};
use runner_core::protocol::model::MissionStatus;

use super::*;
use crate::surfaces::*;
use crate::*;

impl MissionWorkspace {
    pub(super) fn workspace_titlebar_padding(&self, window: &Window, cx: &App) -> f32 {
        let zoom = self.settings(cx).app_zoom;
        if self.sidebar_collapsed && cfg!(target_os = "macos") {
            platform_ui::navigation_left(window, zoom)
                - runner_app::ui::work_card::ISLAND_MARGIN * zoom
                - f32::from(runner_app::ui::work_card::island_hairline(window))
        } else {
            16. * zoom
        }
    }

    pub(super) fn render_collapsed_titlebar_spacer(&self) -> Option<AnyElement> {
        (self.sidebar_collapsed && cfg!(target_os = "macos")).then(|| {
            div()
                .debug_selector(|| "WINDOW_NAVIGATION_SPACE".into())
                .flex_none()
                .w(rems(92. / 16.))
                .h(rems(28. / 16.))
                .into_any_element()
        })
    }

    pub(super) fn render_titlebar_drag_area(
        &self,
        id: &'static str,
        area: gpui::Div,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        area.id(id)
            .window_control_area(WindowControlArea::Drag)
            .capture_any_mouse_down(|event, _, _| platform_ui::capture_titlebar_press(event))
            .on_mouse_down_out(cx.listener(|this, _, _, _| {
                this.titlebar_drag_armed = false;
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.titlebar_drag_armed = false;
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| {
                    this.titlebar_drag_armed = true;
                    platform_ui::titlebar_mouse_down(event, window, cx);
                }),
            )
    }

    pub(crate) fn render_mission_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header = self.cached_region(
            "mission-header",
            gpui::StyleRefinement::default()
                .w_full()
                .h(rems(WORKSPACE_HEADER_HEIGHT / 16.))
                .flex_none(),
            |workspace, window, cx| {
                #[cfg(test)]
                crate::render_counts::count_render("mission-header", cx);
                if workspace.mission_view().is_some() {
                    workspace.configure_mission_action_menu(cx);
                }
                workspace.render_mission_header(window, cx)
            },
            cx,
        );
        let notices = self.render_mission_notices(cx);
        let covered_top = Rc::new(Cell::new(None));
        let column_top = Rc::new(Cell::new(None));
        let body = if self.loading {
            div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .children(self.loading_overlay_visible.then(|| {
                    SessionOverlay::transition("mission-loading", SessionOverlayKind::Starting)
                        .label(crate::i18n::text("ui.loading_mission"))
                }))
                .into_any_element()
        } else if self.mission_view().is_none() {
            self.render_mission_load_error(cx)
        } else {
            self.render_loaded_mission(covered_top.clone(), window, cx)
        };
        let control_ids = self.control_session_ids(cx);
        let group_control = crate::terminal::control::mission_covered(
            control_ids.iter().map(|id| self.attached.get(id)),
        );
        let drawer_visible = self.drawer_visible(group_control);
        let drawer_focused = drawer_visible && self.drawer_focused(window, cx);
        let drawer = drawer_visible.then(|| self.render_mission_terminal_drawer(window, cx));
        let island_hairline = runner_app::ui::work_card::island_hairline(window);
        let mut banners = Vec::new();
        if let Some(daemon_banner) = self
            .shell
            .upgrade()
            .filter(|_| !self.presentation.is_remote())
            .and_then(|shell| {
                shell.update(cx, |shell, cx| {
                    (shell.route != AppRoute::Settings)
                        .then(|| shell.render_daemon_banner(cx))
                        .flatten()
                })
            })
        {
            banners.push(daemon_banner);
        }
        banners.extend(notices);
        let center = div()
            .debug_selector(|| "MISSION_CONTENT_COLUMN".into())
            .pb(rems(8. / 16.))
            .min_w(px(0.))
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| "MISSION_HEADER".into())
                    .child(header),
            )
            .children(runner_app::ui::inset_banner_stack(banners, 8.))
            .child(body)
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_terminal_drawer_resize(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_terminal_drawer_resize(cx)),
            );
        let center = div()
            .debug_selector(|| "MISSION_ISLAND".into())
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .rounded(rems(runner_app::ui::work_card::ISLAND_CORNER_RADIUS / 16.))
            .border(island_hairline)
            .border_color(runner_app::ui::work_card::island_border_color(
                !drawer_focused,
                window,
            ))
            .bg(theme::bg())
            .map(|element| {
                #[cfg(test)]
                let element = crate::theme_snapshot::record_border("MISSION_ISLAND", element);
                element
            })
            .overflow_hidden()
            .child(center)
            .children(self.render_attachment_viewer(cx));
        let center = div()
            .debug_selector(|| "MISSION_COLUMN".into())
            .relative()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .child({
                let column_top = column_top.clone();
                gpui::canvas(
                    move |bounds, _, _| column_top.set(Some(bounds.top())),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
            })
            .child(center)
            .children(drawer.map(|drawer| {
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(
                        resize_strip(
                            "mission-drawer-gutter",
                            ResizeAxis::Rows,
                            false,
                            runner_app::ui::work_card::ISLAND_GAP,
                            self.settings(cx).app_zoom,
                            None,
                            false,
                        )
                        .id("mission-terminal-drawer-resize")
                        .debug_selector(|| "MISSION_DRAWER_GUTTER".into())
                        .on_drag(
                            DrawerResizeDrag,
                            |drag: &DrawerResizeDrag, _, _, cx: &mut App| cx.new(|_| drag.clone()),
                        ),
                    )
                    .child({
                        let drawer = div()
                            .debug_selector(|| "MISSION_DRAWER_ISLAND".into())
                            .relative()
                            .h(rems(self.layout.drawer.height() / 16.))
                            .min_h(rems(MIN_DRAWER_HEIGHT / 16.))
                            .max_h(rems(MAX_DRAWER_HEIGHT / 16.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .rounded(rems(runner_app::ui::work_card::ISLAND_CORNER_RADIUS / 16.))
                            .border(island_hairline)
                            .border_color(runner_app::ui::work_card::island_border_color(
                                drawer_focused,
                                window,
                            ))
                            .bg(theme::bg())
                            .map(|element| {
                                #[cfg(test)]
                                let element = crate::theme_snapshot::record_border(
                                    "MISSION_DRAWER_ISLAND",
                                    element,
                                );
                                element
                            })
                            .overflow_hidden()
                            .child(drawer);
                        if group_control {
                            crate::terminal::control::cover(
                                drawer,
                                "take-back-mission-drawer",
                                &control_ids
                                    .iter()
                                    .filter_map(|id| self.attached.get(id))
                                    .collect::<Vec<_>>(),
                                crate::terminal::control::GroupKind::MissionDrawer,
                            )
                        } else {
                            drawer
                        }
                    })
            }))
            .on_drag_move::<DrawerResizeDrag>(cx.listener(
                |this, event: &DragMoveEvent<DrawerResizeDrag>, _, cx| {
                    this.resize_terminal_drawer(event, cx);
                },
            ))
            .on_drop(cx.listener(|this, _: &DrawerResizeDrag, _, cx| {
                this.finish_terminal_drawer_resize(cx)
            }));
        let center = center.children(group_control.then(|| {
            let card = crate::terminal::control::mission_card(
                &control_ids
                    .iter()
                    .filter_map(|id| self.attached.get(id))
                    .collect::<Vec<_>>(),
            );
            gpui::container_query(move |_, _, _| {
                let inset = covered_top
                    .get()
                    .zip(column_top.get())
                    .map_or(px(0.), |(body, column)| (body - column).max(px(0.)));
                div().size_full().pt(inset).flex().flex_col().child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .p_6()
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(card),
                )
            })
            .absolute()
            .inset_0()
        }));
        let rail_open = self.settings(cx).show_side_panel && self.rail_is_open(cx);
        if !rail_open && self.rail_maximized {
            self.rail_maximized = false;
        }
        let rail_maximized = rail_open && self.rail_maximized && !self.presentation.is_remote();
        let rail_layout = self.rail_layout(cx);
        let rail_sheet = rail_open && !rail_maximized && rail_layout.is_sheet();
        let switched = std::mem::take(&mut self.rail_switched);
        let now = Instant::now();
        if switched {
            self.rail_visibility =
                SidebarVisibilityTransition::new(rail_open && !rail_layout.is_sheet());
            self.rail_sheet_anim = SidebarVisibilityTransition::new(false);
        }
        let (rail_visibility, rail_animating) = if rail_maximized || rail_sheet {
            (1., false)
        } else if rail_layout.is_sheet() {
            self.rail_visibility = SidebarVisibilityTransition::new(false);
            (0., false)
        } else {
            self.rail_visibility.animate_to(
                if rail_open { 1. } else { 0. },
                now,
                Duration::from_millis(MISSION_RAIL_TRANSITION_MS),
            )
        };
        let (rail_sheet_progress, rail_sheet_animating) = if rail_sheet {
            self.rail_sheet_anim.animate_to(
                1.,
                now,
                Duration::from_millis(MISSION_RAIL_TRANSITION_MS),
            )
        } else {
            self.rail_sheet_anim = SidebarVisibilityTransition::new(false);
            (0., false)
        };
        let target_rail_width = rail_layout.width.round();
        let rail_width_mode = (
            rail_layout.widened.is_some(),
            rail_layout.widened.is_some_and(|w| w.tree),
        );
        let prev_rail_mode = self.rail_width_mode;
        self.rail_width_mode = Some(rail_width_mode);
        let rail_mode_changed = prev_rail_mode.is_some_and(|prev| prev != rail_width_mode);
        let (animated_rail_width, rail_width_animating) = if rail_sheet {
            let docked = rail_layout.reserved_docked_width.round();
            self.rail_width_anim = SidebarVisibilityTransition::at(docked);
            (target_rail_width, false)
        } else if switched
            || rail_maximized
            || self.rail_resizing
            || !rail_open
            || (!rail_mode_changed && self.rail_width_anim.started_at.is_none())
        {
            self.rail_width_anim = SidebarVisibilityTransition::at(target_rail_width);
            (target_rail_width, false)
        } else {
            self.rail_width_anim.animate_to(
                target_rail_width,
                now,
                Duration::from_millis(MISSION_RAIL_TRANSITION_MS),
            )
        };
        if rail_animating || rail_sheet_animating || rail_width_animating {
            let weak = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
            window.request_animation_frame();
        }
        if !rail_open && !rail_animating {
            self.rail_files.hide(cx);
        }
        let widened = rail_layout.widened;
        let rail_region_style = if rail_maximized {
            gpui::StyleRefinement::default()
                .flex_1()
                .min_w(px(0.))
                .h_full()
        } else if rail_sheet {
            gpui::StyleRefinement::default()
                .w(rems(rail_layout.width / 16.))
                .h_full()
                .flex_none()
        } else {
            gpui::StyleRefinement::default()
                .w(rems(animated_rail_width * rail_visibility / 16.))
                .h_full()
                .flex_none()
        };
        let rail = self.cached_region(
            "mission-rail",
            rail_region_style,
            move |workspace, window, cx| {
                workspace.render_mission_rail(
                    rail_layout,
                    animated_rail_width,
                    rail_visibility,
                    rail_open || rail_animating,
                    window,
                    cx,
                )
            },
            cx,
        );
        let docked_open = !rail_maximized && !rail_sheet && (rail_open || rail_animating);
        let rail_resize = docked_open.then(|| {
            let zoom = self.settings(cx).app_zoom;
            resize_strip(
                "mission-rail-resize",
                ResizeAxis::Columns,
                false,
                runner_app::ui::resize::RESIZE_GRAB,
                zoom,
                None,
                false,
            )
            .id("mission-rail-resize")
            .debug_selector(|| "MISSION_RAIL_GUTTER".into())
            .map(|handle| {
                #[cfg(any(windows, target_os = "linux"))]
                let handle = handle.occlude();
                handle
            })
            .absolute()
            .top_0()
            .right(px(
                animated_rail_width * rail_visibility * zoom - resize_strip_inset(zoom)
            ))
            .on_drag(
                MissionRailResizeDrag,
                |drag: &MissionRailResizeDrag, _, _, cx: &mut App| cx.new(|_| drag.clone()),
            )
        });
        let sheet_dismiss_root = cx.entity();
        let (docked_rail, sheet_overlay) = if rail_sheet {
            (
                None,
                Some(crate::surfaces::side_panel::overlay_sheet(
                    "mission-rail-sheet",
                    rail,
                    rail_layout.width,
                    rail_sheet_progress,
                    Rc::new(move |window, cx| {
                        sheet_dismiss_root.update(cx, |this, cx| {
                            this.set_rail_open(false, cx);
                            this.focus_active_mission_terminal(window, cx);
                            cx.notify();
                        });
                    }),
                )),
            )
        } else {
            (Some(rail), None)
        };
        let reserved_spacer = (rail_sheet && rail_layout.reserved_docked_width > 0.).then(|| {
            div()
                .w(rems(
                    (rail_layout.reserved_docked_width + runner_app::ui::work_card::ISLAND_GAP)
                        / 16.,
                ))
                .h_full()
                .flex_none()
        });
        div()
            .relative()
            .key_context("Mission")
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if rail_sheet
                    && event.keystroke.key == "escape"
                    && !event.keystroke.modifiers.modified()
                {
                    cx.stop_propagation();
                    this.set_rail_open(false, cx);
                    this.focus_active_mission_terminal(window, cx);
                    cx.notify();
                }
            }))
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .child(self.rail_files.measure(self.settings(cx).app_zoom))
            .when(!rail_maximized, |el| el.child(center))
            .children(docked_open.then(|| {
                div()
                    .w(rems(runner_app::ui::work_card::ISLAND_GAP / 16.))
                    .h_full()
                    .flex_none()
            }))
            .children(reserved_spacer)
            .children(docked_rail)
            .children(rail_resize)
            .children(sheet_overlay)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if !this.feed_selecting && this.feed_selection.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_action(cx.listener(Self::toggle_maximize_rail_action))
            .on_action(cx.listener(Self::stop_focused_session))
            .on_action(cx.listener(Self::resume_focused_session))
            .on_action(cx.listener(Self::focus_previous_mission_tab))
            .on_action(cx.listener(Self::focus_next_mission_tab))
            .on_drag_move::<MissionRailResizeDrag>(cx.listener(
                move |this, event: &DragMoveEvent<MissionRailResizeDrag>, _, cx| {
                    this.rail_resizing = true;
                    let width = f32::from(event.bounds.right() - event.event.position.x)
                        / this.settings(cx).app_zoom;
                    // With a file or diff open the drag sizes the unified viewer beside the right rail.
                    if let Some(widened) = widened {
                        let tree = if widened.tree { widened.tree_width } else { 0. };
                        let width = app_settings::clamp_file_viewer_width(width - tree);
                        this.update_app_settings(cx, false, |settings| {
                            if settings.file_viewer_width == width {
                                return false;
                            }
                            settings.file_viewer_width = width;
                            true
                        });
                        return;
                    }
                    let width = app_settings::clamp_mission_rail_width(width);
                    this.update_app_settings(cx, false, |settings| {
                        if settings.mission_rail_width == width {
                            return false;
                        }
                        settings.mission_rail_width = width;
                        true
                    });
                },
            ))
            .on_drop(cx.listener(|this, _: &MissionRailResizeDrag, _, cx| {
                this.rail_resizing = false;
                this.save_settings(cx);
            }))
            .into_any_element()
    }

    fn stop_focused_session(
        &mut self,
        _: &StopFocusedSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.act_on_focused_session(SessionControlKind::Stop, window, cx);
    }

    fn resume_focused_session(
        &mut self,
        _: &ResumeFocusedSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.act_on_focused_session(SessionControlKind::Resume, window, cx);
    }

    fn act_on_focused_session(
        &mut self,
        action: SessionControlKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drawer_focused(window, cx) {
            return;
        }
        let status = match &self.active_tab {
            MissionTab::Session(session_id) => self
                .members()
                .iter()
                .find(|session| session.session.id == *session_id)
                .map(|session| session.session.status),
            MissionTab::Feed => None,
        };
        let Some(session_id) = focused_slot_action_target(&self.active_tab, status, action) else {
            return;
        };
        let session_id = session_id.to_owned();
        self.act_on_slot(&session_id, action, window, cx);
    }

    fn focus_previous_mission_tab(
        &mut self,
        _: &MissionTabPrevious,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cycle_mission_tab(-1, window, cx);
    }

    fn focus_next_mission_tab(
        &mut self,
        _: &MissionTabNext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cycle_mission_tab(1, window, cx);
    }

    pub(crate) fn render_mission_overlays(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.presentation.is_remote() && !self.active {
            return Vec::new();
        }
        let mut overlays = Vec::new();
        if self.rename_modal.is_some() {
            overlays.push(self.render_mission_rename_modal(cx));
        }
        if self.stop_all_confirm {
            overlays.push(self.render_stop_all_confirm(cx));
        }
        if self.remove_confirm.is_some() {
            overlays.push(self.render_remove_confirm(cx));
        }
        if self.restart_confirm.is_some() {
            overlays.push(self.render_restart_confirm(cx));
        }
        overlays
    }

    fn render_mission_header(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mission = self.mission_view();
        let busy = self.lifecycle_busy();
        let secondary = self.secondary;
        let any_stopped = self.any_resumable_stopped_session();
        let root = cx.entity();
        let resume_root = root.clone();
        let stop_root = root.clone();
        let drawer_root = root.clone();
        let open_rail_root = root;
        let controls = mission.as_ref().and_then(|mission| {
            (mission.status == MissionStatus::Running && !secondary).then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(
                        (any_stopped && !busy && self.remote_supports(&["resumeMission"])).then(
                            || {
                                SessionControl::new("mission-resume", SessionControlKind::Resume)
                                    .variant(SessionControlVariant::Header)
                                    .title(crate::i18n::text(
                                        "ui.respawn_every_stopped_slot_in_this_mission",
                                    ))
                                    .on_press(move |window, cx| {
                                        resume_root.update(cx, |this, cx| {
                                            this.resume_open_mission(window, cx)
                                        });
                                    })
                            },
                        ),
                    )
                    .children(
                        (self.any_session_live()
                            && !busy
                            && self.remote_supports(&["stopMission"]))
                        .then(|| {
                            SessionControl::new("mission-stop", SessionControlKind::Stop)
                                .variant(SessionControlVariant::Header)
                                .title(crate::i18n::text("ui.stop_all_slots"))
                                .on_press(move |window, cx| {
                                    stop_root.update(cx, |this, cx| {
                                        this.open_stop_all_confirm(window, cx)
                                    });
                                })
                        }),
                    )
            })
        });
        let title = mission
            .as_ref()
            .map(|mission| mission.title.clone())
            .unwrap_or_else(|| "…".into());
        // The app store's summary follows link changes; a remote window reads its host's.
        let linked = mission.as_ref().and_then(|mission| {
            if self.client.is_remote() {
                return mission.linked_chat.clone();
            }
            self.app_store
                .read(cx)
                .missions
                .iter()
                .find(|summary| summary.mission.id == mission.id)
                .map_or_else(
                    || mission.linked_chat.clone(),
                    |summary| summary.mission.linked_chat.clone(),
                )
        });
        let back_link = linked.map(|chat| self.render_linked_chat(chat, cx));
        let drawer_action = (mission_drawer_available(self.archived(), secondary)
            && (!self.layout.drawer.shells().is_empty()
                || self.remote_supports(&["startShell", "layout"])))
        .then(|| {
            let open = self.layout.drawer.open();
            IconButton::new(
                "mission-terminal-drawer-toggle",
                if open {
                    "panel-bottom-open.svg"
                } else {
                    "panel-bottom-hidden.svg"
                },
            )
            .tooltip(super::panes::terminal_drawer_tooltip(
                open,
                &self.settings(cx).keymap_overrides,
            ))
            .on_press(move |window, cx| {
                drawer_root.update(cx, |this, cx| this.toggle_terminal_drawer(window, cx));
            })
            .into_any_element()
        });
        let rail_action =
            (self.settings(cx).show_side_panel && !self.rail_is_open(cx)).then(|| {
                IconButton::new("open-mission-rail", "panel-right-hidden.svg")
                    .tooltip(crate::i18n::text("ui.open_side_panel"))
                    .tooltip_shortcut(crate::keymap::shortcut_hint(
                        "toggle-right-sidebar",
                        &self.settings(cx).keymap_overrides,
                    ))
                    .on_press(move |_, cx| {
                        open_rail_root.update(cx, |this, cx| {
                            this.set_rail_open(true, cx);
                            cx.notify();
                        });
                    })
                    .into_any_element()
            });
        let mut header_builder = WorkspaceHeader::new(
            px(self.workspace_titlebar_padding(window, cx)),
            ChatIcon::mission().render(rems(15. / 16.), theme::accent(), true),
            title,
        )
        .sidebar_toggle(self.render_collapsed_titlebar_spacer())
        .title_actions(
            back_link
                .into_iter()
                .chain(controls.into_iter().map(IntoElement::into_any_element)),
        )
        .trailing_actions(drawer_action.into_iter().chain(rail_action));
        if mission.is_some() {
            header_builder =
                header_builder.title_element(self.action_menu.clone().into_any_element());
        }
        let row = header_builder
            .into_div()
            .rounded_tl(rems(9. / 16.))
            .rounded_tr(rems(9. / 16.))
            .debug_selector(|| "MISSION_HEADER_ROW".into())
            .map(|element| {
                #[cfg(test)]
                let element = crate::theme_snapshot::record_fill("MISSION_HEADER_ROW", element);
                element
            });
        self.render_titlebar_drag_area("mission-titlebar-drag", row, cx)
            .into_any_element()
    }

    /// "linked to <chat>": opens the chat, or reads "(archived)" and opens nothing.
    fn render_linked_chat(
        &self,
        chat: runner_core::protocol::LinkedChat,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if chat.archived {
            crate::i18n::tf(
                "format.linked_to_chat_archived",
                &[("chat", chat.title.clone())],
            )
        } else {
            crate::i18n::tf("format.linked_to_chat", &[("chat", chat.title.clone())])
        };
        let shell = self.shell.clone();
        let session = chat.session_id.clone();
        div()
            .id("mission-linked-chat")
            .debug_selector(|| "MISSION_LINKED_CHAT".into())
            .flex_none()
            .flex()
            .items_center()
            .gap(rems(4. / 16.))
            .px(rems(6. / 16.))
            .py(rems(2. / 16.))
            .rounded(rems(4. / 16.))
            .bg(theme::chrome_selected())
            .text_size(theme::text_caption())
            .text_color(theme::muted())
            .child(
                gpui::svg()
                    .path("link.svg")
                    .size(rems(10. / 16.))
                    .text_color(theme::faint()),
            )
            .child(label)
            .when(!chat.archived, |caption| {
                caption
                    .cursor_pointer()
                    .hover(|caption| caption.text_color(theme::text()))
                    .on_click(cx.listener(move |_, _, window, cx| {
                        // A remote open syncs this workspace, which is leased during the click.
                        let shell = shell.clone();
                        let session = session.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = shell.update(cx, |shell, cx| {
                                shell.open_chat_session(&session, window, cx);
                            });
                        });
                    }))
            })
            .into_any_element()
    }

    fn render_mission_notices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut notices = Vec::new();
        if let Some(fallback) = self
            .restore_fallback
            .as_ref()
            .filter(|_| !self.app_store.read(cx).daemon_disconnected)
            .filter(|fallback| {
                fallback.target == self.client.target
                    && self.mission_id.as_deref() == Some(fallback.mission_id.as_str())
            })
        {
            let restore_workspace = cx.entity();
            let dismiss_workspace = cx.entity();
            let offer_id = fallback.offer_id;
            let offer_target = fallback.target.clone();
            let offer_mission_id = fallback.mission_id.clone();
            let slot_session_id = fallback.slot_session_id.clone();
            let busy = self.resuming
                || slot_session_id
                    .as_deref()
                    .is_some_and(|id| self.slot_actions.contains(id));
            notices.push(
                crate::surfaces::worktree_restore::render_restore_fallback_banner(
                    "mission",
                    &fallback.prompt,
                    busy,
                    move |window, cx| {
                        let target = offer_target.clone();
                        let mission_id = offer_mission_id.clone();
                        let slot_id = slot_session_id.clone();
                        restore_workspace.update(cx, |this, cx| {
                            this.confirm_mission_restore_in_main_offer(
                                offer_id, target, mission_id, slot_id, window, cx,
                            );
                        });
                    },
                    move |_, cx| {
                        dismiss_workspace.update(cx, |this, cx| {
                            this.dismiss_mission_restore_fallback_offer(offer_id, cx);
                        });
                    },
                ),
            );
        }
        if let Some(warning) = self
            .warning
            .clone()
            .filter(|_| !self.app_store.read(cx).daemon_disconnected)
        {
            let root = cx.entity();
            notices.push(
                runner_app::ui::WorkspaceBanner::new(
                    "mission-warning-banner",
                    runner_app::ui::Tone::Warning,
                    warning.resolve().to_string(),
                )
                .on_dismiss("dismiss-mission-warning", move |_, cx| {
                    root.update(cx, |this, cx| {
                        this.warning = None;
                        cx.notify();
                    });
                })
                .into_any_element(),
            );
        }
        notices
    }

    fn render_mission_load_error(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(mission_id) = self.mission_id.clone() else {
            return div().into_any_element();
        };
        let root = cx.entity();
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .text_center()
                    .child(
                        div()
                            .text_size(theme::text_title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::i18n::text("ui.mission_unavailable")),
                    )
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::muted())
                            .child(crate::i18n::text("ui.runner_couldn_t_attach_this_mission")),
                    )
                    .child(
                        Button::new("retry-mission-load", crate::i18n::text("ui.retry"))
                            .size(ButtonSize::Sm)
                            .on_press(move |window, cx| {
                                root.update(cx, |this, cx| {
                                    if !this.presentation.is_remote() {
                                        this.enqueue_mission_window_state(&mission_id, window, cx);
                                        this.open_mission(mission_id.clone(), window, cx);
                                    }
                                });
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_mission_terminal_drawer(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active_id = self.layout.drawer.active_shell().map(str::to_owned);
        let strip = self.cached_region(
            "mission-drawer-strip",
            gpui::StyleRefinement::default()
                .w_full()
                .h(rems(super::panes::TERMINAL_DRAWER_HEADER_HEIGHT / 16.))
                .flex_none(),
            |workspace, _, cx| workspace.render_mission_drawer_strip(cx),
            cx,
        );
        let body = active_id
            .as_deref()
            .and_then(|session_id| self.render_mission_drawer_terminal(session_id, window, cx))
            .unwrap_or_else(|| {
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(theme::text_ui())
                    .text_color(theme::faint())
                    .child(crate::i18n::text("ui.terminal_unavailable"))
                    .into_any_element()
            });
        div()
            .id("mission-terminal-drawer")
            .debug_selector(|| "MISSION_TERMINAL_DRAWER".into())
            .track_focus(&self.drawer_focus)
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(strip)
            .child(body)
            .into_any_element()
    }

    pub(super) fn drawer_shell_label(&self, session_id: &str, cx: &App) -> String {
        let live_title = self
            .shell
            .upgrade()
            .and_then(|shell| shell.read(cx).attached_title(session_id, cx))
            .or_else(|| {
                self.attached
                    .get(session_id)
                    .and_then(|chat| chat.terminal.live_title())
            });
        self.drawer_session_entry(session_id, cx)
            .map(|entry| entry.label(live_title.as_deref()))
            .unwrap_or_else(|| "shell".into())
    }

    fn render_mission_drawer_strip(&mut self, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(test)]
        crate::render_counts::count_render("mission-drawer-strip", cx);
        let active_id = self.layout.drawer.active_shell().map(str::to_owned);
        let labels = self
            .layout
            .drawer
            .shells()
            .iter()
            .map(|session_id| self.drawer_shell_label(session_id, cx))
            .collect::<Vec<_>>();
        let root = cx.entity();
        let activate_root = root.clone();
        let close_root = root.clone();
        let add_root = root.clone();
        let hide_root = root;
        super::panes::render_terminal_drawer_strip(
            "mission",
            self.layout.drawer.shells(),
            active_id.as_deref(),
            &labels,
            super::panes::TerminalDrawerCallbacks {
                can_add: self.remote_supports(&["startShell", "layout"])
                    && self.presentation.drawer_actions_available(),
                can_close: self.remote_supports(&["close"])
                    && self.presentation.drawer_actions_available(),
                activate: Rc::new(move |session_id, window, cx| {
                    activate_root.update(cx, |this, cx| {
                        this.activate_terminal_drawer_shell(&session_id, window, cx)
                    });
                }),
                close: Rc::new(move |session_id, window, cx| {
                    close_root.update(cx, |this, cx| {
                        this.request_close_terminal_drawer_shell(&session_id, window, cx)
                    });
                }),
                add: Rc::new(move |window, cx| {
                    add_root.update(cx, |this, cx| this.add_terminal_drawer_shell(window, cx));
                }),
                hide: Rc::new(move |window, cx| {
                    hide_root.update(cx, |this, cx| this.hide_terminal_drawer(window, cx));
                }),
            },
        )
    }

    fn render_mission_drawer_terminal(
        &mut self,
        session_id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let entry = self.drawer_session_entry(session_id, cx)?.clone();
        let session_id = entry.session_id.clone();
        let transition = self.transition_kind(&session_id).map(|kind| match kind {
            MissionTransitionKind::Starting => chat_lifecycle::TransitionKind::Starting,
            MissionTransitionKind::Restarting => chat_lifecycle::TransitionKind::Resuming,
            MissionTransitionKind::Resuming => chat_lifecycle::TransitionKind::Resuming,
        });
        let overlay = chat_lifecycle::resolve_pane_overlay(
            false,
            transition,
            entry.status,
            entry.resumable,
            self.drawer_exit_codes.get(&session_id).copied().flatten(),
        );
        let interactive = self.cached_mission_terminal_interactive(&session_id, cx);
        let scrollable = self.is_active(cx) && transition.is_none();
        let terminal_style = self.terminal_style(cx);
        let terminal_background =
            crate::terminal::element::to_hsla(terminal_style.palette.background, 1.);
        let inner_radius = runner_app::ui::work_card::island_inner_corner_radius(window);
        let terminal_surface = if self.presentation.is_remote() {
            self.remote_terminal_content(&session_id, window, cx)
        } else if let Some(chat) = self.attached.get(&session_id) {
            let terminal = Arc::clone(&chat.terminal);
            let terminal_interaction = chat.terminal_interaction.clone();
            let terminal_scrollbar = chat.terminal_scrollbar.clone();
            let terminal_input = chat.terminal_input.clone();
            let terminal_focus = chat.terminal_focus.clone();
            let terminal_find = chat.terminal_find.clone();
            let open_find = terminal_find.clone();
            let key_id = session_id.clone();
            let copy_id = session_id.clone();
            let paste_id = session_id.clone();
            let root = cx.entity();
            let copy_root = root.clone();
            let mut surface = div()
                .id(SharedString::from(format!(
                    "mission-drawer-terminal-{session_id}"
                )))
                .absolute()
                .inset_0()
                .key_context("Terminal")
                .track_focus(&terminal_focus)
                .flex()
                .pt(rems(super::panes::TERMINAL_SURFACE_PADDING_TOP / 16.))
                .pb(rems(super::panes::TERMINAL_SURFACE_PADDING_BOTTOM / 16.))
                .pl_3()
                .pr_1()
                .rounded_b(inner_radius)
                .bg(terminal_background)
                .map(|surface| {
                    #[cfg(test)]
                    let surface = crate::theme_snapshot::note_bottom_corners(
                        "MISSION_DRAWER_TERMINAL_SURFACE",
                        surface,
                    );
                    surface
                })
                .opacity(match overlay {
                    chat_lifecycle::PaneOverlayState::Starting
                    | chat_lifecycle::PaneOverlayState::Resuming => 0.,
                    chat_lifecycle::PaneOverlayState::Ended { .. } => 0.45,
                    chat_lifecycle::PaneOverlayState::Archiving
                    | chat_lifecycle::PaneOverlayState::None => 1.,
                })
                .on_action(move |action: &Copy, window, cx| {
                    copy_root.update(cx, |this, cx| {
                        this.on_mission_terminal_copy(&copy_id, action, window, cx)
                    });
                })
                .on_action(move |_: &crate::FindInTerminal, window, cx| {
                    open_find.update(cx, |find, cx| find.open(window, cx));
                })
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w(px(0.))
                        .min_h(px(0.))
                        .pr(runner_app::ui::terminal_scrollbar_gutter())
                        .child(
                            TerminalElement::new(
                                terminal,
                                terminal_interaction,
                                terminal_input,
                                terminal_focus,
                                interactive,
                                scrollable,
                                terminal_style,
                            )
                            .scrollable(scrollable)
                            .find(terminal_find.clone())
                            .file_links(Some(
                                self.file_link_route_for_session(Some(&session_id), cx),
                            ))
                            .cached(),
                        )
                        .child(terminal_scrollbar),
                );
            if interactive
                || self
                    .attached
                    .get(&session_id)
                    .is_some_and(|chat| !chat.terminal.control().desktop())
            {
                let key_root = root.clone();
                let paste_root = root.clone();
                let drop_root = root.clone();
                let drop_id = session_id.clone();
                surface = surface
                    .on_key_down(move |event, window, cx| {
                        key_root.update(cx, |this, cx| {
                            this.on_mission_key_down(&key_id, event, window, cx)
                        });
                    })
                    .on_action(move |action: &Paste, window, cx| {
                        paste_root.update(cx, |this, cx| {
                            this.on_mission_paste(&paste_id, action, window, cx)
                        });
                    })
                    .child(runner_app::ui::file_drop_target(
                        &session_id,
                        move |paths, window, cx| {
                            drop_root.update(cx, |this, cx| {
                                this.on_mission_file_drop(&drop_id, paths, window, cx)
                            });
                        },
                    ));
            }
            crate::terminal::find::with_find_bar(surface, &terminal_find)
        } else {
            let fallback = div()
                .absolute()
                .inset_0()
                .rounded_b(inner_radius)
                .bg(terminal_background)
                .text_size(theme::text_ui())
                .text_color(theme::faint())
                .when(
                    matches!(overlay, chat_lifecycle::PaneOverlayState::None),
                    |surface| {
                        surface
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(crate::i18n::text("ui.attaching_terminal"))
                    },
                );
            #[cfg(test)]
            let fallback = crate::theme_snapshot::note_bottom_corners(
                "MISSION_DRAWER_TERMINAL_SURFACE",
                fallback,
            );
            fallback.into_any_element()
        };
        let overlay_element = match overlay {
            chat_lifecycle::PaneOverlayState::Resuming => Some(
                SessionOverlay::transition(
                    format!("mission-drawer-resuming-{session_id}"),
                    SessionOverlayKind::Resuming,
                )
                .label(crate::i18n::text("ui.starting_terminal"))
                .into_any_element(),
            ),
            chat_lifecycle::PaneOverlayState::Starting => Some(
                SessionOverlay::transition(
                    format!("mission-drawer-starting-{session_id}"),
                    SessionOverlayKind::Starting,
                )
                .label(crate::i18n::text("ui.starting_terminal"))
                .into_any_element(),
            ),
            chat_lifecycle::PaneOverlayState::Ended { .. } => None,
            chat_lifecycle::PaneOverlayState::Archiving
            | chat_lifecycle::PaneOverlayState::None => None,
        };
        let terminal_surface = if self.layout.drawer.shells().iter().any(|id| {
            self.attached
                .get(id)
                .is_some_and(|chat| !chat.terminal.control().desktop())
        }) {
            crate::terminal::control::measure_panes_with_padding(
                div().absolute().inset_0().child(terminal_surface),
                &self
                    .layout
                    .drawer
                    .shells()
                    .iter()
                    .filter_map(|id| self.attached.get(id))
                    .collect::<Vec<_>>(),
                self.terminal_style(cx),
                super::panes::TERMINAL_SURFACE_PADDING_TOP,
                super::panes::TERMINAL_SURFACE_PADDING_BOTTOM,
            )
            .into_any_element()
        } else {
            terminal_surface
        };
        let remote = self.attached.get(&session_id).filter(|chat| {
            entry.status == SessionStatus::Running && !chat.terminal.control().desktop()
        });
        let group = crate::terminal::control::mission_covered(
            self.control_session_ids(cx)
                .iter()
                .map(|id| self.attached.get(id)),
        );
        let remote_overlay = (!group)
            .then(|| {
                remote.map(|chat| {
                    crate::terminal::control::cover(
                        div().absolute().inset_0(),
                        format!("take-back-mission-drawer-{session_id}"),
                        &[chat],
                        crate::terminal::control::GroupKind::Tab,
                    )
                })
            })
            .flatten();
        let focus_id = session_id.clone();
        let drawer_body = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .rounded_b(inner_radius)
            .bg(terminal_background)
            .child(terminal_surface)
            .children(overlay_element)
            .children(remote_overlay)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.focus_mission_drawer_terminal(&focus_id, window, cx);
                }),
            );
        #[cfg(test)]
        let drawer_body =
            crate::theme_snapshot::note_bottom_corners("MISSION_DRAWER_TERMINAL_BODY", drawer_body);
        Some(drawer_body.into_any_element())
    }

    fn render_loaded_mission(
        &mut self,
        covered_top: Rc<Cell<Option<Pixels>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.presentation.is_remote()
            && self.members().iter().any(|session| {
                self.app_store
                    .read(cx)
                    .bridge
                    .session(&session.session.id)
                    .is_some_and(|terminal| !terminal.control().desktop())
            })
        {
            match self.ensure_mission_terminals_attached(window, cx) {
                Ok(()) => self.last_render_attach_error = None,
                Err(error) => {
                    let message = error.to_string();
                    if self.last_render_attach_error.as_deref() != Some(message.as_str()) {
                        self.last_render_attach_error = Some(message.clone());
                        self.report_error(message, cx);
                    }
                }
            }
        }
        if !self.layout.drawer.open() {
            for id in self.layout.drawer.shells() {
                if let Some(chat) = self
                    .attached
                    .get(id)
                    .filter(|chat| !chat.terminal.control().desktop())
                {
                    chat.terminal_interaction
                        .update(cx, |interaction, _| interaction.pane_size = None);
                }
            }
        }
        let control_ids = self.control_session_ids(cx);
        let group_control = crate::terminal::control::mission_covered(
            control_ids.iter().map(|id| self.attached.get(id)),
        );
        let feed_active = self.secondary || self.active_tab == MissionTab::Feed;
        let tabs = self.cached_region(
            "mission-tabs",
            gpui::StyleRefinement::default()
                .w_full()
                .h(rems(WORKSPACE_TABS_HEIGHT / 16.))
                .flex_none(),
            move |workspace, _, cx| workspace.render_mission_tabs(feed_active, cx),
            cx,
        );
        let pane = if feed_active {
            self.cached_region(
                "mission-feed",
                gpui::StyleRefinement::default().size_full(),
                |workspace, window, cx| workspace.render_mission_feed_surface(window, cx),
                cx,
            )
        } else {
            match &self.active_tab {
                MissionTab::Session(session_id) => {
                    let session = self
                        .members()
                        .iter()
                        .find(|session| session.session.id == *session_id)
                        .cloned();
                    session
                        .map(|session| self.render_mission_terminal_pane(session, window, cx))
                        .unwrap_or_else(|| self.render_mission_feed_surface(window, cx))
                }
                MissionTab::Feed => self.cached_region(
                    "mission-feed",
                    gpui::StyleRefinement::default().size_full(),
                    |workspace, window, cx| workspace.render_mission_feed_surface(window, cx),
                    cx,
                ),
            }
        };
        let mut panes = div()
            .relative()
            .min_h(px(0.))
            .flex_1()
            .overflow_hidden()
            .child(pane)
            .child(
                gpui::canvas(
                    move |bounds, _, _| covered_top.set(Some(bounds.top())),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        if self.archiving {
            panes = panes.child(SessionOverlay::transition(
                "mission-archiving",
                SessionOverlayKind::Archiving,
            ));
        }
        if group_control {
            let slots = self
                .members()
                .iter()
                .filter_map(|session| self.attached.get(&session.session.id))
                .collect::<Vec<_>>();
            panes = crate::terminal::control::measure_panes(panes, &slots, self.terminal_style(cx));
        }
        if self.secondary && !self.duplicate_dismissed && !group_control {
            panes = panes.child(self.render_duplicate_mission_overlay(cx));
        }
        let surface = div()
            .relative()
            .min_h(px(0.))
            .flex_1()
            .flex()
            .flex_col()
            .child(tabs)
            .child(panes);
        let surface = if group_control {
            crate::terminal::control::cover(
                surface,
                "take-back-mission",
                &control_ids
                    .iter()
                    .filter_map(|id| self.attached.get(id))
                    .collect::<Vec<_>>(),
                crate::terminal::control::GroupKind::MissionBody(WORKSPACE_TABS_HEIGHT),
            )
        } else {
            surface
        };
        surface.into_any_element()
    }

    fn render_mission_feed_surface(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mission_running = self
            .mission_view()
            .as_ref()
            .is_some_and(|mission| mission.status == MissionStatus::Running);
        let can_compose = mission_running
            && !self.archived()
            && !self.secondary
            && self.remote_supports(&["post"]);
        let has_members = !self.mission_composer_roster().is_empty();
        let paused = self.remote_supports(&["resumeMission", "archive"])
            && mission_running
            && has_members
            && !self.any_session_live()
            && self.slot_actions.is_empty()
            && !self.resuming
            && !self.archiving
            && !self.secondary;
        let can_drop = can_compose && !paused && !self.composer.posting && has_members;
        div()
            .debug_selector(|| "MISSION_FEED".into())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if event.keystroke.key != "tab"
                    || modifiers.control
                    || modifiers.platform
                    || modifiers.alt
                    || modifiers.function
                    || this.composer_input.read(cx).is_composing()
                {
                    return;
                }
                cx.stop_propagation();
                if modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                cx.notify();
            }))
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .rounded_b(runner_app::ui::work_card::island_inner_corner_radius(
                window,
            ))
            .bg(theme::bg())
            .child(self.render_mission_feed(cx))
            .children(can_compose.then(|| self.render_mission_composer(window, cx)))
            .children(can_drop.then(|| {
                div()
                    .debug_selector(|| "MISSION_ATTACHMENT_DROP".into())
                    .absolute()
                    .inset_0()
                    .opacity(0.)
                    .flex()
                    .justify_center()
                    .items_center()
                    .drag_over::<gpui::ExternalPaths>(|style, _, window, _| {
                        style
                            .rounded_b(runner_app::ui::work_card::island_inner_corner_radius(
                                window,
                            ))
                            .opacity(1.)
                            .bg(theme::with_alpha(theme::accent(), 0.12))
                            .border_2()
                            .border_color(theme::accent())
                    })
                    .on_drop(cx.listener(Self::drop_attachments))
                    .child(
                        div()
                            .px_5()
                            .py_4()
                            .rounded_lg()
                            .bg(theme::panel())
                            .border_1()
                            .border_color(theme::accent())
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_1()
                            .text_color(theme::text())
                            .child(crate::i18n::text(if self.client.is_remote() {
                                "mission.attach_local"
                            } else {
                                "mission.attach_drop"
                            }))
                            .children((!self.client.is_remote()).then(|| {
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text("mission.attach_review"))
                            })),
                    )
            }))
            .children(paused.then(|| self.render_mission_paused_overlay(cx)))
            .into_any_element()
    }
}

impl MissionWorkspace {
    fn drawer_visible(&self, group_control: bool) -> bool {
        !self.loading
            && self.mission_view().is_some()
            && mission_drawer_available(self.archived(), self.secondary && !group_control)
            && self.layout.drawer.open()
    }

    /// The terminals this workspace draws for `mission`: the member tab a
    /// primary window shows and the open drawer's selected shell.
    pub(crate) fn shown_terminals(&self, mission: &str, cx: &App) -> Vec<String> {
        if !self.active
            || self.loading
            || self.mission_id.as_deref() != Some(mission)
            || self.mission_view().is_none()
            || self.rail_effectively_maximized(cx)
        {
            return Vec::new();
        }
        let mut ids = Vec::new();
        if let MissionTab::Session(id) = &self.active_tab {
            if !self.secondary && self.members().iter().any(|member| member.session.id == *id) {
                ids.push(id.clone());
            }
        }
        let control_ids = self.control_session_ids(cx);
        let group_control = crate::terminal::control::mission_covered(
            control_ids.iter().map(|id| self.attached.get(id)),
        );
        if self.drawer_visible(group_control) {
            ids.extend(self.layout.drawer.active_shell().map(str::to_owned));
        }
        ids
    }
}
