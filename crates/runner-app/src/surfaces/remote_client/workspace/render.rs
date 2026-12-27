use super::*;

pub(crate) fn status_banner(
    connection: Connection,
    computer: &str,
) -> Option<(&'static str, gpui::Hsla, gpui::Hsla, String)> {
    match connection {
        Connection::Reconnecting => Some((
            "refresh-cw.svg",
            theme::warning(),
            theme::surface_border(theme::warning()),
            crate::i18n::text("client.reconnecting_banner").into(),
        )),
        Connection::Paused => Some((
            "cloud-off.svg",
            theme::muted(),
            theme::border(),
            label("client.paused_banner", computer),
        )),
        Connection::Offline => Some((
            "cloud-off.svg",
            theme::muted(),
            theme::border(),
            label("client.offline_banner", computer),
        )),
        _ => None,
    }
}

impl RemoteClient {
    pub(crate) fn mission_surface(&self, cx: &mut Context<NativeRoot>) -> Entity<MissionWorkspace> {
        let remote = self.workspace.as_ref().unwrap();
        let mut sizes: HashMap<String, (u16, u16)> = remote
            .sizes
            .iter()
            .map(|(id, size)| (id.clone(), (size.cols, size.rows)))
            .collect();
        sizes.extend(
            remote
                .terminals
                .iter()
                .map(|(id, pane)| (id.clone(), pane.attachment.terminal.size())),
        );
        remote.mission_workspace.update(cx, |workspace, _| {
            workspace.set_remote_terminal_sizes(sizes)
        });
        remote.mission_workspace.clone()
    }

    pub(crate) fn render_remote_workspace(
        &self,
        body: AnyElement,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let remote = self.workspace.as_ref().unwrap();
        let has_overview = state(&self.app_store, cx)
            .read(cx)
            .overviews
            .contains_key(&remote.computer.id);
        let banner = has_overview
            .then(|| status_banner(remote.connection, &remote.computer.name))
            .flatten();
        let show_card = matches!(
            remote.connection,
            Connection::Unreachable
                | Connection::Revoked
                | Connection::Forgotten
                | Connection::TurnedOff
        ) || (!has_overview
            && matches!(
                remote.connection,
                Connection::Reconnecting | Connection::Paused | Connection::Offline
            ));
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(body)
            .children(banner.map(|(icon_path, icon_color, border_color, text)| {
                let pill = div()
                    .min_w(px(0.))
                    .max_w(rems(600. / 16.))
                    .h(rems(32. / 16.))
                    .pl(rems(12. / 16.))
                    .pr(rems(14. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(8. / 16.))
                    .rounded_full()
                    .border_1()
                    .border_color(border_color)
                    .bg(theme::panel())
                    .shadow(vec![gpui::BoxShadow {
                        color: theme::scrim(),
                        offset: gpui::point(px(0.), px(8.)),
                        blur_radius: px(24.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(
                        gpui::svg()
                            .flex_none()
                            .path(icon_path)
                            .size(rems(14. / 16.))
                            .text_color(icon_color),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(theme::text_body())
                            .text_color(theme::text())
                            .child(text),
                    );
                #[cfg(test)]
                let pill = crate::theme_snapshot::record_border(
                    "REMOTE_RECONNECTING_PILL",
                    crate::theme_snapshot::record_fill("REMOTE_RECONNECTING_PILL", pill),
                );
                div()
                    .absolute()
                    .top(rems(74. / 16.))
                    .left_0()
                    .right_0()
                    .px_4()
                    .flex()
                    .justify_center()
                    .child(pill)
            }))
            .children(show_card.then(|| self.remote_connection_card(cx)))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_remote_terminal_content(
        &self,
        id: &str,
        allow_resize: bool,
        passive_framing: bool,
        show_margin_tag: bool,
        is_secondary: bool,
        window: &Window,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let remote = self.workspace.as_ref().unwrap();
        let clients = state(&self.app_store, cx);
        let running = clients
            .read(cx)
            .overviews
            .get(&remote.computer.id)
            .and_then(|overview| overview.sessions.get(id))
            .is_some_and(|session| {
                !matches!(
                    session.status.status.effective(),
                    Status::Stopped | Status::Error
                )
            });
        let surface = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0();
        let Some(pane) = remote.terminals.get(id) else {
            let failed = remote.errors.contains(id);
            let owner = cx.weak_entity();
            let session = id.to_owned();
            let epoch = remote.epoch;
            let style = self.terminal_style(cx);
            let measure = allow_resize.then(|| {
                gpui::canvas(
                    move |bounds, window, cx| {
                        if let Some(size) =
                            crate::terminal::grid::measure_pane_grid(bounds.size, &style, window)
                        {
                            let owner = owner.clone();
                            let session = session.clone();
                            cx.defer(move |cx| {
                                let _ = owner.update(cx, |root, cx| {
                                    if let Some(remote) = root
                                        .remote_client
                                        .workspace
                                        .as_mut()
                                        .filter(|remote| remote.epoch == epoch)
                                    {
                                        let measured =
                                            runner_app::terminal_resize::TerminalGridSize {
                                                cols: size.cols.max(20),
                                                rows: size.rows.max(8),
                                                cell_width: size.cell_width,
                                                cell_height: size.cell_height,
                                            };
                                        if remote.sizes.insert(session, measured) != Some(measured)
                                        {
                                            root.remote_client.attach_remote_panes(cx);
                                            cx.notify();
                                        }
                                    }
                                });
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
            });
            if !running {
                return surface.children(measure).into_any_element();
            }
            return surface
                .child(
                    div()
                        .when(failed, |pane| {
                            pane.debug_selector(|| "REMOTE_TERMINAL_FAILED".into())
                        })
                        .relative()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_col()
                        .gap_3()
                        .children(
                            (!failed).then(|| {
                                spinner("remote-terminal-connecting", 24., theme::muted())
                            }),
                        )
                        .children(measure)
                        .child(label(
                            if failed {
                                "client.terminal_failed"
                            } else {
                                "client.terminal_connecting"
                            },
                            &remote.computer.name,
                        )),
                )
                .into_any_element();
        };
        let connected = remote.connection == Connection::Connected;
        let controlled = pane.attachment.terminal.control().desktop();
        let style = self.terminal_style(cx);
        if pane.attachment.terminal.palette() != style.palette {
            pane.attachment.terminal.set_palette(style.palette);
        }
        let terminal = pane.attachment.terminal.clone();
        let key_terminal = terminal.clone();
        let copy_terminal = terminal.clone();
        let copy_interaction = pane.attachment.terminal_interaction.clone();
        let copy_keep_terminal = terminal.clone();
        let copy_keep_interaction = pane.attachment.terminal_interaction.clone();
        let paste_terminal = terminal.clone();
        let input = pane.attachment.terminal_input.clone();
        let terminal_find = pane.attachment.terminal_find.clone();
        let interactive = connected && controlled && running && !is_secondary && !passive_framing;
        let supports_upload = remote.front_page.supports(&[
            runner_core::companion::UPLOAD_FEATURE,
            runner_core::companion::TERMINAL_PASTE_UPLOADS_FEATURE,
        ]);
        let features_discovered = remote.front_page.features_discovered();
        let upload_guards = clients.read(cx).upload_guards.clone();
        let key_guards = upload_guards.clone();
        let paste_guards = upload_guards;
        let computer_id = remote.computer.id.clone();
        let key_computer = computer_id.clone();
        let key_session = id.to_owned();
        let key_root = cx.weak_entity();
        let paste_computer = computer_id;
        let paste_session = id.to_owned();
        let paste_root = cx.weak_entity();
        let paste_client = self.app_store.read(cx).client.clone();
        let drop_root = cx.weak_entity();
        let drop_session = id.to_owned();
        let option_as_meta = self.settings(cx).option_as_meta;
        let take_root = cx.weak_entity();
        surface
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(
                        crate::surfaces::panes::TerminalSurface {
                            terminal,
                            interaction: pane.attachment.terminal_interaction.clone(),
                            input: pane.attachment.terminal_input.clone(),
                            focus: pane.attachment.terminal_focus.clone(),
                            scrollbar: pane.attachment.terminal_scrollbar.clone(),
                            style,
                            interactive,
                            resize_owner: interactive && allow_resize && !is_secondary,
                            scrollable: true,
                            passive_framing: passive_framing && running,
                            show_margin_tag: show_margin_tag && passive_framing && running,
                            find: Some(terminal_find.clone()),
                            file_links: Some(crate::file_links::FileLinkRoute::remote()),
                        }
                        .render(window)
                        .id(SharedString::from(format!("remote-terminal-{id}")))
                        .when(cfg!(test), |el| {
                            el.debug_selector(|| "REMOTE_TERMINAL_SURFACE".into())
                        })
                        .opacity(1.)
                        .on_key_down(move |event: &KeyDownEvent, window, cx| {
                            if !interactive {
                                if crate::terminal::control::handle_passive_tab(event, window, cx) {
                                    return;
                                }
                                if connected && crate::terminal::control::is_passive_enter(event) {
                                    cx.stop_propagation();
                                    let _ = take_root.update(cx, |root, cx| {
                                        root.take_control_active_remote_group(window, cx);
                                    });
                                } else if crate::terminal::control::is_unmodified_text_or_control_key(
                                    event,
                                ) {
                                    cx.stop_propagation();
                                }
                                return;
                            }
                            let option_is_meta = option_as_meta.is_meta(cx);
                            let composing = input.read(cx).is_composing();
                            if runner_app::terminal_ime::terminal_key_route(
                                composing,
                                &event.keystroke,
                                option_is_meta,
                            ) == runner_app::terminal_ime::TerminalKeyRoute::Raw
                                && key_guards
                                    .note_blocked_input(&key_computer, &key_session)
                                    .is_some()
                            {
                                cx.stop_propagation();
                                if let Some(batch_id) =
                                    key_guards.take_wait_toast_pending(&key_computer, &key_session)
                                {
                                    let _ = key_root.update(cx, |root, cx| {
                                        root.show_remote_upload_wait_toast(
                                            key_computer.clone(),
                                            key_session.clone(),
                                            batch_id,
                                            cx,
                                        );
                                    });
                                }
                                return;
                            }
                            let _ = crate::terminal::input::handle_key(
                                &key_terminal,
                                composing,
                                &event.keystroke,
                                option_is_meta,
                                cx,
                            );
                        })
                        .on_action(move |_: &Copy, _, cx| {
                            let selection_id = copy_interaction.read(cx).active_selection_id();
                            if !crate::terminal::input::copy_selection_for(
                                &copy_terminal,
                                selection_id,
                                cx,
                            ) {
                                #[cfg(any(windows, target_os = "linux"))]
                                cx.propagate();
                            }
                        })
                        .on_action(move |_: &crate::CopyKeepSelection, _, cx| {
                            let selection_id = copy_keep_interaction.read(cx).active_selection_id();
                            if !crate::terminal::input::copy_selection_preserving_for(
                                &copy_keep_terminal,
                                selection_id,
                                cx,
                            ) {
                                cx.propagate();
                            }
                        })
                        .on_action(move |_: &Paste, window, cx| {
                            cx.stop_propagation();
                            if !interactive {
                                return;
                            }
                            let clipboard = cx.read_from_clipboard();
                            let items =
                                crate::surfaces::mission_workspace::attachments::clipboard_items(
                                    clipboard.as_ref(),
                                    || {
                                        if cfg!(test) || !cfg!(any(windows, target_os = "macos")) {
                                            return Vec::new();
                                        }
                                        paste_client
                                            .session_clipboard_file_paths()
                                            .unwrap_or_default()
                                    },
                                );
                            if items.is_empty() {
                                if paste_guards
                                    .note_blocked_input(&paste_computer, &paste_session)
                                    .is_some()
                                {
                                    if let Some(batch_id) = paste_guards
                                        .take_wait_toast_pending(&paste_computer, &paste_session)
                                    {
                                        let _ = paste_root.update(cx, |root, cx| {
                                            root.show_remote_upload_wait_toast(
                                                paste_computer.clone(),
                                                paste_session.clone(),
                                                batch_id,
                                                cx,
                                            );
                                        });
                                    }
                                    return;
                                }
                                let _ = crate::terminal::input::paste_text_from_clipboard(
                                    &paste_terminal,
                                    cx,
                                );
                                return;
                            }
                            let _ = paste_root.update(cx, |root, cx| {
                                if !supports_upload && features_discovered {
                                    root.show_remote_upload_error_toast(
                                        paste_computer.clone(),
                                        paste_session.clone(),
                                        &runner_core::attachments::RemoteUploadError::HostUpdateRequired,
                                        cx,
                                    );
                                    return;
                                }
                                root.start_remote_terminal_upload(&paste_session, items, window, cx);
                            });
                        }),
                    )
                    .when(interactive && supports_upload, |el| {
                        el.child(runner_app::ui::file_drop_target(
                            id,
                            move |paths, window, cx| {
                                cx.stop_propagation();
                                let items: Vec<_> = paths
                                    .paths()
                                    .iter()
                                    .cloned()
                                    .map(
                                        crate::surfaces::mission_workspace::attachments::Incoming::File,
                                    )
                                    .collect();
                                if items.is_empty() {
                                    return;
                                }
                                let _ = drop_root.update(cx, |root, cx| {
                                    if let Some(remote) = root.remote_client.workspace.as_mut() {
                                        if let Some(Item::Tab(tab_id)) = remote.active.clone() {
                                            if let Some(layout) = remote.layouts.get_mut(&tab_id) {
                                                if let Some(pane_id) = layout
                                                    .root
                                                    .leaves()
                                                    .into_iter()
                                                    .find(|leaf| {
                                                        leaf.session_id.as_deref()
                                                            == Some(drop_session.as_str())
                                                    })
                                                    .map(|leaf| leaf.id.clone())
                                                {
                                                    layout.focus_pane(&pane_id);
                                                }
                                            }
                                        }
                                    }
                                    root.remote_client.sync_focused_layout_to_sidebar(cx);
                                    root.window_active = window.is_window_active();
                                    root.record_active_remote_tab_viewed(cx);
                                    root.remote_client.focus_terminal_and_clear_dropped(
                                        &drop_session,
                                        window,
                                        cx,
                                    );
                                    root.start_remote_terminal_upload(
                                        &drop_session,
                                        items,
                                        window,
                                        cx,
                                    );
                                });
                            },
                        ))
                    })
                    .child(crate::terminal::find::find_bar(&terminal_find)),
            )
            .into_any_element()
    }

    pub(crate) fn clear_control_failed(&mut self, computer_id: &str, session_id: &str) {
        if let Some(remote) = self
            .workspace
            .as_mut()
            .filter(|remote| remote.computer.id == computer_id)
        {
            if let Some(pane) = remote.terminals.get_mut(session_id) {
                pane.control_failed = false;
            }
        }
    }

    pub(crate) fn take_remote_tab_control(
        &mut self,
        _window: &Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(remote) = self.workspace.as_ref() else {
            return;
        };
        let Some(Item::Tab(tab_id)) = remote.active.as_ref() else {
            return;
        };
        let Some(layout) = remote.layouts.get(tab_id).cloned() else {
            return;
        };
        let overview = state(&self.app_store, cx)
            .read(cx)
            .overviews
            .get(&remote.computer.id)
            .cloned();
        let is_running = |id: &String| {
            overview
                .as_ref()
                .and_then(|overview| overview.sessions.get(id))
                .is_some_and(|session| {
                    !matches!(
                        session.status.status.effective(),
                        Status::Stopped | Status::Error
                    )
                })
        };
        let leaf_ids = layout
            .session_ids()
            .into_iter()
            .filter(is_running)
            .collect::<Vec<_>>();
        let drawer_ids = layout
            .drawer_shells()
            .iter()
            .filter(|id| is_running(id))
            .cloned()
            .collect::<Vec<_>>();
        let by_id = |id: &str| {
            remote
                .terminals
                .get(id)
                .and_then(|pane| pane.attachment.terminal_interaction.read(cx).pane_size)
                .or_else(|| remote.sizes.get(id).copied())
        };
        let pane_fallback = layout
            .focused_session_id()
            .and_then(by_id)
            .or_else(|| leaf_ids.iter().find_map(|id| by_id(id)));
        let drawer_fallback = layout
            .active_drawer_shell()
            .and_then(by_id)
            .or_else(|| drawer_ids.iter().find_map(|id| by_id(id)));
        let mut target_sizes = HashMap::new();
        let mut running_ids = Vec::new();
        for id in leaf_ids {
            if let Some(size) = by_id(&id).or(pane_fallback) {
                target_sizes.insert(id.clone(), size);
            }
            running_ids.push(id);
        }
        for id in drawer_ids {
            if let Some(size) = by_id(&id).or(drawer_fallback) {
                target_sizes.insert(id.clone(), size);
            }
            running_ids.push(id);
        }
        self.take_remote_group_control(&running_ids, &target_sizes, cx);
    }

    pub(crate) fn take_remote_mission_control(
        &mut self,
        window: &Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(remote) = self.workspace.as_ref() else {
            return;
        };
        if !matches!(remote.active, Some(Item::Mission(_))) {
            return;
        }
        let workspace = remote.mission_workspace.read(cx);
        let (member_ids, drawer_ids) = workspace.remote_split_control_sessions(cx);
        let active_member = workspace.active_member_session_id().map(str::to_owned);
        let active_drawer = workspace.active_drawer_shell_id().map(str::to_owned);
        let drawer_visible = workspace.is_drawer_visible();
        let estimated_member = workspace.estimated_mission_terminal_size(window, cx);
        let estimated_drawer = workspace.estimated_mission_drawer_terminal_size(window, cx);
        let by_id = |id: &str| {
            remote
                .terminals
                .get(id)
                .and_then(|pane| pane.attachment.terminal_interaction.read(cx).pane_size)
                .or_else(|| remote.sizes.get(id).copied())
        };
        let member_fallback = active_member
            .as_deref()
            .and_then(by_id)
            .or_else(|| member_ids.iter().find_map(|id| by_id(id)))
            .unwrap_or(runner_app::terminal_resize::TerminalGridSize {
                cols: estimated_member.0.max(20),
                rows: estimated_member.1.max(8),
                cell_width: 0,
                cell_height: 0,
            });
        let drawer_fallback = (drawer_visible)
            .then(|| active_drawer.as_deref().and_then(by_id))
            .flatten()
            .or_else(|| drawer_ids.iter().find_map(|id| by_id(id)))
            .unwrap_or(runner_app::terminal_resize::TerminalGridSize {
                cols: estimated_drawer.0.max(20),
                rows: estimated_drawer.1.max(8),
                cell_width: 0,
                cell_height: 0,
            });
        let mut target_sizes = HashMap::new();
        let mut running_ids = Vec::new();
        for id in member_ids {
            let size = if active_member.as_deref() == Some(id.as_str()) {
                by_id(&id).unwrap_or(member_fallback)
            } else {
                member_fallback
            };
            target_sizes.insert(id.clone(), size);
            running_ids.push(id);
        }
        for id in drawer_ids {
            let size = if drawer_visible && active_drawer.as_deref() == Some(id.as_str()) {
                by_id(&id).unwrap_or(drawer_fallback)
            } else {
                drawer_fallback
            };
            target_sizes.insert(id.clone(), size);
            running_ids.push(id);
        }
        self.take_remote_group_control(&running_ids, &target_sizes, cx);
    }

    fn take_remote_group_control(
        &mut self,
        session_ids: &[String],
        target_sizes: &HashMap<String, runner_app::terminal_resize::TerminalGridSize>,
        cx: &mut Context<NativeRoot>,
    ) {
        if session_ids.is_empty() {
            return;
        }
        self.mark_remote_sessions_viewed(cx);
        let mut attached_ids = Vec::new();
        let mut unattached_ids = Vec::new();
        if let Some(remote) = self.workspace.as_mut() {
            for id in session_ids {
                if remote.terminals.contains_key(id) {
                    attached_ids.push(id.clone());
                } else if remote.pending.contains_key(id) {
                    remote
                        .pending_takes
                        .insert(id.clone(), target_sizes.get(id).copied());
                } else {
                    remote.errors.remove(id);
                    unattached_ids.push(id.clone());
                }
            }
        }
        for id in &attached_ids {
            self.request_remote_control(id, true, target_sizes.get(id).copied(), cx);
        }
        if !unattached_ids.is_empty() {
            self.attach_remote_group_sessions(&unattached_ids, true, target_sizes, cx);
        }
    }

    pub(crate) fn take_remote_control(&mut self, id: &str, cx: &mut Context<NativeRoot>) {
        self.mark_remote_sessions_viewed(cx);
        self.request_remote_control(id, true, None, cx);
    }

    pub(in crate::surfaces::remote_client) fn claim_remote_control_if_free(
        &mut self,
        id: &str,
        cx: &mut Context<NativeRoot>,
    ) {
        self.request_remote_control(id, false, None, cx);
    }

    pub(super) fn request_remote_control(
        &mut self,
        id: &str,
        force_take: bool,
        explicit_size: Option<runner_app::terminal_resize::TerminalGridSize>,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(remote) = self.workspace.as_mut() else {
            return;
        };
        let fallback_size = explicit_size.or_else(|| remote.sizes.get(id).copied());
        let Some(pane) = remote.terminals.get_mut(id) else {
            return;
        };
        if pane.transport.is_passive() {
            return;
        }
        let terminal = pane.attachment.terminal.clone();
        let transport = pane.transport.clone();
        let control_epoch = transport.control_epoch();
        let (cols, rows, cell_width, cell_height) = explicit_size
            .or_else(|| pane.attachment.terminal_interaction.read(cx).pane_size)
            .or(fallback_size)
            .map_or_else(
                || {
                    let (cols, rows) = terminal.size();
                    let cell = terminal.cell_size();
                    (cols, rows, cell.width, cell.height)
                },
                |size| (size.cols, size.rows, size.cell_width, size.cell_height),
            );
        let epoch = remote.epoch;
        let computer_id = remote.computer.id.clone();
        if !force_take
            || terminal.control().controller
                == runner_core::protocol::terminal::TerminalController::None
        {
            pane.auto_taken = true;
            pane.auto_taken_epoch = pane.occupied_epoch.load(Ordering::Acquire);
        }
        let was_failed = pane.control_failed;
        pane.control_failed = false;
        if was_failed {
            let dismiss_root = cx.weak_entity();
            let dismiss_computer = computer_id.clone();
            let dismiss_session = id.to_owned();
            cx.defer(move |cx| {
                let _ = dismiss_root.update(cx, |root, cx| {
                    let still_clear = root
                        .remote_client
                        .workspace
                        .as_ref()
                        .filter(|remote| remote.computer.id == dismiss_computer)
                        .and_then(|remote| remote.terminals.get(&dismiss_session))
                        .is_none_or(|pane| !pane.control_failed);
                    if still_clear {
                        root.dismiss_remote_control_failed_toast(
                            &dismiss_computer,
                            &dismiss_session,
                            cx,
                        );
                    }
                });
            });
        }
        let taking = terminal.clone();
        let task_transport = transport.clone();
        let task = cx.background_spawn(async move {
            if task_transport.is_passive() || task_transport.control_epoch() != control_epoch {
                return Ok(());
            }
            if force_take {
                taking.take_back(cols, rows, cell_width, cell_height)
            } else {
                task_transport.claim_if_free(cols, rows, cell_width, cell_height)
            }
        });
        let id = id.to_owned();
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |root, cx| {
                let Some(remote) = root
                    .remote_client
                    .workspace
                    .as_mut()
                    .filter(|remote| remote.epoch == epoch)
                else {
                    return;
                };
                let Some(pane) = remote
                    .terminals
                    .get_mut(&id)
                    .filter(|pane| Arc::ptr_eq(&pane.attachment.terminal, &terminal))
                else {
                    return;
                };
                if pane.transport.is_passive() || pane.transport.control_epoch() != control_epoch {
                    return;
                }
                let failed = result.is_err();
                pane.control_failed = failed;
                if failed {
                    let retryable = root.can_retry_remote_control(&computer_id, &id, cx);
                    root.show_remote_control_failed(computer_id.clone(), id.clone(), retryable, cx);
                } else {
                    root.dismiss_remote_control_failed_toast(&computer_id, &id, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn remote_connection_card(&self, cx: &mut Context<NativeRoot>) -> AnyElement {
        let remote = self.workspace.as_ref().unwrap();
        let revoked = remote.connection == Connection::Revoked;
        let forgotten = remote.connection == Connection::Forgotten;
        let paused = remote.connection == Connection::Paused;
        let turned_off =
            remote.connection == Connection::TurnedOff || remote.computer.is_turned_off();
        let pair = revoked || forgotten;
        let retry = cx.weak_entity();
        let close = cx.weak_entity();
        let computer = remote.computer.clone();
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::with_alpha(theme::bg(), 0.7))
            .p_6()
            .child(
                div()
                    .debug_selector(|| "REMOTE_CONNECTION_CARD".into())
                    .w_full()
                    .max_w(rems(440. / 16.))
                    .rounded_xl()
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .p_6()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_4()
                    .text_center()
                    .child(icon(
                        if revoked {
                            "shield-x.svg"
                        } else if turned_off {
                            "power.svg"
                        } else {
                            "cloud-off.svg"
                        },
                        if revoked {
                            theme::danger()
                        } else {
                            theme::muted()
                        },
                    ))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(theme::text_lead())
                            .child(label(
                                if forgotten {
                                    "client.forgotten_title"
                                } else if revoked {
                                    "client.revoked_title"
                                } else if turned_off {
                                    "client.turned_off_title"
                                } else {
                                    "client.unreachable_title"
                                },
                                &computer.name,
                            )),
                    )
                    .child(
                        div()
                            .text_size(theme::text_body())
                            .text_color(theme::muted())
                            .child(label(
                                if forgotten {
                                    "client.forgotten_detail"
                                } else if revoked {
                                    "client.revoked_detail"
                                } else if turned_off {
                                    "client.turned_off_detail"
                                } else if paused {
                                    "client.paused_banner"
                                } else {
                                    "client.unreachable_detail"
                                },
                                &computer.name,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                Button::new(
                                    "remote-reconnect",
                                    crate::i18n::text(if forgotten {
                                        "client.pair"
                                    } else if revoked {
                                        "client.pair_again"
                                    } else if turned_off {
                                        "client.open_route_settings"
                                    } else {
                                        "client.reconnect"
                                    }),
                                )
                                .debug_selector("REMOTE_RECONNECT_ACTION")
                                .on_press(move |window, cx| {
                                    let _ = retry.update(cx, |root, cx| {
                                        if pair {
                                            root.remote_client.open_computer_pair(
                                                computer.clone(),
                                                pairing::Purpose::Open { new_window: false },
                                                window,
                                                cx,
                                            );
                                        } else if turned_off {
                                            root.open_computer_route_settings(
                                                &computer.id,
                                                None,
                                                window,
                                                cx,
                                            );
                                        } else {
                                            root.remote_client.reconnect_current(cx);
                                        }
                                    });
                                }),
                            )
                            .child(
                                Button::new("remote-close-view", crate::i18n::text("ui.close_tab"))
                                    .variant(ButtonVariant::Ghost)
                                    .on_press(move |window, cx| {
                                        let _ = close.update(cx, |root, cx| {
                                            root.return_to_this_computer(window, cx)
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn refresh_remote_palette(
        &self,
        palette: &Entity<crate::surfaces::command_palette::CommandPaletteState>,
        cx: &mut Context<NativeRoot>,
    ) {
        let data = self.workspace.as_ref().map(|remote| {
            let overview = self
                .app_store
                .read(cx)
                .remote_clients
                .read(cx)
                .overviews
                .get(&remote.computer.id)
                .cloned();
            (overview, remote.front_page.clone())
        });
        palette.update(cx, |palette, cx| palette.set_remote_data(data, cx));
    }
}

const REMOTE_UPLOAD_PROGRESS_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

fn remote_upload_progress_label(
    items: &[crate::surfaces::mission_workspace::attachments::Incoming],
) -> runner_app::i18n::Text {
    use crate::surfaces::mission_workspace::attachments::Incoming;
    if items.len() == 1 {
        let is_image = match &items[0] {
            Incoming::Pixels(_) => true,
            Incoming::File(path) => {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "png" | "jpg" | "jpeg" | "gif" | "webp"
                        )
                    })
            }
        };
        if is_image {
            crate::i18n::message("client.upload_progress_image")
        } else {
            crate::i18n::message("client.upload_progress_file")
        }
    } else {
        crate::i18n::messagef(
            "client.upload_progress_files",
            &[("count", items.len().to_string())],
        )
    }
}

struct UploadGuardLease {
    guards: Arc<transport::RemoteUploadGuards>,
    computer: String,
    session: String,
    batch_id: u64,
    released: bool,
}

impl UploadGuardLease {
    fn release(&mut self) -> bool {
        if self.released {
            return false;
        }
        self.released = true;
        self.guards
            .release(&self.computer, &self.session, self.batch_id)
    }
}

impl Drop for UploadGuardLease {
    fn drop(&mut self) {
        if !self.released {
            self.guards
                .release(&self.computer, &self.session, self.batch_id);
        }
    }
}

impl NativeRoot {
    pub(crate) fn start_remote_terminal_upload(
        &mut self,
        session_id: &str,
        items: Vec<crate::surfaces::mission_workspace::attachments::Incoming>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty()
            || !self
                .remote_client
                .remote_terminal_interactive(session_id, cx)
        {
            return;
        }
        let upload_guards = state(&self.app_store, cx).read(cx).upload_guards.clone();
        let (
            computer_id,
            origin_epoch,
            origin_attachment_generation,
            origin_control_epoch,
            origin_terminal,
            terminal_input,
        ) = {
            let Some(remote) = self.remote_client.workspace.as_ref() else {
                return;
            };
            let Some(pane) = remote.terminals.get(session_id) else {
                return;
            };
            (
                remote.computer.id.clone(),
                remote.epoch,
                remote.attachment_generation,
                pane.transport.control_epoch(),
                Arc::clone(&pane.attachment.terminal),
                pane.attachment.terminal_input.clone(),
            )
        };
        let batch_id = match upload_guards.try_reserve(&computer_id, session_id) {
            Ok(batch_id) => batch_id,
            Err(_) => {
                if let Some(active_batch_id) =
                    upload_guards.take_wait_toast_pending(&computer_id, session_id)
                {
                    self.show_remote_upload_wait_toast(
                        computer_id,
                        session_id.to_owned(),
                        active_batch_id,
                        cx,
                    );
                }
                return;
            }
        };
        if let Some(pane) = self
            .remote_client
            .workspace
            .as_mut()
            .and_then(|remote| remote.terminals.get_mut(session_id))
        {
            pane.active_upload_batch = Some(batch_id);
        }

        let cancelled_ime = terminal_input.update(cx, |input, cx| {
            let changed = input.cancel_composition();
            if changed {
                cx.notify();
            }
            changed
        });
        if cancelled_ime {
            window.invalidate_character_coordinates();
        }

        let progress_label = remote_upload_progress_label(&items);
        let session_owned = session_id.to_owned();
        let daemon = self.app_store.read(cx).client.clone();

        let timer_guards = upload_guards.clone();
        let timer_computer = computer_id.clone();
        let timer_session = session_owned.clone();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(REMOTE_UPLOAD_PROGRESS_DELAY)
                .await;
            let _ = weak.update(cx, |root, cx| {
                let still_origin_pane =
                    root.remote_client.workspace.as_ref().is_some_and(|remote| {
                        remote.computer.id == timer_computer
                            && remote.epoch == origin_epoch
                            && remote
                                .terminals
                                .get(&timer_session)
                                .is_some_and(|pane| pane.active_upload_batch == Some(batch_id))
                    });
                if still_origin_pane
                    && timer_guards.is_batch_active(&timer_computer, &timer_session, batch_id)
                {
                    root.show_remote_upload_progress_toast(
                        timer_computer,
                        timer_session,
                        batch_id,
                        progress_label,
                        cx,
                    );
                }
            });
        })
        .detach();

        cx.spawn(async move |weak, cx| {
            let mut lease = UploadGuardLease {
                guards: upload_guards.clone(),
                computer: computer_id.clone(),
                session: session_owned.clone(),
                batch_id,
                released: false,
            };
            let (stage_tx, stage_rx) = futures::channel::oneshot::channel();
            #[cfg(test)]
            let preflight_guards = upload_guards.clone();
            let staged_result = match std::thread::Builder::new()
                .name("remote-upload-preflight".into())
                .spawn(move || {
                    #[cfg(test)]
                    preflight_guards.wait_preflight_gate();
                    let _ = stage_tx.send(
                        crate::surfaces::mission_workspace::attachments::stage_remote_upload_batch(
                            items,
                        ),
                    );
                }) {
                Ok(_) => stage_rx.await.unwrap_or_else(|_| {
                    Err(runner_core::attachments::RemoteUploadError::Failed {
                        detail: "Upload preflight worker exited unexpectedly.".into(),
                    })
                }),
                Err(error) => Err(runner_core::attachments::RemoteUploadError::Failed {
                    detail: format!("Could not start upload preflight worker: {error}"),
                }),
            };

            let ready = match weak.update(cx, |root, cx| {
                let invalidated =
                    upload_guards.take_invalidation(&computer_id, &session_owned, batch_id);
                let (same_pane_present, current_connected, current_controlled) = root
                    .remote_client
                    .workspace
                    .as_ref()
                    .filter(|remote| {
                        remote.computer.id == computer_id && remote.epoch == origin_epoch
                    })
                    .map_or((false, false, false), |remote| {
                        let pane = remote.terminals.get(&session_owned);
                        (
                            pane.is_some(),
                            remote.connection == Connection::Connected,
                            pane.is_some_and(|p| {
                                !p.transport.is_passive()
                                    && p.transport.control_epoch() == origin_control_epoch
                                    && p.attachment.terminal.control().desktop()
                            }),
                        )
                    });
                let same_attachment = root.remote_client.workspace.as_ref().is_some_and(|remote| {
                    remote.computer.id == computer_id
                        && remote.epoch == origin_epoch
                        && remote.attachment_generation == origin_attachment_generation
                        && remote.connection == Connection::Connected
                        && remote.terminals.get(&session_owned).is_some_and(|pane| {
                            Arc::ptr_eq(&pane.attachment.terminal, &origin_terminal)
                                && !pane.transport.is_passive()
                                && pane.transport.control_epoch() == origin_control_epoch
                                && pane.attachment.terminal.control().desktop()
                        })
                }) && root
                    .remote_client
                    .remote_terminal_interactive(&session_owned, cx);

                let still_ours = invalidated.is_none()
                    && same_attachment
                    && upload_guards.is_batch_active(&computer_id, &session_owned, batch_id);
                if !still_ours {
                    let released = lease.release();
                    if let Some(pane) = root
                        .remote_client
                        .workspace
                        .as_mut()
                        .and_then(|remote| remote.terminals.get_mut(&session_owned))
                    {
                        if pane.active_upload_batch == Some(batch_id) {
                            pane.active_upload_batch = None;
                        }
                    }
                    root.dismiss_remote_upload_toasts(&computer_id, &session_owned, batch_id, cx);
                    if same_pane_present
                        && (released || invalidated.is_some())
                        && upload_guards
                            .is_active(&computer_id, &session_owned)
                            .is_none()
                    {
                        let reason = invalidated.unwrap_or(if !current_connected {
                            runner_core::attachments::RemoteUploadError::Disconnected
                        } else if !current_controlled {
                            runner_core::attachments::RemoteUploadError::ControlLost
                        } else {
                            runner_core::attachments::RemoteUploadError::TerminalNotRunning
                        });
                        root.show_remote_upload_error_toast(
                            computer_id.clone(),
                            session_owned.clone(),
                            &reason,
                            cx,
                        );
                    }
                    return None;
                }
                match staged_result {
                    Ok(staged) => Some(staged),
                    Err(error) => {
                        lease.release();
                        if let Some(pane) = root
                            .remote_client
                            .workspace
                            .as_mut()
                            .and_then(|remote| remote.terminals.get_mut(&session_owned))
                        {
                            if pane.active_upload_batch == Some(batch_id) {
                                pane.active_upload_batch = None;
                            }
                        }
                        root.dismiss_remote_upload_toasts(
                            &computer_id,
                            &session_owned,
                            batch_id,
                            cx,
                        );
                        root.show_remote_upload_error_toast(
                            computer_id.clone(),
                            session_owned.clone(),
                            &error,
                            cx,
                        );
                        None
                    }
                }
            }) {
                Ok(Some(staged)) => staged,
                _ => {
                    lease.release();
                    dismiss_remote_upload_toasts_in_open_windows(
                        &computer_id,
                        &session_owned,
                        batch_id,
                        cx,
                    );
                    #[cfg(test)]
                    upload_guards.note_completed(batch_id);
                    return;
                }
            };

            let rpc_computer = computer_id.clone();
            let rpc_session = session_owned.clone();
            let (rpc_tx, rpc_rx) = futures::channel::oneshot::channel();
            let rpc_result = match std::thread::Builder::new()
                .name("remote-upload-rpc".into())
                .spawn(move || {
                    let _temporaries = ready._temporaries;
                    let result = daemon.remote_terminal_paste_files(
                        rpc_computer,
                        rpc_session,
                        ready.sources,
                    );
                    drop(_temporaries);
                    let _ = rpc_tx.send(result);
                }) {
                Ok(_) => rpc_rx.await.unwrap_or_else(|_| {
                    Err(runner_core::protocol::ClientError::upload(
                        runner_core::attachments::RemoteUploadError::Failed {
                            detail: "Upload worker exited unexpectedly.".into(),
                        },
                    ))
                }),
                Err(error) => Err(runner_core::protocol::ClientError::upload(
                    runner_core::attachments::RemoteUploadError::Failed {
                        detail: format!("Could not start upload worker: {error}"),
                    },
                )),
            };

            let released = lease.release();
            let _ = weak.update(cx, |root, cx| {
                if let Some(pane) = root
                    .remote_client
                    .workspace
                    .as_mut()
                    .and_then(|remote| remote.terminals.get_mut(&session_owned))
                {
                    if pane.active_upload_batch == Some(batch_id) {
                        pane.active_upload_batch = None;
                    }
                }
                root.dismiss_remote_upload_toasts(&computer_id, &session_owned, batch_id, cx);
                let same_attachment = root.remote_client.workspace.as_ref().is_some_and(|remote| {
                    remote.computer.id == computer_id
                        && remote.epoch == origin_epoch
                        && remote.attachment_generation == origin_attachment_generation
                        && remote.terminals.get(&session_owned).is_some_and(|pane| {
                            Arc::ptr_eq(&pane.attachment.terminal, &origin_terminal)
                        })
                });
                if !released
                    || !same_attachment
                    || upload_guards
                        .is_active(&computer_id, &session_owned)
                        .is_some()
                {
                    return;
                }
                if let Err(error) = rpc_result {
                    let upload_err = error.upload_error().cloned().unwrap_or(
                        runner_core::attachments::RemoteUploadError::Failed {
                            detail: error.message,
                        },
                    );
                    root.show_remote_upload_error_toast(
                        computer_id.clone(),
                        session_owned.clone(),
                        &upload_err,
                        cx,
                    );
                }
            });
            dismiss_remote_upload_toasts_in_open_windows(
                &computer_id,
                &session_owned,
                batch_id,
                cx,
            );
            #[cfg(test)]
            upload_guards.note_completed(batch_id);
        })
        .detach();
    }
}

fn dismiss_remote_upload_toasts_in_open_windows(
    computer_id: &str,
    session_id: &str,
    batch_id: u64,
    cx: &mut gpui::AsyncApp,
) {
    cx.update(|cx| {
        for handle in cx.windows() {
            let Some(root_handle) = handle.downcast::<NativeRoot>() else {
                continue;
            };
            let _ = root_handle.update(cx, |root, _, cx| {
                if !root.closing {
                    root.dismiss_remote_upload_toasts(computer_id, session_id, batch_id, cx);
                }
            });
        }
    });
}
