use super::*;

#[derive(Default)]
pub(crate) struct SidebarPreviewState {
    pub(crate) open: bool,
    pub(crate) peeking: bool,
    pub(crate) trigger_hovered: bool,
    pub(crate) dwell: u64,
    pub(crate) dwell_generation: u64,
}

impl SidebarPreviewState {
    pub(crate) fn is_peeking(&self) -> bool {
        self.open || self.peeking
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
    }

    pub(crate) fn dismiss(&mut self) {
        self.open = false;
        self.peeking = false;
    }

    pub(crate) fn on_sidebar_toggled(&mut self, collapsed: bool) {
        self.peeking = false;
        if !collapsed {
            self.open = false;
        }
    }

    pub(crate) fn set_trigger_hovered(&mut self, hovered: bool) {
        self.trigger_hovered = hovered;
        if !hovered {
            self.cancel_dwell();
        }
    }

    pub(crate) fn cancel_dwell(&mut self) {
        self.dwell = 0;
    }

    pub(crate) fn begin_dwell(&mut self) -> Option<u64> {
        if self.dwell != 0 || self.open {
            return None;
        }
        let generation = self.dwell_generation.wrapping_add(1).max(1);
        self.dwell_generation = generation;
        self.dwell = generation;
        Some(generation)
    }

    pub(crate) fn complete_dwell(&mut self, generation: u64, sidebar_collapsed: bool) -> bool {
        if self.dwell != generation {
            return false;
        }
        self.dwell = 0;
        if self.trigger_hovered && sidebar_collapsed {
            self.open = true;
            self.peeking = true;
            true
        } else {
            false
        }
    }
}

impl NativeRoot {
    pub(super) fn render_app_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Option<f32>) {
        let visible = !self.front_page_sidebar_collapsed() || self.sidebar_preview.open;
        let visibility_target = if visible { 1. } else { 0. };
        let (visibility, animating) = self.sidebar_visibility.animate_to(
            visibility_target,
            Instant::now(),
            Duration::from_millis(SIDEBAR_TRANSITION_MS),
        );
        if animating {
            window.request_animation_frame();
        }
        let show_panel = visible || animating;
        let full_width = self.front_page_sidebar_width(cx) * self.settings(cx).app_zoom;
        let width = full_width * visibility;
        if !show_panel {
            return (
                Some(
                    div()
                        .id("app-sidebar")
                        .relative()
                        .w(px(width))
                        .h_full()
                        .flex_none()
                        .overflow_hidden()
                        .into_any_element(),
                ),
                None,
            );
        }
        let preview = self.front_page_sidebar_collapsed() && self.sidebar_preview.is_peeking();
        let content = self.cached_region(
            "sidebar",
            gpui::StyleRefinement::default()
                .w(px(full_width))
                .h_full()
                .flex_none(),
            move |root, window, cx| root.render_sidebar_content(full_width, window, cx),
            cx,
        );
        let mut sidebar = div()
            .id("app-sidebar")
            .relative()
            .w(px(width))
            .h_full()
            .flex_none()
            .overflow_hidden()
            .opacity(visibility)
            .bg(if theme::is_glass() {
                gpui::transparent_black()
            } else {
                theme::sidebar()
            })
            .map(|sidebar| {
                #[cfg(target_os = "linux")]
                let sidebar = crate::platform_ui::round_window_corners(sidebar, window)
                    .rounded_tr(px(0.))
                    .rounded_br(px(0.));
                sidebar
            })
            .map(|element| {
                #[cfg(test)]
                let element = crate::theme_snapshot::record_fill("APP_SIDEBAR", element);
                element
            })
            .child(content);
        let divider = visible.then_some(width);
        if preview {
            sidebar = sidebar
                .bg(theme::chrome())
                .absolute()
                .left_0()
                .top_0()
                .rounded_tr(px(12. * self.settings(cx).app_zoom))
                .rounded_br(px(12. * self.settings(cx).app_zoom))
                .shadow_2xl()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if !*hovered && this.front_page_sidebar_collapsed() {
                        this.sidebar_preview.close();
                        cx.notify();
                    }
                }));
            return (
                Some(deferred(sidebar).with_priority(1).into_any_element()),
                divider,
            );
        }
        (Some(sidebar.into_any_element()), divider)
    }

    pub(super) fn render_sidebar_header(
        &self,
        update: Option<runner_app::updater::UpdateState>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let zoom = self.settings(cx).app_zoom;
        let selection = self.front_page_sidebar().read(cx).sidebar_selection(cx);
        let switcher_open = self.sidebar_switcher.open;
        let update_hint = update
            .filter(|_| self.remote_client.is_local())
            .and_then(|update| self.render_update_hint(&update, window, cx));
        let switcher_tooltip =
            keymap::effective_binding("switch-sidebar-view", &self.settings(cx).keymap_overrides)
                .map_or_else(
                    || crate::i18n::text("ui.switch_view").to_owned(),
                    |combo| {
                        crate::i18n::tf(
                            "format.switch_view",
                            &[("shortcut", keymap::format_combo(&combo))],
                        )
                    },
                );
        let anchor_owner = cx.entity();
        let switcher_button = div()
            .id("sidebar-view-switcher")
            .debug_selector(|| "SIDEBAR_VIEW_SWITCHER".into())
            .tab_index(0)
            .relative()
            .min_w(px(0.))
            .h(px(26. * zoom))
            .px(px(4. * zoom))
            .flex()
            .items_center()
            .gap(px(4. * zoom))
            .rounded_md()
            .border_1()
            .border_color(if switcher_open {
                theme::chrome_selected_border()
            } else {
                gpui::transparent_black()
            })
            .when(switcher_open, |button| button.bg(theme::chrome_selected()))
            .cursor_pointer()
            .hover(|button| {
                button
                    .border_color(theme::chrome_selected_border())
                    .bg(theme::chrome_hover())
            })
            .focus_visible(|button| {
                button
                    .border_color(theme::chrome_selected_border())
                    .bg(theme::chrome_hover())
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_sidebar_switcher(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.toggle_sidebar_switcher(window, cx);
                }
            }))
            .child(
                svg()
                    .path(selection.icon())
                    .flex_none()
                    .size(px(14. * zoom))
                    .text_color(theme::accent()),
            )
            .child(
                div()
                    .when(cfg!(test), |name| {
                        name.debug_selector(|| "SIDEBAR_VIEW_NAME".into())
                    })
                    .min_w(px(0.))
                    .truncate()
                    .text_size(theme::text_title())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(selection.label()),
            )
            .child(
                svg()
                    .path("chevron-down.svg")
                    .flex_none()
                    .size(px(10. * zoom))
                    .text_color(theme::faint()),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, _, cx| {
                        anchor_owner.update(cx, |this, _| {
                            this.sidebar_switcher.anchor = Some(bounds);
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        let switcher = if switcher_open {
            switcher_button.into_any_element()
        } else {
            Tooltip::new(
                "sidebar-view-switcher-tooltip",
                switcher_tooltip,
                switcher_button,
            )
            .shrink()
            .into_any_element()
        };
        let search_button = div()
            .id("sidebar-search")
            .debug_selector(|| "SIDEBAR_SEARCH".into())
            .group("sidebar-search")
            .tab_index(0)
            // A click leaves keyboard focus where it was, so dismissing the palette returns
            // there instead of to this button.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .flex_none()
            .size(px(24. * zoom))
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .text_color(theme::muted())
            .hover(|button| {
                button
                    .border_color(theme::chrome_selected_border())
                    .bg(theme::chrome_hover())
                    .text_color(theme::text())
            })
            .focus_visible(|button| {
                button
                    .border_color(theme::chrome_selected_border())
                    .bg(theme::chrome_hover())
                    .text_color(theme::text())
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.show_command_palette_search(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.show_command_palette_search(window, cx);
                }
            }))
            .child(
                svg()
                    .path("command-search.svg")
                    .size(px(14. * zoom))
                    .text_color(theme::muted())
                    .group_hover("sidebar-search", |icon| icon.text_color(theme::text())),
            );
        let show_new_tab = !self.remote_client.is_active()
            || self
                .front_page_client(cx)
                .supports(&["catalog", "startChat"]);
        let new_tab = show_new_tab.then(|| {
            let launcher_row = self
                .front_page_sidebar()
                .read(cx)
                .launcher_row_scope_for(self, cx);
            let selected = self.launcher_page_visible() && launcher_row.is_none();
            let new_tab_tooltip =
                keymap::effective_binding("new-chat", &self.settings(cx).keymap_overrides)
                    .map_or_else(
                        || crate::i18n::text("ui.new_tab").to_owned(),
                        |combo| {
                            crate::i18n::tf(
                                "format.new_tab_shortcut",
                                &[("shortcut", keymap::format_combo(&combo))],
                            )
                        },
                    );
            let button = div()
                .id("sidebar-new-tab")
                .debug_selector(|| "SIDEBAR_NEW_TAB".into())
                .group("sidebar-new-tab")
                .tab_index(0)
                .flex_none()
                .size(px(24. * zoom))
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .border_1()
                .border_color(if selected {
                    theme::chrome_selected_border()
                } else {
                    gpui::transparent_black()
                })
                .when(selected, |button| button.bg(theme::chrome_selected()))
                .cursor_pointer()
                .hover(|button| {
                    button
                        .border_color(theme::chrome_selected_border())
                        .bg(theme::chrome_hover())
                })
                .focus_visible(|button| {
                    button
                        .border_color(theme::chrome_selected_border())
                        .bg(theme::chrome_hover())
                })
                .map(|button| {
                    #[cfg(test)]
                    let button =
                        crate::theme_snapshot::note_border("SIDEBAR_NEW_TAB_BORDER", button);
                    button
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_new_tab_modal(&NewTab, window, cx);
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        this.open_new_tab_modal(&NewTab, window, cx);
                    }
                }))
                .child(
                    div()
                        .relative()
                        .size(px(14. * zoom))
                        .child(
                            svg()
                                .path("new-tab-box.svg")
                                .size(px(14. * zoom))
                                .text_color(if selected {
                                    theme::text()
                                } else {
                                    theme::muted()
                                })
                                .group_hover("sidebar-new-tab", |icon| {
                                    icon.text_color(theme::text())
                                }),
                        )
                        .child(
                            svg()
                                .path("new-tab-plus.svg")
                                .absolute()
                                .inset_0()
                                .size(px(14. * zoom))
                                .text_color(theme::accent()),
                        ),
                );
            Tooltip::new("sidebar-new-tab-tooltip", new_tab_tooltip, button)
        });
        div()
            .when(cfg!(test), |header| {
                header.debug_selector(|| "SIDEBAR_HEADER".into())
            })
            .flex_none()
            .h(px(30. * zoom))
            // The switcher's border and padding (5 px) put its icon on the section labels' 20 px column.
            .pl(px(15. * zoom))
            .pr(px(6. * zoom))
            .mb(px(8. * zoom))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(2. * zoom))
            .child(
                div()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(2. * zoom))
                    .child(switcher)
                    .children(update_hint),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(2. * zoom))
                    .child(Tooltip::new(
                        "sidebar-search-tooltip",
                        keymap::effective_binding(
                            "command-palette",
                            &self.settings(cx).keymap_overrides,
                        )
                        .map_or_else(
                            || crate::i18n::text("keymap.command-palette.title").to_owned(),
                            |combo| {
                                crate::i18n::tf(
                                    "format.command_palette",
                                    &[("shortcut", (keymap::format_combo(&combo)).to_string())],
                                )
                            },
                        ),
                        search_button,
                    ))
                    .children(new_tab),
            )
    }

    pub(super) fn render_sidebar_content(
        &mut self,
        full_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_sidebar_shortcut_rows(cx);
        let titlebar = self.render_sidebar_titlebar(window, cx);
        let zoom = self.settings(cx).app_zoom;
        if self.front_page_sidebar_collapsed() && !self.sidebar_preview.is_peeking() {
            self.sidebar_switcher.close_without_focus();
            self.sidebar_team_add_menu.close_without_focus();
        }
        let selection = self.front_page_sidebar().read(cx).sidebar_selection(cx);
        let team_kind = TeamSidebarKind::from_selection(selection).filter(|_| {
            !self.remote_client.is_active() || self.front_page_client(cx).supports(&["catalog"])
        });
        let update = crate::surfaces::update_ui::visible_update_state(global_updater(cx).read(cx));
        let header = self.render_sidebar_header(update, window, cx);
        let (snapshot, visible_usage_runtimes, dimmed) = self.sidebar_usage(cx);
        let older_host = self.remote_client.older_host(cx).is_some();
        let show_usage = (older_host || !visible_usage_runtimes.is_empty())
            && !self.front_page_sidebar_collapsed();
        if !show_usage {
            self.usage.close();
        }
        self.remote_client.sync_usage_popover(self.usage.open, cx);
        let anchor_owner = cx.entity();
        let usage = show_usage.then(|| {
            let available = (self.front_page_sidebar_width(cx) - 96.) * zoom;
            let trigger = if older_host {
                sidebar_update_hint_element(available, zoom)
                    .hover(|button| button.bg(theme::chrome_hover()))
            } else {
                sidebar_usage_element(&snapshot, &visible_usage_runtimes, available, zoom)
                    .max_w(px(available))
            };
            let trigger = trigger
                .when(dimmed, |usage| usage.opacity(0.45))
                .occlude()
                .cursor_pointer()
                .when(self.usage.open && !older_host, |button| {
                    button.border_color(theme::muted())
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    let open = this.usage.toggle();
                    this.remote_client.sync_usage_popover(open, cx);
                    if open && this.remote_client.is_local() {
                        this.start_usage_refresh_timer(cx);
                        let core = this.core(cx).clone();
                        let _ = core.usage_refresh(RefreshReason::Open);
                        let _ = this.core(cx).runtime_check_updates(false);
                    }
                    cx.notify();
                }));
            div().relative().flex_none().child(trigger).child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, _, cx| {
                        anchor_owner.update(cx, |this, _| this.usage.anchor = Some(bounds));
                    },
                )
                .absolute()
                .inset_0(),
            )
        });
        let footer = crate::platform_ui::sidebar_section()
            .when(cfg!(test), |footer| {
                footer.debug_selector(|| "SIDEBAR_FOOTER".into())
            })
            .px_3()
            .child(sidebar_divider())
            .child(
                sidebar_footer_contents(
                    usage.map(IntoElement::into_any_element),
                    self.remote_client.render_host_button(cx),
                    self.render_settings_button(cx),
                    zoom,
                )
                .pt_2()
                .child({
                    let owner = cx.entity();
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, _, cx| {
                            owner.update(cx, |this, _| {
                                this.remote_client.ui.footer_left = Some(bounds.left())
                            });
                        },
                    )
                    .absolute()
                    .inset_0()
                }),
            );
        // The content keeps its full width while the wrapper animates, so the
        // transition clips instead of squashing every row; a squashed row
        // shrinks its icons to zero and gpui refuses to paint them (#512).
        let body = match team_kind {
            Some(kind) => self.render_sidebar_team_view(kind, window, cx),
            None => self.front_page_sidebar().into_any_element(),
        };
        let content = div()
            .w(px(full_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .pb_3()
            .children(titlebar)
            .child(header)
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .mb(px(8. * zoom))
                    .child(sidebar_divider()),
            )
            .child(body)
            .child(footer)
            .children(
                (self.usage.open && show_usage)
                    .then(|| {
                        self.usage.anchor.map(|anchor| {
                            let owner = cx.entity();
                            popup_layer(
                                anchor,
                                window,
                                px(340. * zoom),
                                self.render_usage_popover(window, cx),
                                Rc::new(move |_, cx| {
                                    owner.update(cx, |this, cx| {
                                        this.usage.close();
                                        cx.notify();
                                    });
                                }),
                            )
                        })
                    })
                    .flatten(),
            )
            .children(self.render_sidebar_switcher_menu(window, cx))
            .children(self.render_sidebar_team_add_menu(team_kind, window, cx))
            .children(self.render_update_popover(window, cx));
        content.into_any_element()
    }

    pub(super) fn finish_sidebar_resize(&mut self, cx: &mut Context<Self>) {
        if !self.sidebar_resizing {
            return;
        }
        self.sidebar_resizing = false;
        cx.notify();
    }

    /// How far right of the sidebar's edge the border it resizes sits: the
    /// island area's left edge, past the gap, when there are islands.
    pub(crate) fn sidebar_border_offset(&self, cx: &App) -> f32 {
        if self.front_page_has_islands() && !self.front_page_sidebar_collapsed() {
            runner_app::ui::work_card::ISLAND_GAP * self.settings(cx).app_zoom
        } else {
            0.
        }
    }

    pub(crate) fn render_sidebar_resize_handle(&self, divider: f32, cx: &App) -> AnyElement {
        let zoom = self.settings(cx).app_zoom;
        let left = divider + self.sidebar_border_offset(cx) - resize_strip_inset(zoom);
        resize_strip(
            "sidebar-resize",
            ResizeAxis::Columns,
            self.sidebar_resizing,
            runner_app::ui::resize::RESIZE_GRAB,
            zoom,
            None,
            false,
        )
        .id("sidebar-resize")
        .when(cfg!(test), |handle| {
            handle.debug_selector(|| "SIDEBAR_RESIZE_GUTTER".into())
        })
        .map(|handle| {
            #[cfg(any(windows, target_os = "linux"))]
            let handle = handle.occlude();
            handle
        })
        .absolute()
        .top_0()
        .left(px(left))
        .on_drag(
            SidebarResizeDrag,
            |drag: &SidebarResizeDrag, _, _, cx: &mut App| cx.new(|_| drag.clone()),
        )
        .into_any_element()
    }

    pub(super) fn render_sidebar_preview_trigger(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        (self.front_page_sidebar_collapsed() && self.route != AppRoute::Settings).then(|| {
            div()
                .id("sidebar-preview-trigger")
                .absolute()
                .left_0()
                .top_0()
                .w(px(16. * self.settings(cx).app_zoom))
                .h_full()
                .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                    this.sidebar_preview.set_trigger_hovered(*hovered);
                }))
                .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                    // A drag that reaches the edge, such as a text selection,
                    // must not open the preview.
                    if event.pressed_button.is_some() {
                        this.sidebar_preview.cancel_dwell();
                    } else {
                        this.arm_sidebar_preview_dwell(cx);
                    }
                }))
                .into_any_element()
        })
    }

    pub(super) fn arm_sidebar_preview_dwell(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.sidebar_preview.begin_dwell() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SIDEBAR_PREVIEW_DWELL_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                let collapsed = this.front_page_sidebar_collapsed();
                if this.sidebar_preview.complete_dwell(generation, collapsed) {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SidebarFooterControl {
    Host,
    Settings,
}

impl SidebarFooterControl {
    pub(crate) fn render(self, zoom: f32, color: gpui::Hsla) -> Div {
        let (icon, size) = match self {
            Self::Host => ("monitor.svg", 14.),
            Self::Settings => ("settings.svg", 16.),
        };
        div()
            .flex_none()
            .size(px(28. * zoom))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .child(svg().path(icon).size(px(size * zoom)).text_color(color))
    }
}

pub(crate) fn sidebar_footer_contents(
    usage: Option<AnyElement>,
    host: AnyElement,
    settings: AnyElement,
    zoom: f32,
) -> Div {
    div()
        .when(cfg!(test), |row| {
            row.debug_selector(|| "SIDEBAR_FOOTER_ROW".into())
        })
        .w_full()
        .flex()
        .items_center()
        .relative()
        .children(usage)
        .child(div().flex_1())
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4. * zoom))
                .child(host)
                .child(settings),
        )
}

pub(crate) fn sidebar_divider() -> Div {
    div()
        .w_full()
        .h(px(1.))
        .flex()
        .children([90., 270.].map(|angle| {
            div().flex_1().h_full().bg(linear_gradient(
                angle,
                linear_color_stop(alpha(theme::chrome_selected_border(), 0.), 0.),
                linear_color_stop(theme::chrome_selected_border(), 1.),
            ))
        }))
}
