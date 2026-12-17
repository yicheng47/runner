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

    pub(crate) fn render_remote_terminal_content(
        &self,
        id: &str,
        allow_resize: bool,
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
        let mut surface = div()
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
        let paste_terminal = terminal.clone();
        let input = pane.attachment.terminal_input.clone();
        let no_controller = terminal.control().controller
            == runner_core::protocol::terminal::TerminalController::None;
        let take_button = || {
            let take = cx.weak_entity();
            let take_id = id.to_owned();
            Button::new(
                SharedString::from(format!("take-remote-{id}")),
                crate::i18n::text("client.take_control"),
            )
            .size(ButtonSize::Sm)
            .radius(6.)
            .variant(ButtonVariant::Secondary)
            .disabled(!connected)
            .on_press(move |_, cx| {
                let _ = take.update(cx, |root, cx| {
                    root.remote_client.take_remote_control(&take_id, cx)
                });
            })
        };
        if !controlled && !no_controller {
            let owner_name =
                match &terminal.control().controller {
                    runner_core::protocol::terminal::TerminalController::Browser {
                        name, ..
                    } if name != "Host desktop" => name.clone(),
                    _ => remote.computer.name.clone(),
                };
            surface = surface.child(
                div()
                    .debug_selector(|| "REMOTE_TAKEN_BACK".into())
                    .flex_none()
                    .h(rems(34. / 16.))
                    .px(rems(12. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(8. / 16.))
                    .bg(theme::panel())
                    .border_b_1()
                    .border_color(theme::border())
                    .text_size(theme::text_ui())
                    .child(
                        gpui::svg()
                            .flex_none()
                            .size(rems(14. / 16.))
                            .path("monitor.svg")
                            .text_color(theme::muted()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text())
                            .child(label("client.taken_back", &owner_name)),
                    )
                    .child(take_button()),
            );
        }
        let interactive = connected && controlled && running;
        let option_as_meta = self.settings(cx).option_as_meta;
        surface
            .child(
                div().relative().flex_1().min_h_0().min_w_0().child(
                    crate::surfaces::panes::TerminalSurface {
                        terminal,
                        interaction: pane.attachment.terminal_interaction.clone(),
                        input: pane.attachment.terminal_input.clone(),
                        focus: pane.attachment.terminal_focus.clone(),
                        scrollbar: pane.attachment.terminal_scrollbar.clone(),
                        style,
                        interactive,
                        resize_owner: interactive && allow_resize,
                        scrollable: true,
                        find: None,
                        file_links: Some(crate::file_links::FileLinkRoute::remote()),
                    }
                    .render(window)
                    .id(SharedString::from(format!("remote-terminal-{id}")))
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "REMOTE_TERMINAL_SURFACE".into())
                    })
                    .opacity(if interactive { 1. } else { 0.45 })
                    .on_key_down(move |event: &KeyDownEvent, _, cx| {
                        if !interactive {
                            cx.stop_propagation();
                            return;
                        }
                        let option_is_meta = option_as_meta.is_meta(cx);
                        let _ = crate::terminal::input::handle_key(
                            &key_terminal,
                            input.read(cx).is_composing(),
                            &event.keystroke,
                            option_is_meta,
                            cx,
                        );
                    })
                    .on_action(move |_: &Copy, _, cx| {
                        if !crate::terminal::input::copy_selection(&copy_terminal, cx) {
                            #[cfg(any(windows, target_os = "linux"))]
                            cx.propagate();
                        }
                    })
                    .on_action(move |_: &Paste, _, cx| {
                        if interactive {
                            let _ = crate::terminal::input::paste_text_from_clipboard(
                                &paste_terminal,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                    }),
                ),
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

    pub(crate) fn take_remote_control(&mut self, id: &str, cx: &mut Context<NativeRoot>) {
        self.mark_remote_sessions_viewed(cx);
        self.request_remote_control(id, true, cx);
    }

    pub(in crate::surfaces::remote_client) fn claim_remote_control_if_free(
        &mut self,
        id: &str,
        cx: &mut Context<NativeRoot>,
    ) {
        self.request_remote_control(id, false, cx);
    }

    fn request_remote_control(&mut self, id: &str, force_take: bool, cx: &mut Context<NativeRoot>) {
        let Some(remote) = self.workspace.as_mut() else {
            return;
        };
        let fallback_size = remote.sizes.get(id).copied();
        let Some(pane) = remote.terminals.get_mut(id) else {
            return;
        };
        let terminal = pane.attachment.terminal.clone();
        let transport = pane.transport.clone();
        let (cols, rows, cell_width, cell_height) = pane
            .attachment
            .terminal_interaction
            .read(cx)
            .pane_size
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
        let task = cx.background_spawn(async move {
            if force_take {
                taking.take_back(cols, rows, cell_width, cell_height)
            } else {
                transport.claim_if_free(cols, rows, cell_width, cell_height)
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
