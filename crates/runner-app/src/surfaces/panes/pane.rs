use super::*;

/// The title trigger's padding, gap and chevron beside its text.
const TITLE_TRIGGER_CHROME: f32 = 28.;

impl NativeRoot {
    pub(crate) fn render_pane(
        &mut self,
        leaf: &PaneLeaf,
        layout: &PaneLayout,
        allow_resize: bool,
        incoming_target_size: Option<Size<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if leaf.files_app().is_some() {
            return self.render_peer_files_pane(
                leaf,
                layout,
                allow_resize,
                incoming_target_size,
                window,
                cx,
            );
        }
        #[cfg(test)]
        crate::render_counts::count_render(&format!("pane:{}", leaf.id), cx);
        let focused = layout.focused_pane_id == leaf.id;
        let grouped = layout.root.leaves().len() > 1;
        let maximized = self.panes.is_pane_maximized(layout, &leaf.id);
        let pane_id = leaf.id.clone();
        if self.remote_client.is_local() {
            let status = leaf
                .session_id
                .as_ref()
                .and_then(|id| self.app_store.read(cx).session_statuses.get(id));
            if self.panes.rendered_statuses.get(&pane_id) != status {
                if let Some(status) = status {
                    self.panes
                        .rendered_statuses
                        .insert(pane_id.clone(), status.clone());
                } else {
                    self.panes.rendered_statuses.remove(&pane_id);
                }
            }
        }
        let pane_id_for_focus = pane_id.clone();
        let entry = leaf
            .session_id
            .as_deref()
            .and_then(|session_id| self.front_page_session(session_id, cx));
        let secondary = entry
            .as_ref()
            .map(|entry| self.cached_chat_secondary_state(&entry.session_id));
        let pane_session_for_focus = entry.as_ref().map(|entry| entry.session_id.clone());
        let close_root = cx.entity();
        let header = {
            let split_menu = self
                .front_page_client(cx)
                .supports(if self.active_tab_is_terminal(cx) {
                    &["layout", "startShell"]
                } else {
                    &["layout"]
                })
                .then(|| self.split_menu(SplitMenuSurface::Pane, &layout.id, &pane_id, window, cx));
            let close_pane_id = pane_id.clone();
            let close_behavior =
                pane_close_behavior(entry.as_ref().map(|entry| entry.identity.runtime.as_str()));
            let close_session_id = entry.as_ref().map(|entry| entry.session_id.clone());
            let rename_input = entry
                .as_ref()
                .and_then(|entry| self.panes.rename_input_for(&entry.session_id));
            let mark_icon = pane_identity_icon(entry.as_ref().map(|entry| &entry.identity));
            let mark_live = entry
                .as_ref()
                .is_some_and(|entry| entry.status == SessionStatus::Running);
            let mark_label = entry
                .as_ref()
                .map(|entry| entry.label(self.attached_title(&entry.session_id, cx).as_deref()))
                .unwrap_or_else(|| crate::i18n::text("launcher.new").into());
            let drag_pane = pane_id.clone();
            let drag_session = entry.as_ref().map(|entry| entry.session_id.clone());
            let grip = grouped.then(|| {
                div()
                    .id(SharedString::from(format!("pane-grip-{pane_id}")))
                    .debug_selector({
                        let pane_id = pane_id.clone();
                        move || format!("PANE_DRAG_GRIP:{pane_id}")
                    })
                    .flex_none()
                    .mr(rems(4. / 16.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if let Some(session_id) = drag_session.as_deref() {
                                this.focus_terminal(&drag_pane, session_id, window, cx);
                            } else {
                                this.focus_pane(&drag_pane, cx);
                                this.focus_visible_launcher_if_idle(window, cx);
                            }
                        }),
                    )
                    .child(
                        svg()
                            .path("grip-vertical.svg")
                            .size(rems(14. / 16.))
                            .text_color(theme::faint())
                            .group_hover("pane-header", |grip| grip.text_color(theme::muted()))
                            .hover(|grip| grip.text_color(theme::text())),
                    )
                    .when(
                        self.front_page_client(cx).supports(&["layout"])
                            && !self.remote_tab_layout_locked(&layout.id, cx),
                        |grip| {
                            grip.cursor(CursorStyle::OpenHand).on_drag(
                                PaneDrag {
                                    tab_id: layout.id.clone(),
                                    pane_id: pane_id.clone(),
                                    label: mark_label,
                                    icon: mark_icon.clone(),
                                    live: mark_live,
                                },
                                |drag: &PaneDrag, _, _, cx: &mut App| cx.new(|_| drag.clone()),
                            )
                        },
                    )
                    .when(self.remote_tab_layout_locked(&layout.id, cx), |grip| {
                        let locked_pane = pane_id.clone();
                        grip.when(cfg!(test), |el| {
                            el.debug_selector(move || {
                                format!("PANE_DRAG_GRIP_LOCKED:{locked_pane}")
                            })
                        })
                        .opacity(0.4)
                        .tooltip(|_, cx| {
                            runner_app::ui::tooltip::tooltip_view(
                                crate::i18n::t("ui.remote_mixed_tab_layout_locked"),
                                cx,
                            )
                        })
                    })
            });
            let mark = div()
                .id(SharedString::from(format!("pane-mark-{pane_id}")))
                .debug_selector({
                    let pane_id = pane_id.clone();
                    move || format!("PANE_RUNTIME_MARK:{pane_id}")
                })
                .flex_none()
                .child(mark_icon.render(
                    rems(15. / 16.),
                    mark_icon.color(
                        if entry.is_some() && focused {
                            theme::accent()
                        } else {
                            theme::faint()
                        },
                        mark_live,
                    ),
                    mark_live,
                ));
            let (identity, lifecycle_control) = if let Some(entry) = entry.as_ref() {
                let session_id = entry.session_id.clone();
                let live = self.attached_title(&session_id, cx);
                let label = entry.label(live.as_deref());
                let label = if self.all_hosts_mode {
                    self.remote_client
                        .active_host_name()
                        .map(|host| format!("{host} · {label}"))
                        .unwrap_or(label)
                } else {
                    label
                };
                let shell = entry.identity.runtime == "shell";
                let status = self
                    .front_page_status(&entry.session_id, cx)
                    .filter(|_| !shell)
                    .map(|mut status| {
                        if let Some(kind) = self
                            .remote_client
                            .is_local()
                            .then(|| self.chat_lifecycle.transition_kind(&entry.session_id))
                            .flatten()
                        {
                            status.kind = if kind == TransitionKind::Resuming {
                                runner_app::ui::agent_status::StatusKind::Resuming
                            } else {
                                runner_app::ui::agent_status::StatusKind::Starting
                            };
                            status.estimated = false;
                        }
                        status
                    });
                let renaming = rename_input.is_some();
                let name = if let Some(input) = rename_input {
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .child(input)
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            match pane_rename_key(&event.keystroke.key) {
                                Some(PaneRenameKey::Submit) => {
                                    cx.stop_propagation();
                                    this.submit_pane_rename(window, cx);
                                }
                                Some(PaneRenameKey::Cancel) => {
                                    cx.stop_propagation();
                                    this.cancel_pane_rename(window, cx);
                                }
                                None => {}
                            }
                        }))
                        .into_any_element()
                } else {
                    let title_color = if entry.status != SessionStatus::Running {
                        theme::faint()
                    } else if focused {
                        theme::text()
                    } else {
                        theme::muted()
                    };
                    let title_selector = {
                        let label = label.clone();
                        move || format!("PANE_TITLE:{label}")
                    };
                    let disabled = self.session_lifecycle_disabled(&entry.session_id, cx)
                        || secondary.as_ref().is_some_and(|state| state.secondary);
                    match self.pane_title_menu(
                        entry,
                        &layout.id,
                        label.clone().into(),
                        title_color,
                        disabled,
                        cx,
                    ) {
                        Some(menu) => div()
                            .id(SharedString::from(format!("pane-name-{session_id}")))
                            .debug_selector(title_selector)
                            .w_full()
                            .min_w(px(0.))
                            .flex()
                            .child(menu)
                            .into_any_element(),
                        None => div()
                            .id(SharedString::from(format!("pane-name-{session_id}")))
                            .debug_selector(title_selector)
                            .w_full()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(theme::text_ui())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(title_color)
                            .child(label.clone())
                            .into_any_element(),
                    }
                };
                let account = entry
                    .local
                    .as_ref()
                    .and_then(|entry| self.claude_account_details(entry, cx))
                    .map(|(name, _, _)| name);
                let dirty_chip = self
                    .session_pane_dirty_chip(layout, &pane_id, window, cx)
                    .map(|(count, _)| {
                        let tooltip_base = crate::i18n::tf(
                            "format.open_changes_uncommitted",
                            &[("count", count.to_string())],
                        );
                        let tooltip = keymap::effective_binding(
                            "show-changes",
                            &self.settings(cx).keymap_overrides,
                        )
                        .map_or_else(
                            || tooltip_base.clone(),
                            |combo| format!("{tooltip_base} · {}", keymap::format_combo(&combo)),
                        );
                        let full_label = crate::i18n::tf(
                            "format.dirty_chip_changed",
                            &[("count", count.to_string())],
                        );
                        let compact_label = count.to_string();
                        (count, full_label, compact_label, tooltip)
                    });
                let chip_root = cx.entity();
                let chip_tab_id = layout.id.clone();
                let chip_pane_id = pane_id.clone();
                let lifecycle = status
                    .as_ref()
                    .and_then(|status| {
                        pane_lifecycle_action(
                            &entry.identity.runtime,
                            entry.status == SessionStatus::Running,
                            status.kind,
                            self.session_lifecycle_disabled(&entry.session_id, cx),
                            secondary.as_ref().is_some_and(|state| state.secondary),
                        )
                    })
                    .filter(|action| {
                        self.front_page_client(cx).supports(&[match action {
                            SessionControlKind::Stop => "stop",
                            _ => "resume",
                        }])
                    })
                    .map(|action| {
                        (
                            action,
                            start_action_shortcut(
                                if action == SessionControlKind::Stop {
                                    "stop-session"
                                } else {
                                    "resume-session"
                                },
                                &self.settings(cx).keymap_overrides,
                            ),
                        )
                    });
                let lifecycle_control = lifecycle.map(|(action, shortcut)| {
                    let target = pane_id.clone();
                    let target_session = entry.session_id.clone();
                    let root = cx.entity();
                    runner_app::ui::agent_status::pane_lifecycle_control(
                        SharedString::from(format!("lifecycle-{pane_id}")),
                        action,
                        shortcut,
                        move |window, cx| {
                            root.update(cx, |this, cx| {
                                this.focus_pane(&target, cx);
                                this.activate_primary_pane_action(&target_session, window, cx);
                            });
                        },
                        window,
                        cx,
                    )
                });
                let lifecycle_control = status.is_some().then(|| {
                    let divider = header::action_divider()
                        .debug_selector(|| "PANE_LIFECYCLE_DIVIDER".into())
                        .when(lifecycle_control.is_none(), |divider| divider.invisible());
                    div()
                        .flex_none()
                        .ml_2()
                        .flex()
                        .items_center()
                        .child(runner_app::ui::agent_status::pane_lifecycle_slot(
                            lifecycle_control,
                        ))
                        .child(divider)
                });
                let target = pane_id.clone();
                let identity = gpui::container_query(move |size, window, cx| {
                    let zoom = f32::from(window.rem_size()) / 16.;
                    let text_width = |text: &str, font_size: f32, weight| {
                        let mut style = window.text_style();
                        style.font_weight = weight;
                        f32::from(
                            window
                                .text_system()
                                .shape_line(
                                    text.to_owned().into(),
                                    px(font_size * zoom),
                                    &[style.to_run(text.len())],
                                    None,
                                )
                                .width
                                .ceil(),
                        )
                    };
                    let name_preferred =
                        text_width(&label, 12., FontWeight::MEDIUM) + TITLE_TRIGGER_CHROME * zoom;
                    let name_preferred = if renaming {
                        name_preferred.max(144. * zoom)
                    } else {
                        name_preferred
                    };
                    let account_preferred = account.as_ref().map_or(0., |account| {
                        text_width(&format!("· {account}"), 11., FontWeight::NORMAL)
                            .min(160. * zoom)
                    });
                    // Chip chrome: 6 px left + 11 px icon + 4 px gap + text + 6 px right + 2 px border = 29 px.
                    let chip_full_width = dirty_chip.as_ref().map_or(0., |(_, full, _, _)| {
                        text_width(full, 11., FontWeight::MEDIUM) + 29. * zoom
                    });
                    let chip_compact_width =
                        dirty_chip.as_ref().map_or(0., |(_, _, compact, _)| {
                            text_width(compact, 11., FontWeight::MEDIUM) + 29. * zoom
                        });
                    let fixed = (15.
                        + if grouped { 18. } else { 0. }
                        + 8.
                        + if status.is_some() { 8. } else { 0. })
                        * zoom;
                    let budget = (f32::from(size.width) - fixed - 1.).max(0.);
                    let label_width = status
                        .as_ref()
                        .map_or(0., |status| status.island_label_width(window));
                    let min_name = name_preferred.min((28. + TITLE_TRIGGER_CHROME) * zoom);
                    let label_visible = status.is_some() && budget >= min_name + label_width;
                    let detail_visible = label_visible
                        && status
                            .as_ref()
                            .is_some_and(|status| status.has_island_detail())
                        && budget
                            >= name_preferred
                                + account_preferred
                                + if dirty_chip.is_some() {
                                    chip_full_width + 6. * zoom
                                } else {
                                    0.
                                }
                                + 180. * zoom;
                    let status_width = if detail_visible {
                        180. * zoom
                    } else if label_visible {
                        label_width
                    } else if status.is_some() {
                        12. * zoom
                    } else {
                        0.
                    };
                    let remaining_after_min = (budget - status_width - min_name).max(0.);
                    // Share the responsive detail budget between dirty chip and account chip:
                    // full chip -> compact chip -> drop before sacrificing title or controls.
                    let chip_mode = if dirty_chip.is_some() && !renaming {
                        if remaining_after_min >= chip_full_width + 6. * zoom {
                            Some(true)
                        } else if remaining_after_min >= chip_compact_width + 6. * zoom {
                            Some(false)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let chip_reserved = match chip_mode {
                        Some(true) => chip_full_width + 6. * zoom,
                        Some(false) => chip_compact_width + 6. * zoom,
                        None => 0.,
                    };
                    let account_visible = account.is_some()
                        && !renaming
                        && (remaining_after_min - chip_reserved) >= 32. * zoom;
                    let account_width = if account_visible {
                        account_preferred
                            .min((remaining_after_min - chip_reserved - 8. * zoom).max(16. * zoom))
                    } else {
                        0.
                    };
                    let account_reserved = if account_visible {
                        account_width + 8. * zoom
                    } else {
                        0.
                    };
                    let name_width = name_preferred
                        .min((budget - status_width - chip_reserved - account_reserved).max(0.));
                    let dirty_chip_el = dirty_chip.as_ref().zip(chip_mode).map(
                        |((_, full, compact, tooltip), show_full)| {
                            let text = if show_full {
                                full.clone()
                            } else {
                                compact.clone()
                            };
                            let tooltip = tooltip.clone();
                            let root = chip_root.clone();
                            let tab_id = chip_tab_id.clone();
                            let pane_id = chip_pane_id.clone();
                            let selector_pane = pane_id.clone();
                            let text_selector_pane = pane_id.clone();
                            let text_for_selector = text.clone();
                            let tip_selector_pane = pane_id.clone();
                            let tip_for_selector = tooltip.clone();
                            div()
                                .id(SharedString::from(format!("pane-dirty-chip-{pane_id}")))
                                .debug_selector(move || format!("PANE_DIRTY_CHIP:{selector_pane}"))
                                .when(cfg!(test), move |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .size(px(0.))
                                            .debug_selector(move || {
                                                format!(
                                                    "PANE_DIRTY_CHIP_TEXT:{text_selector_pane}:{text_for_selector}"
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .size(px(0.))
                                            .debug_selector(move || {
                                                format!(
                                                    "PANE_DIRTY_CHIP_TIP:{tip_selector_pane}:{tip_for_selector}"
                                                )
                                            }),
                                    )
                                })
                                .flex_none()
                                .ml(rems(6. / 16.))
                                .h(rems(20. / 16.))
                                .px(rems(6. / 16.))
                                .flex()
                                .items_center()
                                .gap(rems(4. / 16.))
                                .rounded(rems(5. / 16.))
                                .bg(theme::with_alpha(theme::warning(), 0.14))
                                .border_1()
                                .border_color(theme::with_alpha(theme::warning(), 0.35))
                                .cursor_pointer()
                                .hover(|chip| chip.bg(theme::with_alpha(theme::warning(), 0.22)))
                                .tooltip(move |_, cx| {
                                    runner_app::ui::tooltip::tooltip_view(tooltip.clone(), cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let tab_id = tab_id.clone();
                                    let pane_id = pane_id.clone();
                                    root.update(cx, |this, cx| {
                                        this.open_peer_files(
                                            PeerFilesOrigin::TabPane {
                                                tab_id,
                                                source_pane_id: pane_id,
                                                from_click: true,
                                            },
                                            PeerFilesIntent::ShowChanges {
                                                force_uncommitted: true,
                                            },
                                            window,
                                            cx,
                                        );
                                    });
                                })
                                .child(
                                    svg()
                                        .path("git-compare.svg")
                                        .size(rems(11. / 16.))
                                        .flex_none()
                                        .text_color(theme::warning()),
                                )
                                .child(
                                    div()
                                        .text_size(rems(11. / 16.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::warning())
                                        .child(text),
                                )
                        },
                    );
                    div()
                        .debug_selector(|| "ISLAND_HEADER_IDENTITY".into())
                        .size_full()
                        .min_w(px(0.))
                        .flex()
                        .items_center()
                        .children(grip)
                        .child(mark)
                        .child(
                            div()
                                .ml_2()
                                .flex_none()
                                .w(px(name_width))
                                .overflow_hidden()
                                .child(name),
                        )
                        .children(dirty_chip_el)
                        .children(account.filter(|_| account_visible).map(|account| {
                            account_chip(account)
                                .ml_2()
                                .min_w(px(0.))
                                .w(px(account_width))
                        }))
                        .child(div().flex_1().min_w(px(0.)))
                        .children(status.map(|status| {
                            runner_app::ui::agent_status::pane_status(
                                status,
                                (label_visible, detail_visible),
                                SharedString::from(format!("status-{target}")),
                                window,
                                cx,
                            )
                        }))
                })
                .flex_1()
                .min_w(px(0.))
                .into_any_element();
                (identity, lifecycle_control)
            } else {
                (
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .items_center()
                        .children(grip)
                        .child(mark)
                        .child(
                            div()
                                .ml_2()
                                .text_size(theme::text_ui())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::faint())
                                .child(crate::i18n::text("launcher.new")),
                        )
                        .into_any_element(),
                    None,
                )
            };
            div()
                .flex_none()
                .h(rems(PANE_HEADER_HEIGHT / 16.))
                .pl(rems(if grouped { 8. } else { 14. } / 16.))
                .pr(rems(8. / 16.))
                .group("pane-header")
                .flex()
                .items_center()
                .map(|element| {
                    #[cfg(test)]
                    let element = crate::theme_snapshot::record_fill("PANE_IDENTITY_LINE", element);
                    element.debug_selector({
                        let id = leaf.session_id.clone().unwrap_or_else(|| pane_id.clone());
                        move || format!("PANE_HEADER:{id}")
                    })
                })
                .when(
                    (maximized || layout.root.leaves()[0].id == pane_id)
                        && self.front_page_sidebar_collapsed()
                        && cfg!(target_os = "macos"),
                    |header| {
                        header
                            .pl(px(self.workspace_titlebar_padding(window, cx)))
                            .children(self.render_collapsed_titlebar_spacer())
                    },
                )
                .child(identity)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .when(grouped && !focused, |controls| {
                            controls
                                .opacity(UNFOCUSED_HEADER_ACTIONS_OPACITY)
                                .group_hover("pane-header", |controls| controls.opacity(1.))
                        })
                        .children(lifecycle_control)
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_1()
                                .when(cfg!(test), |actions| {
                                    actions.debug_selector(|| "PANE_HEADER_ACTIONS".into())
                                })
                                .children(split_menu)
                                .children(grouped.then(|| {
                                    let root = cx.entity();
                                    let target = pane_id.clone();
                                    let label = crate::i18n::text(if maximized {
                                        "ui.restore_split"
                                    } else {
                                        "ui.maximize_pane"
                                    });
                                    let tooltip = keymap::effective_binding(
                                        "toggle-maximize-pane",
                                        &self.settings(cx).keymap_overrides,
                                    )
                                    .map_or_else(
                                        || label.to_owned(),
                                        |combo| {
                                            format!("{label} · {}", keymap::format_combo(&combo))
                                        },
                                    );
                                    div()
                                        .flex_none()
                                        .debug_selector({
                                            let pane_id = pane_id.clone();
                                            move || format!("PANE_MAXIMIZE:{pane_id}")
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .child(
                                            IconButton::new(
                                                SharedString::from(format!(
                                                    "maximize-pane-{pane_id}"
                                                )),
                                                if maximized {
                                                    "minimize-2.svg"
                                                } else {
                                                    "maximize-2.svg"
                                                },
                                            )
                                            .size(IconButtonSize::Sm)
                                            .when(maximized, |button| {
                                                button.variant(ButtonVariant::Secondary)
                                            })
                                            .tooltip(tooltip)
                                            .on_press(move |window, cx| {
                                                root.update(cx, |this, cx| {
                                                    this.toggle_maximize_pane(&target, window, cx)
                                                });
                                            }),
                                        )
                                }))
                                .children(
                                    self.front_page_client(cx)
                                        .supports(match close_behavior {
                                            PaneCloseBehavior::CloseTerminal => {
                                                &["close", "layout"]
                                            }
                                            PaneCloseBehavior::ArchiveChat => {
                                                &["archive", "layout"]
                                            }
                                            PaneCloseBehavior::LayoutOnly => &["layout"],
                                        })
                                        .then(|| {
                                            let selector_pane_id = close_pane_id.clone();
                                            div()
                                                .debug_selector(move || {
                                                    format!("PANE_CLOSE:{selector_pane_id}")
                                                })
                                                .flex_none()
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .child(
                                                    IconButton::new(
                                                        SharedString::from(format!(
                                                            "close-pane-{close_pane_id}"
                                                        )),
                                                        "close.svg",
                                                    )
                                                    .size(IconButtonSize::Sm)
                                                    .tooltip(crate::i18n::text("ui.close_pane"))
                                                    .on_press(move |window, cx| {
                                                        let pane_id = close_pane_id.clone();
                                                        let session_id = close_session_id.clone();
                                                        close_root.update(cx, |this, cx| {
                                                            if this.tab_close_guarded() {
                                                                return;
                                                            }
                                                            match (close_behavior, session_id) {
                                                                (
                                                                    PaneCloseBehavior::CloseTerminal,
                                                                    Some(session_id),
                                                                ) => {
                                                                    this.request_close_terminal_pane(
                                                                        &pane_id,
                                                                        &session_id,
                                                                        window,
                                                                        cx,
                                                                    );
                                                                }
                                                                (
                                                                    PaneCloseBehavior::ArchiveChat,
                                                                    Some(session_id),
                                                                ) => {
                                                                    this.request_close_chat_pane(
                                                                        &pane_id,
                                                                        &session_id,
                                                                        window,
                                                                        cx,
                                                                    );
                                                                }
                                                                (
                                                                    PaneCloseBehavior::LayoutOnly,
                                                                    _,
                                                                ) => {
                                                                    this.close_pane(
                                                                        &pane_id, window, cx,
                                                                    );
                                                                }
                                                                (
                                                                    PaneCloseBehavior::CloseTerminal
                                                                    | PaneCloseBehavior::ArchiveChat,
                                                                    None,
                                                                ) => {}
                                                            }
                                                        });
                                                    }),
                                                )
                                        }),
                                ),
                        ),
                )
        };

        let header = self.render_titlebar_drag_area("island-header-drag", header, cx);
        let tab_control_bar = self.tab_control_bar_spec(layout, cx);
        let is_session_pane = !start_surface_visible(Some(layout)) && entry.is_some();
        let pane_passive = tab_control_bar.is_some()
            && entry
                .as_ref()
                .is_some_and(|entry| entry.status == SessionStatus::Running);
        let single_pane_control_bar = (!grouped && pane_passive)
            .then(|| {
                let session_id = entry.as_ref()?.session_id.clone();
                let (kind, focus_label) = tab_control_bar.clone()?;
                let meta = if self.remote_client.is_active() {
                    self.remote_client.single_pane_control_meta(&session_id, cx)
                } else {
                    self.attached
                        .get(&session_id)
                        .map(|chat| crate::terminal::control::single_pane_meta(chat, cx))
                };
                let is_offline = matches!(
                    kind,
                    crate::terminal::control::ControlBarKind::Offline { .. }
                );
                let take_root = cx.entity();
                let on_take = (!is_offline).then(|| {
                    Rc::new(move |window: &mut Window, cx: &mut App| {
                        take_root.update(cx, |this, cx| this.take_control_active_tab(window, cx));
                    }) as runner_app::ui::PressHandler
                });
                let on_focus = focus_label.map(|label| {
                    Rc::new(move |_: &mut Window, cx: &mut App| {
                        focus_other_window(&label, cx);
                    }) as runner_app::ui::PressHandler
                });
                Some(
                    crate::terminal::control::ControlBar::new(
                        format!("pane-control-bar-{session_id}"),
                        kind,
                        crate::terminal::control::ControlBarPlacement::Attached,
                    )
                    .meta(meta)
                    .on_take_control(on_take)
                    .on_focus_window(on_focus)
                    .into_any_element(),
                )
            })
            .flatten();
        let session_terminal_style = is_session_pane.then(|| self.terminal_style(cx));
        let pane_bg = session_terminal_style
            .as_ref()
            .map_or_else(theme::bg, |style| {
                pane_island_background(true, &style.palette, theme::active_variant())
            });
        let body: AnyElement = if start_surface_visible(Some(layout)) {
            self.render_launcher(Some(PaneKey::new(&layout.id, &pane_id)), true, window, cx)
                .into_any_element()
        } else if let Some(entry) = entry.as_ref() {
            let session_id = entry.session_id.clone();
            let secondary_state = secondary.clone().unwrap_or_default();
            let fork_materializing = self.remote_client.is_local()
                && self.chat_lifecycle.is_fork_materializing(&session_id);
            let transition = if fork_materializing {
                Some(TransitionKind::Starting)
            } else if self.remote_client.is_local() {
                self.chat_lifecycle.transition_kind(&session_id)
            } else {
                None
            };
            let overlay = resolve_pane_overlay(
                self.sidebar_archiving_session(&session_id, cx),
                transition,
                entry.status,
                entry.resumable,
                self.remote_client
                    .is_local()
                    .then(|| self.chat_lifecycle.exit_code(&session_id))
                    .flatten(),
            );
            let interactive = !pane_passive && self.cached_session_is_interactive(&session_id, cx);
            let scrollable = self.route == AppRoute::Chat
                && transition.is_none()
                && !self.sidebar_archiving_session(&session_id, cx);
            let terminal_style = session_terminal_style.expect("session pane has terminal style");
            let terminal_background =
                crate::terminal::element::to_hsla(terminal_style.palette.background, 1.);
            let inner_radius = runner_app::ui::work_card::island_inner_corner_radius(window);
            let mut find_bar = None;
            let terminal_surface = if self.remote_client.is_active() {
                self.remote_client.render_remote_terminal_content(
                    &session_id,
                    allow_resize && !secondary_state.secondary,
                    pane_passive,
                    grouped && pane_passive,
                    secondary_state.secondary,
                    window,
                    cx,
                )
            } else if let Some(chat) = self.attached.get(&session_id) {
                let terminal = Arc::clone(&chat.terminal);
                let terminal_interaction = chat.terminal_interaction.clone();
                let terminal_scrollbar = chat.terminal_scrollbar.clone();
                let terminal_input = chat.terminal_input.clone();
                let terminal_focus = chat.terminal_focus.clone();
                let terminal_find = chat.terminal_find.clone();
                let resize_owner = allow_resize
                    && scrollable
                    && !pane_passive
                    && !secondary_state.secondary
                    && layout.is_resize_owner(&pane_id, &session_id);
                let key_session_id = session_id.clone();
                let copy_session_id = session_id.clone();
                let copy_keep_session_id = session_id.clone();
                let paste_session_id = session_id.clone();
                let drop_session_id = session_id.clone();
                let drop_pane_id = pane_id.clone();
                let surface = TerminalSurface {
                    terminal,
                    interaction: terminal_interaction,
                    input: terminal_input,
                    focus: terminal_focus,
                    scrollbar: terminal_scrollbar,
                    style: terminal_style,
                    interactive,
                    resize_owner,
                    scrollable,
                    passive_framing: pane_passive,
                    show_margin_tag: grouped && pane_passive,
                    find: Some(terminal_find.clone()),
                    file_links: Some(self.file_link_route(&session_id, cx)),
                };
                let surface = surface
                    .render(window)
                    .id(SharedString::from(format!("terminal-{session_id}")))
                    .opacity(match overlay {
                        PaneOverlayState::Starting | PaneOverlayState::Resuming => 0.,
                        PaneOverlayState::Ended { .. } => 0.45,
                        PaneOverlayState::Archiving | PaneOverlayState::None => 1.,
                    })
                    .on_action(cx.listener(move |this, action: &Copy, window, cx| {
                        this.on_terminal_copy(&copy_session_id, action, window, cx);
                    }))
                    .on_action(cx.listener(move |this, _: &CopyKeepSelection, window, cx| {
                        this.on_terminal_copy_preserving_selection(
                            &copy_keep_session_id,
                            window,
                            cx,
                        );
                    }))
                    .when(interactive || pane_passive, |surface| {
                        surface.on_key_down(cx.listener(move |this, event, window, cx| {
                            this.on_key_down(&key_session_id, event, window, cx);
                        }))
                    })
                    .when(interactive, |surface| {
                        surface
                            .on_action(cx.listener(move |this, action, window, cx| {
                                this.on_paste(&paste_session_id, action, window, cx);
                            }))
                            .child(runner_app::ui::file_drop_target(
                                &session_id,
                                cx.listener(move |this, paths, window, cx| {
                                    this.on_file_drop(
                                        Some(&drop_pane_id),
                                        &drop_session_id,
                                        paths,
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                    });
                find_bar = Some(crate::terminal::find::find_bar(&terminal_find));
                surface.into_any_element()
            } else {
                div()
                    .absolute()
                    .inset_0()
                    .rounded_b(inner_radius)
                    .bg(terminal_background)
                    .text_size(theme::text_ui())
                    .text_color(theme::faint())
                    .when(matches!(overlay, PaneOverlayState::None), |surface| {
                        surface
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(crate::i18n::text("ui.attaching_terminal"))
                    })
                    .into_any_element()
            };
            let overlay_element = {
                match overlay {
                    PaneOverlayState::Archiving
                        if split_tab_archiving(layout, |session_id| {
                            self.sidebar_archiving_session(session_id, cx)
                        }) =>
                    {
                        None
                    }
                    PaneOverlayState::Archiving => Some(
                        SessionOverlay::transition(
                            format!("archiving-{session_id}"),
                            SessionOverlayKind::Archiving,
                        )
                        .into_any_element(),
                    ),
                    PaneOverlayState::Resuming => Some(
                        if Runtime::parse(&entry.identity.runtime).is_some_and(Runtime::is_shell) {
                            SessionOverlay::transition(
                                format!("resuming-{session_id}"),
                                SessionOverlayKind::Resuming,
                            )
                            .label(crate::i18n::text("ui.starting_terminal"))
                            .into_any_element()
                        } else if let runner_core::wsl_paths::ExecutionTarget::Wsl2 {
                            distro, ..
                        } = &entry.execution_target
                        {
                            SessionOverlay::transition(
                                format!("resuming-{session_id}"),
                                SessionOverlayKind::Resuming,
                            )
                            .label(crate::i18n::tf(
                                "wsl.starting_distro",
                                &[("distro", distro.clone())],
                            ))
                            .into_any_element()
                        } else {
                            SessionOverlay::transition(
                                format!("resuming-{session_id}"),
                                SessionOverlayKind::Resuming,
                            )
                            .into_any_element()
                        },
                    ),
                    PaneOverlayState::Starting => {
                        let overlay = SessionOverlay::transition(
                            format!("starting-{session_id}"),
                            SessionOverlayKind::Starting,
                        );
                        Some(
                            if let runner_core::wsl_paths::ExecutionTarget::Wsl2 {
                                distro, ..
                            } = &entry.execution_target
                            {
                                overlay
                                    .label(crate::i18n::tf(
                                        "wsl.starting_distro",
                                        &[("distro", distro.clone())],
                                    ))
                                    .into_any_element()
                            } else {
                                match starting_overlay_label(
                                    &entry.identity.runtime,
                                    fork_materializing,
                                ) {
                                    Some(label) => overlay.label(label).into_any_element(),
                                    None => overlay.into_any_element(),
                                }
                            },
                        )
                    }
                    PaneOverlayState::Ended {
                        status,
                        resumable,
                        exit_code,
                    } => {
                        if Runtime::parse(&entry.identity.runtime).is_some_and(Runtime::is_shell) {
                            None
                        } else {
                            match Runtime::parse(&entry.identity.runtime).and_then(|runtime| {
                                self.agent_recovery_overlay(
                                    &pane_id,
                                    &session_id,
                                    runtime,
                                    &entry.execution_target,
                                    cx.weak_entity(),
                                    cx,
                                )
                            }) {
                                Some(overlay) => Some(overlay.into_any_element()),
                                _ => {
                                    let resume_root = cx.entity();
                                    let archive_root = resume_root.clone();
                                    let resume_id = session_id.clone();
                                    let archive_id = session_id.clone();
                                    let archive_tab = layout.id.clone();
                                    let archive_pane = pane_id.clone();
                                    let resume_pane = pane_id.clone();
                                    let wsl_interrupted = match &entry.execution_target {
                                        runner_core::wsl_paths::ExecutionTarget::Wsl2 {
                                            distro,
                                            ..
                                        } if status == SessionStatus::Crashed
                                            && self.remote_client.is_local()
                                            && self
                                                .app_store
                                                .read(cx)
                                                .wsl_distro_known_stopped(distro) =>
                                        {
                                            Some(distro.clone())
                                        }
                                        _ => None,
                                    };
                                    let subtitle = if let Some(distro) = &wsl_interrupted {
                                        crate::i18n::tf(
                                            "wsl.interrupted_body",
                                            &[("distro", distro.clone())],
                                        )
                                    } else {
                                        entry
                                            .local
                                            .as_ref()
                                            .and_then(|entry| self.claude_paused_text(entry, cx))
                                            .map_or_else(
                                                || ended_subtitle(status, resumable, exit_code),
                                                |account| {
                                                    if !resumable
                                                        || status == SessionStatus::Crashed
                                                    {
                                                        format!(
                                                            "{} {account}",
                                                            ended_subtitle(
                                                                status, resumable, exit_code
                                                            )
                                                        )
                                                    } else {
                                                        account
                                                    }
                                                },
                                            )
                                    };
                                    Some(
                                        SessionOverlay::ended(
                                            format!("ended-{session_id}"),
                                            subtitle,
                                            move |window, cx| {
                                                resume_root.update(cx, |this, cx| {
                                                    this.resume_chat(
                                                        &resume_pane,
                                                        &resume_id,
                                                        window,
                                                        cx,
                                                    )
                                                });
                                            },
                                            move |window, cx| {
                                                archive_root.update(cx, |this, cx| {
                                                    this.archive_ended_chat_pane(
                                                        &archive_tab,
                                                        &archive_pane,
                                                        &archive_id,
                                                        window,
                                                        cx,
                                                    )
                                                });
                                            },
                                        )
                                        .when(wsl_interrupted.is_some(), |overlay| {
                                            overlay
                                                .title(crate::i18n::text("wsl.interrupted_title"))
                                        })
                                        .when_some(
                                            start_action_shortcut(
                                                "resume-session",
                                                &self.settings(cx).keymap_overrides,
                                            ),
                                            |overlay, shortcut| overlay.resume_shortcut(shortcut),
                                        )
                                        .actions_visible(
                                            self.front_page_client(cx).supports(&["resume"]),
                                            self.front_page_client(cx)
                                                .supports(&["archive", "layout"]),
                                        )
                                        .when(cfg!(test), |overlay| {
                                            overlay.primary_debug_selector(format!(
                                                "BUTTON:ended-{session_id}-resume"
                                            ))
                                        })
                                        .into_any_element(),
                                    )
                                }
                            }
                        }
                    }
                    PaneOverlayState::None => None,
                }
            };
            let pane_body = div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .rounded_b(inner_radius)
                .bg(terminal_background)
                .child(terminal_surface)
                .when(
                    interactive && self.remote_client.is_local() && overlay_element.is_none(),
                    |body| {
                        let needs_you = self
                            .app_store
                            .read(cx)
                            .session_statuses
                            .get(&session_id)
                            .is_some_and(|status| status.observation.needs_you());
                        body.children(self.attached.get(&session_id).and_then(|chat| {
                            crate::terminal::delivery::pill(&chat.terminal, None, needs_you)
                        }))
                    },
                )
                .children(find_bar)
                .children(overlay_element);
            #[cfg(test)]
            let pane_body =
                crate::theme_snapshot::note_bottom_corners("PANE_TERMINAL_BODY", pane_body);
            pane_body.into_any_element()
        } else if leaf.session_id.is_some() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::muted())
                .child(crate::i18n::text("ui.loading"))
                .into_any_element()
        } else {
            self.render_launcher(Some(PaneKey::new(&layout.id, &pane_id)), false, window, cx)
                .into_any_element()
        };

        // The split menu gates its items on how big this pane was last laid
        // out, and those items are built during this entity's render — so a
        // size that actually changed has to ask for another one. Notifying
        // only on a change is what keeps that from looping every frame.
        let measure_root = cx.entity();
        let measured = PaneKey::new(&layout.id, &pane_id);
        let drop_key = measured.clone();
        let preview = self.panes.drop_preview_for(&drop_key);
        let measure_canvas = allow_resize.then(|| {
            canvas(
                |_, _, _| {},
                move |bounds, _, _, cx| {
                    measure_root.update(cx, |this, this_cx| {
                        if this.front_page_pane_bounds().get(&measured) == Some(&bounds.size) {
                            return;
                        }
                        this.front_page_pane_bounds_mut()
                            .insert(measured.clone(), bounds.size);
                        this_cx.notify();
                    });
                },
            )
            .absolute()
            .inset_0()
        });
        let body_wrap = div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .opacity(if pane_passive {
                1.
            } else {
                pane_body_opacity(grouped, focused)
            })
            .child(body);
        let island_focused = focused && !pane_passive;
        let card = div()
            .id(SharedString::from(format!("pane-{pane_id}")))
            .debug_selector({
                let pane_id = pane_id.clone();
                move || format!("PANE_ISLAND:{pane_id}")
            })
            .relative()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(rems(runner_app::ui::work_card::ISLAND_CORNER_RADIUS / 16.))
            .border(runner_app::ui::work_card::island_hairline(window))
            .border_color(runner_app::ui::work_card::island_border_color(
                island_focused,
                window,
            ))
            .bg(pane_bg)
            .map(|island| {
                #[cfg(test)]
                let island = if island_focused {
                    crate::theme_snapshot::note_border(
                        "PANE_ISLAND_FOCUSED",
                        crate::theme_snapshot::note_fill("PANE_ISLAND_FOCUSED", island),
                    )
                } else {
                    crate::theme_snapshot::note_border("PANE_ISLAND_UNFOCUSED", island)
                };
                island
            })
            .children(measure_canvas);
        let card = match incoming_target_size {
            Some(target_size) => card.items_center().justify_center().child(
                div()
                    .flex_none()
                    .w(target_size.width)
                    .h(target_size.height)
                    .flex()
                    .flex_col()
                    .child(header)
                    .children(single_pane_control_bar)
                    .child(body_wrap),
            ),
            None => card
                .child(header)
                .children(single_pane_control_bar)
                .child(body_wrap),
        };
        let element = card
            .children(preview.map(|side| {
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        window.paint_quad(quad(
                            drop_preview(bounds, side),
                            px(0.),
                            theme::with_alpha(theme::accent(), 0.12),
                            px(1.),
                            theme::accent(),
                            BorderStyle::Solid,
                        ));
                    },
                )
                .absolute()
                .inset_0()
            }))
            .on_drag_move::<PaneDrag>(cx.listener(
                move |this, event: &DragMoveEvent<PaneDrag>, _, cx| {
                    let drag = event.drag(cx);
                    let next = if event.bounds.contains(&event.event.position) {
                        let side = drop_side(event.bounds, event.event.position);
                        (drag.tab_id == drop_key.tab_id
                            && drag.pane_id != drop_key.pane_id
                            && drop_allowed(
                                Some(event.bounds.size),
                                side,
                                this.settings(cx).app_zoom,
                            ))
                        .then(|| (drop_key.clone(), side))
                    } else if this.panes.is_drop_target(&drop_key) {
                        None
                    } else {
                        return;
                    };
                    if this.panes.update_drop_target(next) {
                        cx.notify();
                    }
                },
            ))
            .on_drop(cx.listener(|this, drag: &PaneDrag, window, cx| {
                this.apply_pane_drop(drag, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if let Some(session_id) = pane_session_for_focus.as_deref() {
                        this.focus_terminal(&pane_id_for_focus, session_id, window, cx);
                    } else {
                        this.focus_pane(&pane_id_for_focus, cx);
                        this.focus_visible_launcher_if_idle(window, cx);
                    }
                }),
            )
            .into_any_element();
        #[cfg(test)]
        let element = crate::render_counts::probe_layout(format!("pane:{}", leaf.id), element);
        element
    }
}
