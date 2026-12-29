use gpui::{App, ClipboardItem, Keystroke};
use runner_app::terminal_ime::{self, TerminalKeyRoute};
use runner_app::terminal_paste::{image_paste_shortcut_for_target, TerminalPaste};
use runner_core::protocol::ClientError;
use runner_core::wsl_paths::ExecutionTarget;
use runner_core::Runtime;
use runner_terminal::terminal::TerminalMirror;

fn bare_ctrl_slash_bytes(terminal: &TerminalMirror, key: &Keystroke) -> Option<&'static [u8]> {
    if key.key == "/"
        && key.modifiers.control
        && !key.modifiers.alt
        && !key.modifiers.shift
        && !key.modifiers.platform
        && !key.modifiers.function
    {
        if terminal
            .mode()
            .contains(runner_terminal::TerminalModeFlags::DISAMBIGUATE_ESC_CODES)
        {
            Some(b"\x1b[47;5u")
        } else {
            Some(b"\x1f")
        }
    } else {
        None
    }
}

pub(crate) fn handle_key(
    terminal: &TerminalMirror,
    composing: bool,
    key: &Keystroke,
    option_is_meta: bool,
    cx: &mut App,
) -> Result<bool, ClientError> {
    if terminal_ime::swallows_option_copy(key, option_is_meta) {
        cx.stop_propagation();
        return Ok(false);
    }
    if terminal_ime::terminal_key_route(composing, key, option_is_meta) != TerminalKeyRoute::Raw {
        return Ok(false);
    }
    let sent = if let Some(editing) = terminal_ime::macos_editing_key(key) {
        terminal.send_key_bytes(editing.bytes, editing.kind)?;
        true
    } else if let Some(bytes) = bare_ctrl_slash_bytes(terminal, key) {
        terminal.send_key_bytes(bytes, runner_core::protocol::terminal::InputKind::Navigate)?;
        true
    } else {
        terminal.send_key(
            &key.key,
            key.modifiers.control,
            key.modifiers.alt,
            key.modifiers.shift,
            key.key_char.as_deref(),
        )?
    };
    if sent {
        terminal.scroll_to_bottom();
        cx.stop_propagation();
    }
    Ok(sent)
}

pub(crate) fn copy_selection(terminal: &TerminalMirror, cx: &mut App) -> bool {
    copy_selection_for(terminal, 0, cx)
}

pub(crate) fn copy_selection_for(
    terminal: &TerminalMirror,
    selection_id: u64,
    cx: &mut App,
) -> bool {
    // Ctrl+C copies only while text is selected; clearing it lets the next press interrupt.
    copy_selection_for_with_clear(
        terminal,
        selection_id,
        cfg!(any(windows, target_os = "linux")),
        cx,
    )
}

pub(crate) fn copy_selection_preserving_for(
    terminal: &TerminalMirror,
    selection_id: u64,
    cx: &mut App,
) -> bool {
    copy_selection_for_with_clear(terminal, selection_id, false, cx)
}

fn copy_selection_for_with_clear(
    terminal: &TerminalMirror,
    selection_id: u64,
    clear_selection: bool,
    cx: &mut App,
) -> bool {
    let Some(text) = terminal.selection_text_for(selection_id) else {
        return false;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    if clear_selection {
        terminal.clear_selection_for(selection_id);
    }
    cx.stop_propagation();
    true
}

pub(crate) fn paste(
    terminal: &TerminalMirror,
    paste: &TerminalPaste,
    runtime: Option<Runtime>,
) -> Result<(), ClientError> {
    paste_for_target(terminal, paste, runtime, &ExecutionTarget::Native)
}

pub(crate) fn paste_for_target(
    terminal: &TerminalMirror,
    paste: &TerminalPaste,
    runtime: Option<Runtime>,
    execution_target: &ExecutionTarget,
) -> Result<(), ClientError> {
    let target_windows = cfg!(windows) && execution_target.is_native();
    match paste {
        TerminalPaste::Image => {
            terminal.write_user_bytes(image_paste_shortcut_for_target(runtime, target_windows))
        }
        TerminalPaste::Text(text) => terminal.paste(text),
    }
}

pub(crate) fn paste_text_from_clipboard(
    terminal: &TerminalMirror,
    cx: &mut App,
) -> Result<(), ClientError> {
    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
        paste(terminal, &TerminalPaste::Text(text), None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use runner_app::terminal_paste::image_paste_shortcut;
    use runner_core::protocol::terminal::{
        TerminalAttachment, TerminalController, TerminalFrame, TerminalMetadata, TerminalSnapshot,
        TerminalSubscription,
    };
    use runner_core::protocol::{DaemonClient, EventSubscription, Request, Response, Transport};
    use runner_terminal::{Column, GridPoint as Point, Line, SelectionKind as SelectionType, Side};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Host {
        inputs: Mutex<Vec<Vec<u8>>>,
        observed: Mutex<Vec<runner_core::protocol::terminal::InputEvent>>,
        fail: AtomicBool,
        controller: Mutex<Option<TerminalController>>,
    }
    struct Frames;
    impl TerminalSubscription for Frames {
        fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
    }
    impl Transport for Host {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { .. } => {
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                }
                Request::terminal_observe_input { input, .. } => {
                    self.observed.lock().unwrap().push(input);
                    Ok(Response::terminal_observe_input(Ok(())))
                }
                _ => Err(ClientError::msg("unexpected request")),
            }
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
                    cols: 10,
                    rows: 2,
                    cell_width: 0,
                    cell_height: 0,
                    title_stack: Vec::new(),
                    controller: self
                        .controller
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or(TerminalController::Desktop),
                    bytes: b"first\r\nsecond\r\nthird\r\nfourth\x1b[?2004h".to_vec(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                },
                frames: Box::new(Frames),
            })
        }
        fn input(&self, _: &str, bytes: &[u8]) -> Result<(), ClientError> {
            if self.fail.load(Ordering::Relaxed) {
                return Err(ClientError::msg("injected input failure"));
            }
            self.inputs.lock().unwrap().push(bytes.to_vec());
            Ok(())
        }
    }

    fn fixture() -> (Arc<Host>, Arc<TerminalMirror>) {
        let host = Arc::new(Host::default());
        let terminal = TerminalMirror::attach(
            DaemonClient::new(host.clone()),
            "shared-input".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        (host, terminal)
    }

    struct ShortcutTerminal {
        terminal: Arc<TerminalMirror>,
        has_right_sidebar: bool,
        root_focus: gpui::FocusHandle,
        terminal_focus: gpui::FocusHandle,
        mission_terminal_focus: gpui::FocusHandle,
        sidebar_filter_focus: gpui::FocusHandle,
        start_chat_focus: gpui::FocusHandle,
        switches: usize,
        maximizes: usize,
        confirmed_start_chat: usize,
        toggle_right_sidebar: usize,
    }

    impl ShortcutTerminal {
        fn new(terminal: Arc<TerminalMirror>, cx: &mut gpui::Context<Self>) -> Self {
            Self {
                terminal,
                has_right_sidebar: false,
                root_focus: cx.focus_handle(),
                terminal_focus: cx.focus_handle(),
                mission_terminal_focus: cx.focus_handle(),
                sidebar_filter_focus: cx.focus_handle(),
                start_chat_focus: cx.focus_handle(),
                switches: 0,
                maximizes: 0,
                confirmed_start_chat: 0,
                toggle_right_sidebar: 0,
            }
        }
    }

    impl gpui::Render for ShortcutTerminal {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::prelude::*;
            let root_context = if self.has_right_sidebar {
                "Root RightSidebar"
            } else {
                "Root"
            };
            gpui::div()
                .key_context(root_context)
                .track_focus(&self.root_focus)
                .on_action(
                    cx.listener(|this, _: &crate::SwitchSidebarView, _, _| this.switches += 1),
                )
                .on_action(
                    cx.listener(|this, _: &crate::ToggleMaximizePane, _, _| this.maximizes += 1),
                )
                .on_action(cx.listener(|this, _: &crate::ToggleRightSidebar, _, _| {
                    this.toggle_right_sidebar += 1
                }))
                .child(
                    gpui::div()
                        .key_context("Terminal")
                        .track_focus(&self.terminal_focus)
                        .on_action(cx.listener(|this, _: &crate::Copy, _, cx| {
                            if !copy_selection(&this.terminal, cx) {
                                #[cfg(any(windows, target_os = "linux"))]
                                cx.propagate();
                            }
                        }))
                        .on_action(cx.listener(|this, _: &crate::CopyKeepSelection, _, cx| {
                            if !copy_selection_preserving_for(&this.terminal, 0, cx) {
                                cx.propagate();
                            }
                        }))
                        .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                            handle_key(&this.terminal, false, &event.keystroke, false, cx).unwrap();
                        })),
                )
                .child(
                    gpui::div().key_context("Mission").child(
                        gpui::div()
                            .key_context("Terminal")
                            .track_focus(&self.mission_terminal_focus)
                            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                                handle_key(&this.terminal, false, &event.keystroke, false, cx)
                                    .unwrap();
                            })),
                    ),
                )
                .child(
                    gpui::div().key_context("SidebarTeamFilter").child(
                        gpui::div()
                            .key_context("TextInput")
                            .track_focus(&self.sidebar_filter_focus),
                    ),
                )
                .child(
                    gpui::div()
                        .key_context("StartChat")
                        .track_focus(&self.start_chat_focus)
                        .on_action(cx.listener(|this, _: &crate::ConfirmStartChat, _, _| {
                            this.confirmed_start_chat += 1;
                        })),
                )
        }
    }

    #[gpui::test]
    fn ctrl_period_routes_to_the_action_or_emits_the_negotiated_terminal_bytes(
        cx: &mut TestAppContext,
    ) {
        use crate::keymap::{self, KeymapOverrides, TerminalCtrlKeys};
        let (host, terminal) = fixture();
        let mut ctrl_period = keymap::entry("switch-sidebar-view")
            .unwrap()
            .default
            .clone()
            .unwrap();
        ctrl_period.meta = false;
        ctrl_period.ctrl = true;
        let overrides = KeymapOverrides::from([("switch-sidebar-view".into(), Some(ctrl_period))]);
        let window = cx.add_window(|_, cx| ShortcutTerminal::new(terminal.clone(), cx));
        for (seq, output, expected) in [
            (1, b"\x1b[>1u".as_slice(), b"\x1b[46;5u".as_slice()),
            (2, b"\x1b[<u".as_slice(), b".".as_slice()),
        ] {
            terminal.test_feed(seq, output);
            for mode in [
                TerminalCtrlKeys::RunnerFirst,
                TerminalCtrlKeys::TerminalFirst,
            ] {
                cx.update(|cx| keymap::install_bindings(cx, &overrides, mode, false));
                window
                    .update(cx, |view, window, cx| view.terminal_focus.focus(window, cx))
                    .unwrap();
                cx.run_until_parked();
                let switches = window.read_with(cx, |view, _| view.switches).unwrap();
                host.inputs.lock().unwrap().clear();
                host.observed.lock().unwrap().clear();
                cx.simulate_keystrokes(window.into(), "ctrl-.");
                cx.run_until_parked();
                window
                    .read_with(cx, |view, _| {
                        assert_eq!(
                            view.switches,
                            switches + usize::from(mode == TerminalCtrlKeys::RunnerFirst)
                        );
                    })
                    .unwrap();
                if mode == TerminalCtrlKeys::TerminalFirst {
                    assert_eq!(*host.inputs.lock().unwrap(), [expected.to_vec()]);
                    use runner_core::protocol::terminal::{InputEvent, InputKind};
                    use runner_terminal::{
                        input_state::{InputState, InputTracker},
                        replay,
                    };
                    use std::time::{Duration, Instant};
                    let expected_kind = if seq == 1 {
                        InputKind::Navigate
                    } else {
                        InputKind::Content { text: ".".into() }
                    };
                    let observed = host.observed.lock().unwrap();
                    assert_eq!(
                        *observed,
                        [InputEvent::Key {
                            kind: expected_kind
                        }]
                    );
                    let start = Instant::now();
                    let mut term = replay::replay_bytes(80, 24, b"> ");
                    let mut tracker = InputTracker::new(start);
                    tracker.initial_observation(start);
                    tracker.observe_input(&observed[0], start, &term.screen());
                    replay::feed(&mut term, b".");
                    tracker.observe_output(start + Duration::from_millis(1), &term.screen());
                    assert_eq!(
                        tracker.latest_observation().state,
                        if seq == 1 {
                            InputState::Idle
                        } else {
                            InputState::Drafting
                        }
                    );
                } else {
                    assert!(host.inputs.lock().unwrap().is_empty());
                    assert!(host.observed.lock().unwrap().is_empty());
                }
                host.inputs.lock().unwrap().clear();
                host.observed.lock().unwrap().clear();
                let switches = window.read_with(cx, |view, _| view.switches).unwrap();
                window
                    .update(cx, |view, window, cx| view.root_focus.focus(window, cx))
                    .unwrap();
                cx.simulate_keystrokes(window.into(), "ctrl-.");
                window
                    .read_with(cx, |view, _| assert_eq!(view.switches, switches + 1))
                    .unwrap();
                assert!(host.inputs.lock().unwrap().is_empty());
                assert!(host.observed.lock().unwrap().is_empty());
            }
        }
    }

    #[gpui::test]
    fn toggle_right_sidebar_chord_reaches_live_terminals_and_keeps_mission_and_archived_scope(
        cx: &mut TestAppContext,
    ) {
        use crate::keymap::{self, KeyCombo, KeymapOverrides, TerminalCtrlKeys};

        let (host, terminal) = fixture();
        let window = cx.add_window(|_, cx| ShortcutTerminal::new(terminal.clone(), cx));

        // 1. Bare Ctrl+/ (Windows/Linux default; custom binding on macOS) emits legacy 0x1f
        //    or Kitty ESC[47;5u into live terminals in BOTH Ctrl modes, and into mission
        //    terminals under TerminalFirst, with zero bytes when handled by Mission under
        //    RunnerFirst. Root and left-sidebar focus toggle ONLY when RightSidebar is active.
        let default_combo = keymap::entry("toggle-right-sidebar")
            .unwrap()
            .default
            .clone()
            .unwrap();
        let default_key = keymap::binding_strings(&default_combo)[0].clone();
        let ctrl_slash = KeyCombo {
            meta: false,
            ctrl: true,
            alt: false,
            shift: false,
            code: "Slash".into(),
            label: None,
            shift_optional: false,
        };
        let ctrl_slash_overrides =
            KeymapOverrides::from([("toggle-right-sidebar".into(), Some(ctrl_slash))]);

        for (seq, output, expected_ctrl_slash) in [
            (1, b"\x1b[>1u".as_slice(), b"\x1b[47;5u".as_slice()),
            (2, b"\x1b[<u".as_slice(), b"\x1f".as_slice()),
        ] {
            terminal.test_feed(seq, output);
            for mode in [
                TerminalCtrlKeys::RunnerFirst,
                TerminalCtrlKeys::TerminalFirst,
            ] {
                cx.update(|cx| {
                    keymap::install_bindings(cx, &ctrl_slash_overrides, mode, false);
                });

                // Live route (Root without RightSidebar): terminal receives Ctrl+/ bytes;
                // root and sidebar filter focus do not dispatch ToggleRightSidebar.
                window
                    .update(cx, |view, window, cx| {
                        view.has_right_sidebar = false;
                        view.terminal_focus.focus(window, cx);
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let before = window
                    .read_with(cx, |view, _| view.toggle_right_sidebar)
                    .unwrap();
                host.inputs.lock().unwrap().clear();
                cx.simulate_keystrokes(window.into(), "ctrl-/");
                cx.run_until_parked();
                assert_eq!(
                    window
                        .read_with(cx, |view, _| view.toggle_right_sidebar)
                        .unwrap(),
                    before,
                    "live terminal must not dispatch ToggleRightSidebar ({mode:?})"
                );
                assert_eq!(
                    *host.inputs.lock().unwrap(),
                    [expected_ctrl_slash.to_vec()],
                    "live terminal must emit Ctrl+/ PTY bytes ({mode:?}, seq={seq})"
                );

                for focus_sidebar in [false, true] {
                    window
                        .update(cx, |view, window, cx| {
                            if focus_sidebar {
                                view.sidebar_filter_focus.focus(window, cx);
                            } else {
                                view.root_focus.focus(window, cx);
                            }
                        })
                        .unwrap();
                    cx.run_until_parked();
                    host.inputs.lock().unwrap().clear();
                    cx.simulate_keystrokes(window.into(), "ctrl-/");
                    cx.run_until_parked();
                    assert_eq!(
                        window
                            .read_with(cx, |view, _| view.toggle_right_sidebar)
                            .unwrap(),
                        before,
                        "live root/sidebar focus must not dispatch ToggleRightSidebar"
                    );
                    assert!(host.inputs.lock().unwrap().is_empty());
                }

                // Mission/Archive route (Root RightSidebar): mission terminal handles in
                // RunnerFirst (zero PTY bytes) and emits Ctrl+/ bytes in TerminalFirst;
                // root and sidebar filter focus toggle in BOTH modes.
                window
                    .update(cx, |view, window, cx| {
                        view.has_right_sidebar = true;
                        view.mission_terminal_focus.focus(window, cx);
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let before = window
                    .read_with(cx, |view, _| view.toggle_right_sidebar)
                    .unwrap();
                host.inputs.lock().unwrap().clear();
                cx.simulate_keystrokes(window.into(), "ctrl-/");
                cx.run_until_parked();
                if mode == TerminalCtrlKeys::RunnerFirst {
                    assert_eq!(
                        window
                            .read_with(cx, |view, _| view.toggle_right_sidebar)
                            .unwrap(),
                        before + 1
                    );
                    assert!(host.inputs.lock().unwrap().is_empty());
                } else {
                    assert_eq!(
                        window
                            .read_with(cx, |view, _| view.toggle_right_sidebar)
                            .unwrap(),
                        before
                    );
                    assert_eq!(
                        *host.inputs.lock().unwrap(),
                        [expected_ctrl_slash.to_vec()],
                        "mission terminal under TerminalFirst must emit Ctrl+/ bytes (seq={seq})"
                    );
                }

                for focus_sidebar in [false, true] {
                    window
                        .update(cx, |view, window, cx| {
                            if focus_sidebar {
                                view.sidebar_filter_focus.focus(window, cx);
                            } else {
                                view.root_focus.focus(window, cx);
                            }
                        })
                        .unwrap();
                    cx.run_until_parked();
                    let before = window
                        .read_with(cx, |view, _| view.toggle_right_sidebar)
                        .unwrap();
                    host.inputs.lock().unwrap().clear();
                    cx.simulate_keystrokes(window.into(), "ctrl-/");
                    cx.run_until_parked();
                    assert_eq!(
                        window
                            .read_with(cx, |view, _| view.toggle_right_sidebar)
                            .unwrap(),
                        before + 1,
                        "sidebar/root focus on RightSidebar route must toggle ({mode:?})"
                    );
                    assert!(host.inputs.lock().unwrap().is_empty());
                }
            }
        }

        // 2. Modified Ctrl+/ variants, Cmd+/, and composing IME are left untouched by the
        //    bare Ctrl+/ path.
        terminal.test_feed(3, b"\x1b[<u");
        cx.update(|cx| {
            for (composing, keystroke) in [
                (true, "ctrl-/"),
                (false, "ctrl-shift-/"),
                (false, "ctrl-alt-/"),
                (false, "cmd-/"),
            ] {
                host.inputs.lock().unwrap().clear();
                let ks = Keystroke::parse(keystroke).unwrap();
                assert!(
                    !handle_key(&terminal, composing, &ks, false, cx).unwrap(),
                    "{keystroke} (composing={composing}) must not be handled by bare Ctrl+/"
                );
                assert!(host.inputs.lock().unwrap().is_empty());
            }
        });

        // 3. A custom bare-Ctrl binding (Ctrl+J) emits PTY bytes in live terminals in BOTH modes,
        //    toggles Mission under RunnerFirst, emits in Mission under TerminalFirst, and toggles
        //    root focus on a RightSidebar route in both modes.
        let ctrl_j = KeyCombo {
            meta: false,
            ctrl: true,
            alt: false,
            shift: false,
            code: "KeyJ".into(),
            label: None,
            shift_optional: false,
        };
        let ctrl_j_overrides =
            KeymapOverrides::from([("toggle-right-sidebar".into(), Some(ctrl_j))]);

        for (seq, output, expected_ctrl_j) in [
            (4, b"\x1b[>1u".as_slice(), b"\x1b[106;5u".as_slice()),
            (5, b"\x1b[<u".as_slice(), b"\x0a".as_slice()),
        ] {
            terminal.test_feed(seq, output);
            for mode in [
                TerminalCtrlKeys::RunnerFirst,
                TerminalCtrlKeys::TerminalFirst,
            ] {
                cx.update(|cx| {
                    keymap::install_bindings(cx, &ctrl_j_overrides, mode, false);
                });

                window
                    .update(cx, |view, window, cx| {
                        view.has_right_sidebar = false;
                        view.terminal_focus.focus(window, cx);
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let before = window
                    .read_with(cx, |view, _| view.toggle_right_sidebar)
                    .unwrap();
                host.inputs.lock().unwrap().clear();
                cx.simulate_keystrokes(window.into(), "ctrl-j");
                cx.run_until_parked();
                assert_eq!(
                    window
                        .read_with(cx, |view, _| view.toggle_right_sidebar)
                        .unwrap(),
                    before,
                    "live terminal must not dispatch ToggleRightSidebar ({mode:?})"
                );
                assert_eq!(
                    *host.inputs.lock().unwrap(),
                    [expected_ctrl_j.to_vec()],
                    "live terminal must receive Ctrl+J PTY bytes ({mode:?}, seq={seq})"
                );

                window
                    .update(cx, |view, window, cx| {
                        view.has_right_sidebar = true;
                        view.mission_terminal_focus.focus(window, cx);
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let before = window
                    .read_with(cx, |view, _| view.toggle_right_sidebar)
                    .unwrap();
                host.inputs.lock().unwrap().clear();
                cx.simulate_keystrokes(window.into(), "ctrl-j");
                cx.run_until_parked();
                if mode == TerminalCtrlKeys::RunnerFirst {
                    assert_eq!(
                        window
                            .read_with(cx, |view, _| view.toggle_right_sidebar)
                            .unwrap(),
                        before + 1
                    );
                    assert!(host.inputs.lock().unwrap().is_empty());
                } else {
                    assert_eq!(
                        window
                            .read_with(cx, |view, _| view.toggle_right_sidebar)
                            .unwrap(),
                        before
                    );
                    assert_eq!(*host.inputs.lock().unwrap(), [expected_ctrl_j.to_vec()]);
                }

                window
                    .update(cx, |view, window, cx| view.root_focus.focus(window, cx))
                    .unwrap();
                cx.run_until_parked();
                let before = window
                    .read_with(cx, |view, _| view.toggle_right_sidebar)
                    .unwrap();
                cx.simulate_keystrokes(window.into(), "ctrl-j");
                cx.run_until_parked();
                assert_eq!(
                    window
                        .read_with(cx, |view, _| view.toggle_right_sidebar)
                        .unwrap(),
                    before + 1
                );
            }
        }

        // 4. Platform default binding and macOS line-editing rebind:
        //    on macOS, default Cmd+/ is not consumed and emits no bytes in live terminals,
        //    while custom Cmd+Left still reaches a live terminal as ^A and toggles RightSidebar.
        cx.update(|cx| {
            keymap::install_bindings(
                cx,
                &KeymapOverrides::new(),
                TerminalCtrlKeys::RunnerFirst,
                false,
            );
        });
        window
            .update(cx, |view, window, cx| {
                view.has_right_sidebar = false;
                view.terminal_focus.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let before = window
            .read_with(cx, |view, _| view.toggle_right_sidebar)
            .unwrap();
        host.inputs.lock().unwrap().clear();
        cx.simulate_keystrokes(window.into(), &default_key);
        cx.run_until_parked();
        assert_eq!(
            window
                .read_with(cx, |view, _| view.toggle_right_sidebar)
                .unwrap(),
            before
        );
        #[cfg(target_os = "macos")]
        assert!(host.inputs.lock().unwrap().is_empty());
        #[cfg(any(windows, target_os = "linux"))]
        assert_eq!(*host.inputs.lock().unwrap(), [b"\x1f".to_vec()]);

        window
            .update(cx, |view, window, cx| {
                view.has_right_sidebar = true;
                view.root_focus.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), &default_key);
        cx.run_until_parked();
        assert_eq!(
            window
                .read_with(cx, |view, _| view.toggle_right_sidebar)
                .unwrap(),
            before + 1
        );

        #[cfg(target_os = "macos")]
        {
            let cmd_left = KeyCombo {
                meta: true,
                ctrl: false,
                alt: false,
                shift: false,
                code: "ArrowLeft".into(),
                label: None,
                shift_optional: false,
            };
            let cmd_left_overrides =
                KeymapOverrides::from([("toggle-right-sidebar".into(), Some(cmd_left))]);
            cx.update(|cx| {
                keymap::install_bindings(
                    cx,
                    &cmd_left_overrides,
                    TerminalCtrlKeys::RunnerFirst,
                    false,
                );
            });
            window
                .update(cx, |view, window, cx| {
                    view.has_right_sidebar = false;
                    view.terminal_focus.focus(window, cx);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            let before = window
                .read_with(cx, |view, _| view.toggle_right_sidebar)
                .unwrap();
            host.inputs.lock().unwrap().clear();
            cx.simulate_keystrokes(window.into(), "cmd-left");
            cx.run_until_parked();
            assert_eq!(
                window
                    .read_with(cx, |view, _| view.toggle_right_sidebar)
                    .unwrap(),
                before
            );
            assert_eq!(*host.inputs.lock().unwrap(), [b"\x01".to_vec()]);

            window
                .update(cx, |view, window, cx| {
                    view.has_right_sidebar = true;
                    view.root_focus.focus(window, cx);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            cx.simulate_keystrokes(window.into(), "cmd-left");
            cx.run_until_parked();
            assert_eq!(
                window
                    .read_with(cx, |view, _| view.toggle_right_sidebar)
                    .unwrap(),
                before + 1
            );
        }

        // 5. Unbound toggle-right-sidebar fires nowhere.
        let unbound = KeymapOverrides::from([("toggle-right-sidebar".into(), None)]);
        cx.update(|cx| {
            keymap::install_bindings(cx, &unbound, TerminalCtrlKeys::RunnerFirst, false);
        });
        window
            .update(cx, |view, window, cx| {
                view.has_right_sidebar = true;
                view.root_focus.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let before = window
            .read_with(cx, |view, _| view.toggle_right_sidebar)
            .unwrap();
        cx.simulate_keystrokes(window.into(), &default_key);
        cx.run_until_parked();
        assert_eq!(
            window
                .read_with(cx, |view, _| view.toggle_right_sidebar)
                .unwrap(),
            before
        );
    }

    #[gpui::test]
    fn shared_key_handler_preserves_ime_meta_scroll_and_errors(cx: &mut TestAppContext) {
        let (host, terminal) = fixture();
        terminal.scroll_local(1);
        assert!(terminal.scroll_state().display_offset > 0);
        cx.update(|cx| {
            for (composing, mut key, meta) in [
                (true, Keystroke::parse("enter").unwrap(), true),
                (false, Keystroke::parse("a").unwrap(), true),
                (false, Keystroke::parse("alt-c").unwrap(), true),
                (false, Keystroke::parse("alt-b").unwrap(), false),
            ] {
                if key.key == "b" {
                    key.key_char = Some("∫".into());
                }
                assert!(!handle_key(&terminal, composing, &key, meta, cx).unwrap());
            }
            let mut shortcut = Keystroke::parse("c").unwrap();
            shortcut.modifiers.platform = true;
            assert!(!handle_key(&terminal, false, &shortcut, true, cx).unwrap());
            assert!(host.inputs.lock().unwrap().is_empty());
            assert!(terminal.scroll_state().display_offset > 0);
            assert!(handle_key(
                &terminal,
                false,
                &Keystroke::parse("alt-b").unwrap(),
                true,
                cx,
            )
            .unwrap());
            assert!(*host.inputs.lock().unwrap() == vec![b"\x1bb".to_vec()]);
            assert_eq!(terminal.scroll_state().display_offset, 0);
            terminal.scroll_local(1);
            host.fail.store(true, Ordering::Relaxed);
            let result = handle_key(
                &terminal,
                false,
                &Keystroke::parse("enter").unwrap(),
                true,
                cx,
            );
            assert!(result.is_err());
            assert!(terminal.scroll_state().display_offset > 0);
            assert_eq!(host.inputs.lock().unwrap().len(), 1);
        });
    }

    #[gpui::test]
    fn shared_copy_and_paste_keep_selection_text_brackets_and_image_shortcuts(
        cx: &mut TestAppContext,
    ) {
        let (host, terminal) = fixture();
        cx.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
            assert!(!copy_selection(&terminal, cx));
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("unchanged")
            );
            assert!(host.inputs.lock().unwrap().is_empty());
            terminal.start_selection(
                SelectionType::Simple,
                Point::new(Line(0), Column(0)),
                Side::Left,
            );
            terminal.update_selection(Point::new(Line(0), Column(4)), Side::Right);
            let selected = terminal.selection_text().unwrap();
            assert!(copy_selection(&terminal, cx));
            assert!(cx.read_from_clipboard().unwrap().text() == Some(selected.clone()));
            paste_text_from_clipboard(&terminal, cx).unwrap();
            assert!(
                host.inputs.lock().unwrap()[0]
                    == format!("\x1b[200~{selected}\x1b[201~").as_bytes()
            );
            assert!(terminal.selection_text().is_none());
            paste(&terminal, &TerminalPaste::Image, Some(Runtime::ClaudeCode)).unwrap();
            assert!(
                host.inputs.lock().unwrap()[1] == image_paste_shortcut(Some(Runtime::ClaudeCode))
            );
            host.fail.store(true, Ordering::Relaxed);
            assert!(paste_text_from_clipboard(&terminal, cx).is_err());
            assert!(paste(&terminal, &TerminalPaste::Image, None).is_err());
        });
    }

    #[gpui::test]
    fn copy_clears_the_selection_on_windows_and_linux_so_the_next_ctrl_c_interrupts(
        cx: &mut TestAppContext,
    ) {
        let (host, terminal) = fixture();
        cx.update(|cx| {
            terminal.start_selection(
                SelectionType::Simple,
                Point::new(Line(0), Column(0)),
                Side::Left,
            );
            terminal.update_selection(Point::new(Line(0), Column(4)), Side::Right);
            let selected = terminal.selection_text().unwrap();
            assert!(copy_selection(&terminal, cx));
            assert_eq!(
                cx.read_from_clipboard().unwrap().text(),
                Some(selected.clone())
            );
            if cfg!(any(windows, target_os = "linux")) {
                assert_eq!(terminal.selection_text(), None);
                assert!(!copy_selection(&terminal, cx));
                let ctrl_c = Keystroke::parse("ctrl-c").unwrap();
                assert!(handle_key(&terminal, false, &ctrl_c, false, cx).unwrap());
                assert_eq!(host.inputs.lock().unwrap().last().unwrap(), b"\x03");
            } else {
                assert_eq!(terminal.selection_text(), Some(selected));
                assert!(host.inputs.lock().unwrap().is_empty());
            }

            // Written interior spaces copy as `"   "`, whereas unwritten cells
            // past end of line and same-side zero-width drags return `false`
            // so Windows/Linux Ctrl+C falls through to `\x03`.
            terminal.test_feed(1, b"\x1b[2J\x1b[Habc   D");
            terminal.start_selection(
                SelectionType::Simple,
                Point::new(Line(0), Column(3)),
                Side::Left,
            );
            terminal.update_selection(Point::new(Line(0), Column(5)), Side::Right);
            cx.write_to_clipboard(ClipboardItem::new_string("before-spaces".into()));
            assert!(copy_selection(&terminal, cx));
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("   ".into()),
                "explicitly written interior spaces must copy as spaces"
            );

            terminal.start_selection(
                SelectionType::Simple,
                Point::new(Line(0), Column(8)),
                Side::Left,
            );
            terminal.update_selection(Point::new(Line(0), Column(12)), Side::Right);
            cx.write_to_clipboard(ClipboardItem::new_string("keep-unwritten".into()));
            assert!(
                !copy_selection(&terminal, cx),
                "unwritten cells past end of line must not consume Copy"
            );
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("keep-unwritten".into())
            );

            // Same-side zero-width drag during a DEC 2026 hold resolves to
            // `false` immediately without releasing the hold.
            let t0 = std::time::Instant::now() + std::time::Duration::from_secs(30);
            terminal.start_selection(
                SelectionType::Simple,
                Point::new(Line(0), Column(1)),
                Side::Left,
            );
            terminal.test_feed_at(2, b"\x1b[?2026h", t0);
            terminal.update_selection(Point::new(Line(0), Column(1)), Side::Left);
            cx.write_to_clipboard(ClipboardItem::new_string("keep-zw".into()));
            assert!(!copy_selection(&terminal, cx));
            assert!(terminal.is_render_held());
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("keep-zw".into())
            );
            terminal.test_feed_at(3, b"\x1b[?2026l", t0 + std::time::Duration::from_millis(10));
            assert!(!terminal.is_render_held());
        });
    }

    #[gpui::test]
    fn macos_editing_chords_send_control_bytes_or_yield_to_user_overrides(cx: &mut TestAppContext) {
        use crate::keymap::{self, KeymapOverrides, TerminalCtrlKeys};
        use runner_core::protocol::terminal::{InputEvent, InputKind};

        let (host, terminal) = fixture();
        let window = cx.add_window(|_, cx| ShortcutTerminal::new(terminal.clone(), cx));
        cx.update(|cx| {
            keymap::install_bindings(
                cx,
                &KeymapOverrides::new(),
                TerminalCtrlKeys::RunnerFirst,
                false,
            )
        });
        window
            .update(cx, |view, window, cx| view.terminal_focus.focus(window, cx))
            .unwrap();
        cx.run_until_parked();

        // Chords write the exact control bytes across primary, alt screen, and kitty modes.
        for (seq, output) in [
            (1, b"".as_slice()),
            (2, b"\x1b[?1049h\x1b[?1h\x1b[>1u".as_slice()),
        ] {
            if !output.is_empty() {
                terminal.test_feed(seq, output);
            }
            for (chord, expected_bytes, expected_kind) in [
                ("cmd-left", b"\x01".as_slice(), InputKind::Navigate),
                ("cmd-right", b"\x05".as_slice(), InputKind::Navigate),
                ("cmd-backspace", b"\x15".as_slice(), InputKind::Edit),
            ] {
                host.inputs.lock().unwrap().clear();
                host.observed.lock().unwrap().clear();
                terminal.scroll_local(1);
                terminal.start_selection(
                    SelectionType::Simple,
                    Point::new(Line(0), Column(0)),
                    Side::Left,
                );
                terminal.update_selection(Point::new(Line(0), Column(3)), Side::Right);

                cx.simulate_keystrokes(window.into(), chord);
                cx.run_until_parked();

                if cfg!(target_os = "macos") {
                    assert_eq!(
                        *host.inputs.lock().unwrap(),
                        [expected_bytes.to_vec()],
                        "{chord} seq={seq}"
                    );
                    assert_eq!(
                        *host.observed.lock().unwrap(),
                        [InputEvent::Key {
                            kind: expected_kind
                        }],
                        "{chord} seq={seq}"
                    );
                    assert_eq!(terminal.scroll_state().display_offset, 0, "{chord}");
                    assert!(terminal.selection_text().is_none(), "{chord}");
                } else {
                    assert!(host.inputs.lock().unwrap().is_empty(), "{chord}");
                    assert!(host.observed.lock().unwrap().is_empty(), "{chord}");
                    if seq == 1 {
                        assert!(terminal.scroll_state().display_offset > 0, "{chord}");
                    }
                }
            }
        }
        terminal.test_feed(3, b"\x1b[?1049l\x1b[?1l\x1b[<u");

        // Other cmd chords and modified variants still route to the app, not the terminal.
        let default_switch = keymap::binding_strings(
            keymap::entry("switch-sidebar-view")
                .unwrap()
                .default
                .as_ref()
                .unwrap(),
        )[0]
        .clone();
        for chord in [
            default_switch.as_str(),
            "cmd-.",
            "cmd-k",
            "shift-cmd-left",
            "alt-cmd-right",
            "ctrl-cmd-backspace",
        ] {
            host.inputs.lock().unwrap().clear();
            let switches = window.read_with(cx, |view, _| view.switches).unwrap();
            cx.simulate_keystrokes(window.into(), chord);
            cx.run_until_parked();
            assert!(host.inputs.lock().unwrap().is_empty(), "{chord}");
            if chord == default_switch {
                window
                    .read_with(cx, |view, _| assert_eq!(view.switches, switches + 1))
                    .unwrap();
            }
        }

        // A Runner shortcut rebound to any of these chords wins over the terminal key.
        for chord in ["cmd-left", "cmd-right", "cmd-backspace"] {
            let override_combo =
                keymap::combo_from_keystroke(&Keystroke::parse(chord).unwrap()).unwrap();
            let overrides =
                KeymapOverrides::from([("switch-sidebar-view".into(), Some(override_combo))]);
            cx.update(|cx| {
                keymap::install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false)
            });
            host.inputs.lock().unwrap().clear();
            host.observed.lock().unwrap().clear();
            let switches = window.read_with(cx, |view, _| view.switches).unwrap();
            cx.simulate_keystrokes(window.into(), chord);
            cx.run_until_parked();
            window
                .read_with(cx, |view, _| assert_eq!(view.switches, switches + 1))
                .unwrap();
            assert!(host.inputs.lock().unwrap().is_empty(), "{chord}");
            assert!(host.observed.lock().unwrap().is_empty(), "{chord}");
        }

        // Write errors propagate without scrolling, and non-desktop control suppresses writes.
        #[cfg(target_os = "macos")]
        {
            terminal.scroll_local(1);
            assert!(terminal.scroll_state().display_offset > 0);
            host.fail.store(true, Ordering::Relaxed);
            cx.update(|cx| {
                let err = handle_key(
                    &terminal,
                    false,
                    &Keystroke::parse("cmd-backspace").unwrap(),
                    false,
                    cx,
                );
                assert!(err.is_err());
                assert!(terminal.scroll_state().display_offset > 0);
            });

            let non_desktop_host = Arc::new(Host {
                controller: Mutex::new(Some(TerminalController::None)),
                ..Default::default()
            });
            let non_desktop = TerminalMirror::attach(
                DaemonClient::new(non_desktop_host.clone()),
                "shared-input-none".into(),
                Arc::new(|| {}),
            )
            .unwrap();
            cx.update(|cx| {
                for chord in ["cmd-left", "cmd-right", "cmd-backspace"] {
                    assert!(handle_key(
                        &non_desktop,
                        false,
                        &Keystroke::parse(chord).unwrap(),
                        false,
                        cx
                    )
                    .unwrap());
                }
            });
            assert!(non_desktop_host.inputs.lock().unwrap().is_empty());
            assert!(non_desktop_host.observed.lock().unwrap().is_empty());
        }
    }

    #[gpui::test]
    fn ctrl_enter_reaches_focused_terminal_without_stealing_runner_enter_bindings(
        cx: &mut TestAppContext,
    ) {
        use crate::keymap::{self, KeymapOverrides, TerminalCtrlKeys};
        use runner_core::protocol::terminal::{InputEvent, InputKind};

        let (host, terminal) = fixture();
        let window = cx.add_window(|_, cx| ShortcutTerminal::new(terminal.clone(), cx));
        cx.update(|cx| {
            keymap::install_bindings(
                cx,
                &KeymapOverrides::new(),
                TerminalCtrlKeys::RunnerFirst,
                false,
            )
        });

        // Focused terminal sends CSI 13;5u under Kitty disambiguate and LF in legacy mode,
        // without triggering StartChat's ConfirmStartChat binding.
        for (seq, output, expected) in [
            (1, b"\x1b[>5u".as_slice(), b"\x1b[13;5u".as_slice()),
            (2, b"\x1b[<u".as_slice(), b"\n".as_slice()),
        ] {
            terminal.test_feed(seq, output);
            window
                .update(cx, |view, window, cx| view.terminal_focus.focus(window, cx))
                .unwrap();
            cx.run_until_parked();
            host.inputs.lock().unwrap().clear();
            host.observed.lock().unwrap().clear();
            cx.simulate_keystrokes(window.into(), "ctrl-enter");
            cx.run_until_parked();
            assert_eq!(
                *host.inputs.lock().unwrap(),
                [expected.to_vec()],
                "seq={seq}"
            );
            assert_eq!(
                *host.observed.lock().unwrap(),
                [InputEvent::Key {
                    kind: InputKind::Navigate
                }],
                "seq={seq}"
            );
            window
                .read_with(cx, |view, _| assert_eq!(view.confirmed_start_chat, 0))
                .unwrap();
        }

        // ToggleMaximizePane's default chord still fires while a terminal has focus.
        let maximize_chord = keymap::platform_default("shift-cmd-enter");
        host.inputs.lock().unwrap().clear();
        cx.simulate_keystrokes(window.into(), &maximize_chord);
        cx.run_until_parked();
        window
            .read_with(cx, |view, _| assert_eq!(view.maximizes, 1))
            .unwrap();
        assert!(host.inputs.lock().unwrap().is_empty());

        // StartChat's ConfirmStartChat binding still fires in StartChat context.
        let confirm_chord = keymap::platform_default("cmd-enter");
        window
            .update(cx, |view, window, cx| {
                view.start_chat_focus.focus(window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        host.inputs.lock().unwrap().clear();
        cx.simulate_keystrokes(window.into(), &confirm_chord);
        cx.run_until_parked();
        window
            .read_with(cx, |view, _| assert_eq!(view.confirmed_start_chat, 1))
            .unwrap();
        assert!(host.inputs.lock().unwrap().is_empty());

        // A user shortcut explicitly rebound to ctrl-enter follows TerminalCtrlKeys.
        let ctrl_enter_combo =
            keymap::combo_from_keystroke(&Keystroke::parse("ctrl-enter").unwrap()).unwrap();
        let overrides =
            KeymapOverrides::from([("switch-sidebar-view".into(), Some(ctrl_enter_combo))]);
        terminal.test_feed(3, b"\x1b[>1u");
        for mode in [
            TerminalCtrlKeys::RunnerFirst,
            TerminalCtrlKeys::TerminalFirst,
        ] {
            cx.update(|cx| keymap::install_bindings(cx, &overrides, mode, false));
            window
                .update(cx, |view, window, cx| view.terminal_focus.focus(window, cx))
                .unwrap();
            cx.run_until_parked();
            let switches = window.read_with(cx, |view, _| view.switches).unwrap();
            host.inputs.lock().unwrap().clear();
            cx.simulate_keystrokes(window.into(), "ctrl-enter");
            cx.run_until_parked();
            window
                .read_with(cx, |view, _| {
                    assert_eq!(
                        view.switches,
                        switches + usize::from(mode == TerminalCtrlKeys::RunnerFirst)
                    );
                })
                .unwrap();
            if mode == TerminalCtrlKeys::TerminalFirst {
                assert_eq!(*host.inputs.lock().unwrap(), [b"\x1b[13;5u".to_vec()]);
            } else {
                assert!(host.inputs.lock().unwrap().is_empty());
            }
        }
    }

    #[gpui::test]
    fn copy_during_dec_2026_reopens_returns_live_text_synchronously_and_preserves_paste_and_ctrl_c_order(
        cx: &mut TestAppContext,
    ) {
        use std::time::{Duration, Instant};

        // 1. Copy completes synchronously both outside a hold and during an
        //    open DEC 2026 hold kept alive by four repeated DECSET ?2026
        //    begins 65 ms apart (driven on a future clock so OS wall time
        //    cannot expire the 150 ms hold), returning live grid text
        //    immediately while the hold and published frame stay frozen.
        let (_, terminal) = fixture();
        let _view = terminal.view();
        terminal.test_feed(1, b"\x1b[2J\x1b[Hhello 1234");
        terminal.start_selection(
            SelectionType::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        terminal.update_selection(Point::new(Line(0), Column(4)), Side::Right);

        cx.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("stale".into()));
            assert!(copy_selection(&terminal, cx));
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("hello".into()),
                "synchronous Copy outside a hold must immediately populate the clipboard"
            );
        });

        // Four repeated DECSET ?2026 reopens 65 ms apart (260 ms total) while
        // live output overwrites the selected row: Copy returns immediately with
        // the live text without releasing the hold or updating the frozen frame.
        terminal.start_selection(
            SelectionType::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        terminal.update_selection(Point::new(Line(0), Column(4)), Side::Right);
        let t0 = Instant::now() + Duration::from_secs(30);
        terminal.test_feed_at(2, b"\x1b[?2026h\x1b[1;1HLIVE!\x1b[2;1Hmid-hold", t0);
        assert!(terminal.is_render_held());
        let initial_deadline = terminal.sync_state().0.expect("hold deadline armed");
        assert_eq!(
            terminal.viewport_snapshot().view().row_to_string(Line(0)),
            "hello 1234",
            "published display must remain frozen on pre-hold frame"
        );

        for (step, seq) in (3u64..=6).enumerate() {
            terminal.test_feed_at(
                seq,
                b"\x1b[?2026h",
                t0 + Duration::from_millis(65 * (step as u64 + 1)),
            );
        }
        let extended_deadline = initial_deadline + Duration::from_millis(260);
        assert!(
            terminal.is_render_held(),
            "hold must still be active after four 65 ms reopens"
        );
        assert_eq!(
            terminal.sync_state().0,
            Some(extended_deadline),
            "four 65 ms reopens must extend the hold deadline by 260 ms"
        );
        cx.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("stale".into()));
            assert!(copy_selection(&terminal, cx));
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("LIVE!".into()),
                "synchronous Copy during hold must immediately return live grid text"
            );
        });
        assert!(
            terminal.is_render_held(),
            "Copy must not release the active DEC 2026 hold"
        );
        assert_eq!(
            terminal.sync_state().0,
            Some(extended_deadline),
            "Copy must not alter the active DEC 2026 hold deadline"
        );
        assert_eq!(
            terminal.viewport_snapshot().view().row_to_string(Line(0)),
            "hello 1234",
            "published display must stay frozen after synchronous Copy"
        );
        terminal.test_feed_at(7, b"\x1b[?2026l", t0 + Duration::from_millis(265));
        assert!(!terminal.is_render_held());
        assert_eq!(terminal.sync_state().0, None);
        assert_eq!(
            terminal.viewport_snapshot().view().row_to_string(Line(0)),
            "LIVE! 1234",
            "published display must update once the DEC 2026 hold closes"
        );
        assert_eq!(
            terminal.viewport_snapshot().view().row_to_string(Line(1)),
            "mid-hold"
        );

        // 2. Copy-then-Paste-then-Enter during a DEC 2026 hold (both same-pane
        //    and cross-pane) immediately puts the freshly copied text followed
        //    by Enter in the PTY in natural order, as on `main`.
        for cross_pane in [false, true] {
            let (src_host, src) = fixture();
            let (dst_host, dst) = if cross_pane {
                fixture()
            } else {
                (Arc::clone(&src_host), Arc::clone(&src))
            };
            src.test_feed(1, b"\x1b[2J\x1b[Hfresh\r\nworld");
            if cross_pane {
                dst.test_feed(1, b"\x1b[2J\x1b[Hhello\r\nworld");
            }
            src.start_selection(
                SelectionType::Simple,
                Point::new(Line(0), Column(0)),
                Side::Left,
            );
            src.update_selection(Point::new(Line(0), Column(4)), Side::Right);
            let t_paste = Instant::now() + Duration::from_secs(30);
            src.test_feed_at(2, b"\x1b[?2026h", t_paste);
            assert!(src.is_render_held());

            cx.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("old".into()));
                assert!(copy_selection(&src, cx));
                paste_text_from_clipboard(&dst, cx).unwrap();
                assert!(
                    handle_key(&dst, false, &Keystroke::parse("enter").unwrap(), false, cx,)
                        .unwrap()
                );
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some("fresh".into()),
                    "cross_pane={cross_pane}"
                );
            });
            assert_eq!(
                *dst_host.inputs.lock().unwrap(),
                vec![b"\x1b[200~fresh\x1b[201~".to_vec(), b"\r".to_vec()],
                "cross_pane={cross_pane}: Paste must read fresh clipboard ahead of Enter"
            );
            assert!(src.is_render_held());
            src.test_feed_at(3, b"\x1b[?2026l", t_paste + Duration::from_millis(10));
            assert!(!src.is_render_held());
        }

        // 3. Ctrl+C ordering and newer-selection preservation during a hold
        //    match `main`: empty Ctrl+C sends `\x03` immediately ahead of Paste
        //    and Enter, and selecting `"world"` after Ctrl+C or Enter keeps
        //    `"world"` selected across hold release.
        for ctrl_empty in [true, false] {
            let (host, term) = fixture();
            term.test_feed(1, b"\x1b[2J\x1b[Hhello\r\nworld");
            if !ctrl_empty {
                term.start_selection(
                    SelectionType::Simple,
                    Point::new(Line(0), Column(0)),
                    Side::Left,
                );
                term.update_selection(Point::new(Line(0), Column(4)), Side::Right);
            }
            let t_ctrl = Instant::now() + Duration::from_secs(30);
            term.test_feed_at(2, b"\x1b[?2026h", t_ctrl);
            assert!(term.is_render_held());
            cx.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("old".into()));
                if !copy_selection(&term, cx) {
                    assert!(handle_key(
                        &term,
                        false,
                        &Keystroke::parse("ctrl-c").unwrap(),
                        false,
                        cx,
                    )
                    .unwrap());
                    paste_text_from_clipboard(&term, cx).unwrap();
                    assert!(handle_key(
                        &term,
                        false,
                        &Keystroke::parse("enter").unwrap(),
                        false,
                        cx,
                    )
                    .unwrap());
                } else {
                    assert!(handle_key(
                        &term,
                        false,
                        &Keystroke::parse("enter").unwrap(),
                        false,
                        cx,
                    )
                    .unwrap());
                }
            });
            term.start_selection(
                SelectionType::Simple,
                Point::new(Line(1), Column(0)),
                Side::Left,
            );
            term.update_selection(Point::new(Line(1), Column(4)), Side::Right);
            assert!(term.is_render_held());
            term.test_feed_at(3, b"\x1b[?2026l", t_ctrl + Duration::from_millis(10));
            assert!(!term.is_render_held());
            let expected_inputs = if ctrl_empty {
                vec![
                    b"\x03".to_vec(),
                    b"\x1b[200~old\x1b[201~".to_vec(),
                    b"\r".to_vec(),
                ]
            } else {
                vec![b"\r".to_vec()]
            };
            assert_eq!(*host.inputs.lock().unwrap(), expected_inputs);
            assert_eq!(
                term.selection_text().as_deref(),
                Some("world"),
                "ctrl_empty={ctrl_empty}: selection created after Ctrl+C/Enter must survive release"
            );
        }
    }

    #[gpui::test]
    fn ctrl_insert_copies_scrolled_selection_on_windows_without_clearing_or_scrolling(
        cx: &mut TestAppContext,
    ) {
        use crate::keymap::{self, KeymapOverrides, TerminalCtrlKeys};

        for mode in [
            TerminalCtrlKeys::RunnerFirst,
            TerminalCtrlKeys::TerminalFirst,
        ] {
            let (host, terminal) = fixture();
            let window = cx.add_window(|_, cx| ShortcutTerminal::new(terminal.clone(), cx));
            cx.update(|cx| keymap::install_bindings(cx, &KeymapOverrides::new(), mode, false));
            window
                .update(cx, |view, window, cx| view.terminal_focus.focus(window, cx))
                .unwrap();
            cx.run_until_parked();

            terminal.scroll_local(2);
            assert_eq!(terminal.scroll_state().display_offset, 2);
            terminal.start_selection(
                SelectionType::Simple,
                Point::new(Line(-2), Column(0)),
                Side::Left,
            );
            terminal.update_selection(Point::new(Line(-2), Column(4)), Side::Right);
            assert_eq!(terminal.selection_text().as_deref(), Some("first"));

            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("before".into())));
            host.inputs.lock().unwrap().clear();

            cx.simulate_keystrokes(window.into(), "ctrl-insert");
            cx.run_until_parked();

            if cfg!(windows) {
                assert_eq!(
                    cx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
                    Some("first".into()),
                    "{mode:?}"
                );
                assert_eq!(terminal.scroll_state().display_offset, 2, "{mode:?}");
                assert_eq!(
                    terminal.selection_text().as_deref(),
                    Some("first"),
                    "{mode:?}: Ctrl+Insert must keep the selection"
                );
                assert!(host.inputs.lock().unwrap().is_empty(), "{mode:?}");

                // Repeating Ctrl+Insert copies again while keeping selection and viewport stable.
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("stale".into())));
                cx.simulate_keystrokes(window.into(), "ctrl-insert");
                cx.run_until_parked();
                assert_eq!(
                    cx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
                    Some("first".into()),
                    "{mode:?}"
                );
                assert_eq!(terminal.scroll_state().display_offset, 2, "{mode:?}");
                assert_eq!(terminal.selection_text().as_deref(), Some("first"));
                assert!(host.inputs.lock().unwrap().is_empty(), "{mode:?}");

                // Ctrl+C keeps copy-and-clear semantics, then interrupts on the next press.
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("stale".into())));
                cx.simulate_keystrokes(window.into(), "ctrl-c");
                cx.run_until_parked();
                assert_eq!(
                    cx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
                    Some("first".into()),
                    "{mode:?}"
                );
                assert_eq!(terminal.selection_text(), None, "{mode:?}");
                assert_eq!(terminal.scroll_state().display_offset, 2, "{mode:?}");
                assert!(host.inputs.lock().unwrap().is_empty(), "{mode:?}");

                cx.simulate_keystrokes(window.into(), "ctrl-c");
                cx.run_until_parked();
                assert_eq!(*host.inputs.lock().unwrap(), vec![b"\x03".to_vec()]);
                assert_eq!(terminal.scroll_state().display_offset, 0, "{mode:?}");

                // Without a selection, Ctrl+Insert still forwards to the PTY.
                host.inputs.lock().unwrap().clear();
                terminal.scroll_local(2);
                assert_eq!(terminal.scroll_state().display_offset, 2);
                cx.update(|cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string("keep-empty".into()))
                });
                cx.simulate_keystrokes(window.into(), "ctrl-insert");
                cx.run_until_parked();
                assert_eq!(
                    cx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
                    Some("keep-empty".into()),
                    "{mode:?}"
                );
                assert_eq!(*host.inputs.lock().unwrap(), vec![b"\x1b[2;5~".to_vec()]);
                assert_eq!(terminal.scroll_state().display_offset, 0, "{mode:?}");
            } else {
                assert_eq!(
                    cx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
                    Some("before".into()),
                    "{mode:?}"
                );
                assert_eq!(*host.inputs.lock().unwrap(), vec![b"\x1b[2;5~".to_vec()]);
                assert_eq!(terminal.selection_text(), None, "{mode:?}");
                assert_eq!(terminal.scroll_state().display_offset, 0, "{mode:?}");
            }
        }
    }

    #[gpui::test]
    fn copy_selection_preserving_for_handles_empty_unwritten_and_spaced_selections(
        cx: &mut TestAppContext,
    ) {
        let (_, terminal) = fixture();
        terminal.test_feed(1, b"\x1b[2J\x1b[Habc   D");
        cx.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
            assert!(!copy_selection_preserving_for(&terminal, 0, cx));
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("unchanged".into())
            );

            terminal.start_selection(
                SelectionType::Simple,
                Point::new(Line(0), Column(3)),
                Side::Left,
            );
            terminal.update_selection(Point::new(Line(0), Column(5)), Side::Right);
            assert!(copy_selection_preserving_for(&terminal, 0, cx));
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("   ".into())
            );
            assert_eq!(terminal.selection_text().as_deref(), Some("   "));

            // Unwritten cells past end of line do not consume the copy action.
            terminal.start_selection(
                SelectionType::Simple,
                Point::new(Line(0), Column(8)),
                Side::Left,
            );
            terminal.update_selection(Point::new(Line(0), Column(9)), Side::Right);
            cx.write_to_clipboard(ClipboardItem::new_string("keep-unwritten".into()));
            assert!(!copy_selection_preserving_for(&terminal, 0, cx));
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("keep-unwritten".into())
            );
        });
    }

    #[gpui::test]
    fn paste_delivers_exact_decomposed_precomposed_cjk_and_emoji_bytes_plain_and_bracketed(
        cx: &mut TestAppContext,
    ) {
        let payload = "D:e\u{0301} P:\u{00e9} Z:中文 E:😀";
        let raw_bytes: &[u8] =
            b"D:e\xcc\x81 P:\xc3\xa9 Z:\xe4\xb8\xad\xe6\x96\x87 E:\xf0\x9f\x98\x80";
        let mut bracketed_bytes = b"\x1b[200~".to_vec();
        bracketed_bytes.extend_from_slice(raw_bytes);
        bracketed_bytes.extend_from_slice(b"\x1b[201~");

        // Bracketed paste mode (enabled by default in fixture): exact bytes inside markers.
        let (host, terminal) = fixture();
        cx.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(payload.to_owned()));
            paste_text_from_clipboard(&terminal, cx).unwrap();
            let sent = host.inputs.lock().unwrap();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].as_slice(), bracketed_bytes.as_slice());
        });

        // Plain paste mode (bracketed paste disabled): exact raw UTF-8 bytes without normalization.
        terminal.test_feed(1, b"\x1b[?2004l");
        cx.update(|cx| {
            paste_text_from_clipboard(&terminal, cx).unwrap();
            let sent = host.inputs.lock().unwrap();
            assert_eq!(sent.len(), 2);
            assert_eq!(sent[1].as_slice(), raw_bytes);
        });
    }
}
