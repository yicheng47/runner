use crate::surfaces::app_shell::terminal_style_for;
use crate::*;

impl AttachedChat {
    pub(crate) fn new<T: 'static>(
        terminal: Arc<TerminalMirror>,
        style: &crate::terminal::element::TerminalStyle,
        settings: &AppSettings,
        cx: &mut Context<T>,
        mut on_write: impl FnMut(&mut T, Result<(), String>, &mut Context<T>) + 'static,
    ) -> Self {
        crate::terminal::graphics::TerminalTextureCache::attach_mirror(&terminal, cx);
        terminal.set_palette(style.palette);
        app_settings::configure_terminal(&terminal, settings);
        let terminal_scrollbar = cx.new(|_| Scrollbar::terminal(Arc::clone(&terminal)));
        let terminal_interaction = cx.new(|_| TerminalInteraction::new(Arc::clone(&terminal)));
        let terminal_focus = cx.focus_handle();
        let terminal_find = cx.new(|cx| {
            crate::terminal::TerminalFind::new(Arc::clone(&terminal), terminal_focus.clone(), cx)
                .with_interaction(terminal_interaction.clone())
        });
        let terminal_input = cx.new(|_| TerminalInput::new(Arc::clone(&terminal)));
        let terminal_input_subscription = cx.observe(&terminal_input, move |this, input, cx| {
            if let Some(result) = input.update(cx, |input, _| input.take_write_result()) {
                on_write(this, result, cx);
            }
            cx.notify();
        });
        Self {
            _terminal_view: terminal.view(),
            terminal,
            terminal_interaction,
            terminal_scrollbar,
            terminal_input,
            _terminal_input_subscription: terminal_input_subscription,
            _terminal_focus_subscription: None,
            terminal_focus,
            terminal_find,
        }
    }

    pub(crate) fn for_session<T: 'static>(
        session_id: &str,
        status: SessionStatus,
        app_store: &Entity<AppStore>,
        window: &mut Window,
        cx: &mut Context<T>,
        on_write: impl FnMut(&mut T, Result<(), String>, &mut Context<T>) + 'static,
    ) -> Option<Self> {
        if status != SessionStatus::Running {
            return None;
        }
        let store = app_store.read(cx);
        let terminal = store.bridge.session(session_id)?;
        let style = terminal_style_for(&store.settings, cx);
        let settings = store.settings.clone();
        let mut attached = Self::new(terminal, &style, &settings, cx, on_write);
        attached.subscribe_focus_out(window, cx);
        Some(attached)
    }

    pub(crate) fn subscribe_focus_out<T: 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<T>,
    ) {
        let input = self.terminal_input.clone();
        self._terminal_focus_subscription =
            Some(
                cx.on_focus_out(&self.terminal_focus, window, move |_, _, window, cx| {
                    crate::terminal_ime::cancel_composition_on_focus_out(&input, window, cx);
                }),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{EntityInputHandler as _, TestAppContext, VisualTestContext, WindowId};
    use runner_core::protocol::terminal::{
        InputEvent, TerminalAttachment, TerminalController, TerminalFrame, TerminalSnapshot,
        TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
    use std::sync::Mutex;

    #[derive(Default)]
    struct StubTransport {
        observations: Mutex<Vec<InputEvent>>,
        typed: Mutex<Vec<Vec<u8>>>,
    }

    struct ClosedFrames;
    impl TerminalSubscription for ClosedFrames {
        fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
    }

    impl Transport for StubTransport {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            match request {
                Request::terminal_observe_input { input, .. } => {
                    self.observations.lock().unwrap().push(input);
                    Ok(Response::terminal_observe_input(Ok(())))
                }
                Request::terminal_metadata { .. } => {
                    Ok(Response::terminal_metadata(Ok(Default::default())))
                }
                _ => Err(ClientError::msg("unexpected")),
            }
        }
        fn typed_input(&self, _: &str, _: InputEvent, bytes: &[u8]) -> Result<(), ClientError> {
            self.typed.lock().unwrap().push(bytes.to_vec());
            Ok(())
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 0,
                    activity: None,
                    format: Default::default(),
                    unavailable: false,
                    cols: 20,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    title_stack: Vec::new(),
                    controller: TerminalController::Desktop,
                    bytes: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                },
                frames: Box::new(ClosedFrames),
            })
        }
        fn input(&self, _: &str, bytes: &[u8]) -> Result<(), ClientError> {
            self.typed.lock().unwrap().push(bytes.to_vec());
            Ok(())
        }
    }

    struct SplitHost {
        pane_a: AttachedChat,
        pane_b: AttachedChat,
    }

    impl Render for SplitHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let pane = |chat: &AttachedChat| {
                let focus = chat.terminal_focus.clone();
                let input = chat.terminal_input.clone();
                div()
                    .w(px(200.))
                    .h(px(100.))
                    .track_focus(&chat.terminal_focus)
                    .child(gpui::canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| {
                            window.handle_input(
                                &focus,
                                crate::terminal_ime::TerminalInputHandler::new(
                                    bounds,
                                    input.clone(),
                                ),
                                cx,
                            );
                        },
                    ))
            };
            div().child(pane(&self.pane_a)).child(pane(&self.pane_b))
        }
    }

    #[gpui::test]
    fn attached_chat_focus_transfer_cancels_native_composition_and_routes_space_to_new_pane(
        cx: &mut TestAppContext,
    ) {
        let cancelled = Arc::new(Mutex::new(Vec::<WindowId>::new()));
        let hook_log = Arc::clone(&cancelled);
        let _hook = crate::terminal_ime::install_native_cancel_test_hook(move |window_id| {
            hook_log.lock().unwrap().push(window_id);
        });

        let transport_a = Arc::new(StubTransport::default());
        let transport_b = Arc::new(StubTransport::default());
        let mirror_a = TerminalMirror::attach(
            DaemonClient::new(transport_a.clone()),
            "attached-a".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let mirror_b = TerminalMirror::attach(
            DaemonClient::new(transport_b.clone()),
            "attached-b".into(),
            Arc::new(|| {}),
        )
        .unwrap();

        let window_a = cx.add_window(|window, cx| {
            let settings = AppSettings::default();
            let style = terminal_style_for(&settings, cx);
            let mut pane_a = AttachedChat::new(mirror_a, &style, &settings, cx, |_, _, _| {});
            pane_a.subscribe_focus_out(window, cx);
            let mut pane_b = AttachedChat::new(mirror_b, &style, &settings, cx, |_, _, _| {});
            pane_b.subscribe_focus_out(window, cx);
            SplitHost { pane_a, pane_b }
        });
        let window_b = cx.add_window(|_, _| gpui::Empty);
        let window_a_id = window_a.window_id();
        let mut vis_a = VisualTestContext::from_window(window_a.into(), cx);
        let mut vis_b = VisualTestContext::from_window(window_b.into(), cx);
        let draw_window = |vis: &mut VisualTestContext| {
            vis.refresh().unwrap();
            vis.run_until_parked();
        };

        // Focus Pane A in active Window A and settle initial draw so focus-out subscriptions activate.
        window_a
            .update(&mut vis_a, |view, window, cx| {
                window.activate_window();
                view.pane_a.terminal_focus.focus(window, cx);
            })
            .unwrap();
        draw_window(&mut vis_a);

        // Start Pinyin preedit "zai" in Pane A: zero bytes sent and no native cancel.
        window_a
            .update(&mut vis_a, |view, window, cx| {
                let input_a = view.pane_a.terminal_input.clone();
                input_a.update(cx, |input, input_cx| {
                    input.replace_and_mark_text_in_range(None, "zai", Some(3..3), window, input_cx);
                });
            })
            .unwrap();
        assert_eq!(
            window_a
                .read_with(&vis_a, |view, cx| {
                    view.pane_a
                        .terminal_input
                        .read(cx)
                        .marked_text()
                        .map(str::to_owned)
                })
                .unwrap(),
            Some("zai".to_owned())
        );
        assert!(transport_a.typed.lock().unwrap().is_empty());
        assert!(transport_b.typed.lock().unwrap().is_empty());
        assert!(cancelled.lock().unwrap().is_empty());

        // Same-pane repaint must preserve active composition without triggering native cancel.
        draw_window(&mut vis_a);
        assert_eq!(
            window_a
                .read_with(&vis_a, |view, cx| {
                    view.pane_a
                        .terminal_input
                        .read(cx)
                        .marked_text()
                        .map(str::to_owned)
                })
                .unwrap(),
            Some("zai".to_owned())
        );
        assert!(cancelled.lock().unwrap().is_empty());

        // Transfer focus to Pane B in the same active window:
        // Pane A clears marked text, native IME cancel runs once for Window A, zero bytes sent.
        window_a
            .update(&mut vis_a, |view, window, cx| {
                view.pane_b.terminal_focus.focus(window, cx);
            })
            .unwrap();
        draw_window(&mut vis_a);
        assert_eq!(
            window_a
                .read_with(&vis_a, |view, cx| {
                    view.pane_a
                        .terminal_input
                        .read(cx)
                        .marked_text()
                        .map(str::to_owned)
                })
                .unwrap(),
            None
        );
        assert_eq!(*cancelled.lock().unwrap(), vec![window_a_id]);
        assert!(transport_a.typed.lock().unwrap().is_empty());
        assert!(transport_b.typed.lock().unwrap().is_empty());
        assert_eq!(
            transport_a.observations.lock().unwrap().last(),
            Some(&InputEvent::Composing { composing: false })
        );

        // Follow-up empty cancellation callbacks on Pane B emit no bytes, and dispatching
        // Space through GPUI routes solely to Pane B's installed handler as 0x20.
        window_a
            .update(&mut vis_a, |view, window, cx| {
                let input_b = view.pane_b.terminal_input.clone();
                input_b.update(cx, |input, input_cx| {
                    input.replace_text_in_range(None, "", window, input_cx);
                    input.replace_and_mark_text_in_range(None, "", None, window, input_cx);
                });
            })
            .unwrap();
        vis_a.simulate_keystrokes("space");
        assert!(transport_a.typed.lock().unwrap().is_empty());
        assert_eq!(*transport_b.typed.lock().unwrap(), vec![vec![0x20]]);

        // Switching focus back from non-composing Pane B to Pane A does not call native cancel.
        window_a
            .update(&mut vis_a, |view, window, cx| {
                view.pane_a.terminal_focus.focus(window, cx);
            })
            .unwrap();
        draw_window(&mut vis_a);
        assert_eq!(cancelled.lock().unwrap().len(), 1);

        // Normal Chinese commit in Pane A arrives once and does not invoke focus-loss native cancel.
        window_a
            .update(&mut vis_a, |view, window, cx| {
                let input_a = view.pane_a.terminal_input.clone();
                input_a.update(cx, |input, input_cx| {
                    input.replace_and_mark_text_in_range(None, "zai", Some(3..3), window, input_cx);
                    input.replace_text_in_range(None, "再", window, input_cx);
                });
            })
            .unwrap();
        draw_window(&mut vis_a);
        assert_eq!(
            *transport_a.typed.lock().unwrap(),
            vec!["再".as_bytes().to_vec()]
        );
        assert_eq!(cancelled.lock().unwrap().len(), 1);

        // Escape cancellation (empty marked text) sends zero bytes and does not invoke native cancel.
        window_a
            .update(&mut vis_a, |view, window, cx| {
                let input_a = view.pane_a.terminal_input.clone();
                input_a.update(cx, |input, input_cx| {
                    input.replace_and_mark_text_in_range(None, "zai", Some(3..3), window, input_cx);
                    input.replace_and_mark_text_in_range(None, "", None, window, input_cx);
                });
            })
            .unwrap();
        draw_window(&mut vis_a);
        assert_eq!(transport_a.typed.lock().unwrap().len(), 1);
        assert_eq!(cancelled.lock().unwrap().len(), 1);

        // Deactivating Window A by activating Window B clears Window A's marked text
        // without calling native cancel (protecting the newly active window on the shared UI thread).
        window_a
            .update(&mut vis_a, |view, window, cx| {
                let input_a = view.pane_a.terminal_input.clone();
                input_a.update(cx, |input, input_cx| {
                    input.replace_and_mark_text_in_range(None, "zai", Some(3..3), window, input_cx);
                });
            })
            .unwrap();
        draw_window(&mut vis_a);
        window_b
            .update(&mut vis_b, |_, window, _| {
                window.activate_window();
            })
            .unwrap();
        draw_window(&mut vis_a);
        assert_eq!(
            window_a
                .read_with(&vis_a, |view, cx| {
                    view.pane_a
                        .terminal_input
                        .read(cx)
                        .marked_text()
                        .map(str::to_owned)
                })
                .unwrap(),
            None
        );
        assert_eq!(
            cancelled.lock().unwrap().len(),
            1,
            "deactivating Window A must not cancel native IME on the newly active window"
        );
    }
}
