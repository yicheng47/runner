use super::*;
use gpui::{Context, Render, TestAppContext, VisualTestContext, Window};
use runner_app::terminal_ime::TerminalInput;
use runner_app::ui::Scrollbar;
use runner_core::protocol::terminal::{
    TerminalAttachment, TerminalFrame, TerminalMetadata, TerminalSnapshot, TerminalSubscription,
};
use runner_core::protocol::{
    ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
};
use runner_terminal::terminal::TerminalMirror;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

#[derive(Default)]
pub(crate) struct RecordingHost {
    pub(crate) calls: Mutex<Vec<Request>>,
    pub(crate) inputs: Mutex<Vec<Vec<u8>>>,
    pub(crate) sizes: Mutex<Vec<(u16, u16)>>,
    controller: Mutex<TerminalController>,
    stream: Mutex<Option<(mpsc::Sender<TerminalFrame>, mpsc::Receiver<TerminalFrame>)>>,
    processed: Arc<Mutex<Option<mpsc::Sender<()>>>>,
    input_tracker: Mutex<Option<runner_terminal::input_state::InputTracker>>,
    input_observation: Mutex<Option<runner_terminal::input_state::InputObservation>>,
    composition_clear_failures: Mutex<usize>,
}
struct Frames {
    processed: Arc<Mutex<Option<mpsc::Sender<()>>>>,
    resized: bool,
    tx: mpsc::Sender<TerminalFrame>,
    rx: mpsc::Receiver<TerminalFrame>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}
impl TerminalSubscription for Frames {
    fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
        // Returning to recv fences the previous resize, including ignored stale frames.
        if self.resized {
            if let Some(tx) = &*self.processed.lock().unwrap() {
                let _ = tx.send(());
            }
        }
        let frame = self.rx.recv().map_err(|_| ClientError::msg("closed"))?;
        if self.cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(ClientError::msg("cancelled"));
        }
        self.resized = matches!(frame, TerminalFrame::Resized { .. });
        Ok(frame)
    }
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        let tx = self.tx.clone();
        let cancelled = Arc::clone(&self.cancelled);
        Arc::new(move || {
            cancelled.store(true, std::sync::atomic::Ordering::Release);
            let _ = tx.send(TerminalFrame::Resync);
        })
    }
}
impl Transport for RecordingHost {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        let response = match &request {
            Request::terminal_metadata { .. } => {
                if let Some(tx) = &*self.processed.lock().unwrap() {
                    let _ = tx.send(());
                }
                Response::terminal_metadata(Ok(TerminalMetadata::default()))
            }
            Request::terminal_take_back { .. } => Response::terminal_take_back(Ok(())),
            Request::terminal_reclaim_if_free { .. } => {
                Response::terminal_reclaim_if_free(Ok(true))
            }
            Request::terminal_observe_input { input, .. } => {
                if matches!(
                    input,
                    runner_core::protocol::terminal::InputEvent::Composing { composing: false }
                ) {
                    let mut failures = self.composition_clear_failures.lock().unwrap();
                    if *failures > 0 {
                        *failures -= 1;
                        return Err(ClientError::msg("transient composition clear failure"));
                    }
                }
                if let Some(tracker) = self.input_tracker.lock().unwrap().as_mut() {
                    if let Some(observation) = tracker.observe_input(
                        input,
                        std::time::Instant::now(),
                        &runner_terminal::replay::new_term(80, 24).screen(),
                    ) {
                        *self.input_observation.lock().unwrap() = Some(observation);
                    }
                }
                Response::terminal_observe_input(Ok(()))
            }
            Request::terminal_input_reset_guard { .. } => {
                Response::terminal_input_reset_guard(Ok(0))
            }
            Request::terminal_reset_input_state { .. } => {
                Response::terminal_reset_input_state(Ok(()))
            }
            _ => return Err(ClientError::msg("unexpected request")),
        };
        if !matches!(request, Request::terminal_metadata { .. }) {
            self.calls.lock().unwrap().push(request);
        }
        Ok(response)
    }
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        unreachable!()
    }
    fn attach(&self, _: &str) -> Result<TerminalAttachment, ClientError> {
        let (tx, rx) = self.stream.lock().unwrap().take().unwrap();
        Ok(TerminalAttachment {
            subscriber_id: 1,
            snapshot: TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: false,
                seq: 0,
                activity: None,
                format: Default::default(),
                unavailable: false,
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                title_stack: Vec::new(),
                controller: self.controller.lock().unwrap().clone(),
                bytes: Vec::new(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
            },
            frames: Box::new(Frames {
                processed: self.processed.clone(),
                resized: false,
                tx,
                rx,
                cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }),
        })
    }
    fn input(&self, _: &str, bytes: &[u8]) -> Result<(), ClientError> {
        self.inputs.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn resize(&self, _: &str, _: u64, cols: u16, rows: u16, _: u16, _: u16) {
        self.sizes.lock().unwrap().push((cols, rows));
    }
}

pub(crate) fn mirror_named(
    id: &str,
    controller: TerminalController,
) -> (
    Arc<RecordingHost>,
    Arc<TerminalMirror>,
    mpsc::Sender<TerminalFrame>,
    mpsc::Receiver<()>,
) {
    mirror_waking(id, controller, Arc::new(|| {}))
}

pub(crate) fn mirror_waking(
    id: &str,
    controller: TerminalController,
    waker: Arc<dyn Fn() + Send + Sync>,
) -> (
    Arc<RecordingHost>,
    Arc<TerminalMirror>,
    mpsc::Sender<TerminalFrame>,
    mpsc::Receiver<()>,
) {
    let (tx, rx) = mpsc::channel();
    let host = Arc::new(RecordingHost {
        controller: Mutex::new(controller),
        stream: Mutex::new(Some((tx.clone(), rx))),
        ..Default::default()
    });
    let mirror = TerminalMirror::attach(DaemonClient::new(host.clone()), id.into(), waker).unwrap();
    let (ack, received) = mpsc::channel();
    *host.processed.lock().unwrap() = Some(ack);
    (host, mirror, tx, received)
}
fn mirror(
    controller: TerminalController,
) -> (
    Arc<RecordingHost>,
    Arc<TerminalMirror>,
    mpsc::Sender<TerminalFrame>,
    mpsc::Receiver<()>,
) {
    mirror_named("test", controller)
}
pub(crate) fn remote() -> TerminalController {
    TerminalController::Browser {
        channel: 1,
        name: "MacBook Air".into(),
    }
}
pub(crate) fn change(
    tx: &mpsc::Sender<TerminalFrame>,
    ack: &mpsc::Receiver<()>,
    seq: u64,
    controller: TerminalController,
) {
    tx.send(TerminalFrame::Resized {
        seq,
        cols: 91,
        rows: 31,
        cell_width: 0,
        cell_height: 0,
        controller,
    })
    .unwrap();
    ack.recv_timeout(Duration::from_secs(5)).unwrap();
}

#[test]
fn ordered_controller_gates_every_shared_size_and_input_path() {
    let (host, terminal, tx, ack) = mirror(TerminalController::Desktop);
    terminal.resize(100, 40, 0, 0);
    terminal.resize(110, 41, 0, 0);
    assert_eq!(*host.sizes.lock().unwrap(), [(100, 40), (110, 41)]);
    terminal.send_text("desktop").unwrap();
    assert_eq!(*host.inputs.lock().unwrap(), [b"desktop".to_vec()]);
    host.inputs.lock().unwrap().clear();
    host.calls.lock().unwrap().clear();
    host.sizes.lock().unwrap().clear();
    change(&tx, &ack, 1, remote());
    assert!(!terminal.control().desktop());
    terminal.refresh_metadata();
    assert!(
        !terminal.control().desktop(),
        "ahead-of-stream metadata cannot change control"
    );
    ack.recv_timeout(Duration::from_secs(5)).unwrap();
    for seq in [2, 3] {
        if seq == 3 {
            change(&tx, &ack, seq, TerminalController::None);
        }
        terminal.resize(200, 60, 0, 0);
        terminal.write_user_bytes(b"mouse or key").unwrap();
        terminal
            .send_key("enter", false, false, false, None)
            .unwrap();
        terminal.send_text("IME").unwrap();
        terminal.paste("drop").unwrap();
        terminal.submit_text("composer").unwrap();
        terminal.set_composing(true);
        let mut input = TerminalInput::new(terminal.clone());
        input.replace_and_mark_text(None, "marked", None);
        assert!(!input.is_composing());
        input.commit_text("commit").unwrap();
        terminal.reset_input_state(0);
        assert!(host.inputs.lock().unwrap().is_empty());
        assert!(host.calls.lock().unwrap().is_empty());
        assert!(host.sizes.lock().unwrap().is_empty());
    }
    assert_eq!(
        terminal.control().last_remote_name.as_deref(),
        Some("MacBook Air")
    );
    change(&tx, &ack, 2, TerminalController::Desktop);
    assert!(
        !terminal.control().desktop(),
        "stale frame cannot return control"
    );
    change(&tx, &ack, 4, TerminalController::Desktop);
    terminal.resize(200, 60, 0, 0);
    terminal.paste("here").unwrap();
    assert_eq!(*host.sizes.lock().unwrap(), [(200, 60)]);
    assert_eq!(*host.inputs.lock().unwrap(), [b"here".to_vec()]);
}

#[test]
fn remote_control_state_tracks_remote_host_disconnects_and_unknown_names() {
    let desktop = TerminalControl::default();
    let browser = TerminalControl {
        controller: remote(),
        last_remote_name: Some("MacBook Air".into()),
    };
    let host_desktop = TerminalControl {
        controller: TerminalController::HostDesktop,
        last_remote_name: None,
    };
    let left = TerminalControl {
        controller: TerminalController::None,
        ..browser.clone()
    };
    assert!(remote_control_state(std::slice::from_ref(&desktop)).is_none());
    let s = remote_control_state(std::slice::from_ref(&browser)).unwrap();
    assert_eq!(s.name, "MacBook Air");
    assert!(!s.left);
    assert!(!s.host_desktop);
    // Active remote takes precedence over Desktop or None during mixed frames.
    assert_eq!(
        remote_control_state(&[desktop.clone(), browser.clone()])
            .unwrap()
            .name,
        "MacBook Air"
    );
    assert!(
        !remote_control_state(&[left.clone(), browser.clone()])
            .unwrap()
            .left
    );
    assert!(remote_control_state(&[host_desktop]).unwrap().host_desktop);
    assert!(remote_control_state(&[left.clone(), left]).unwrap().left);
    assert_eq!(
        remote_control_state(&[TerminalControl {
            controller: TerminalController::None,
            last_remote_name: None
        }])
        .unwrap()
        .name,
        "Another computer"
    );
    assert!(remote_control_state(&[desktop]).is_none());
}

struct ControlView {
    chats: Vec<AttachedChat>,
}
impl Render for ControlView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = super::super::element::TerminalStyle {
            palette: runner_terminal::palette::RUNNER,
            font: crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx),
            font_size: 14.,
            app_zoom: 1.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            icon_font: None,
            copy_on_select: false,
        };
        let controls = self
            .chats
            .iter()
            .map(|chat| chat.terminal.control())
            .collect::<Vec<_>>();
        let state = remote_control_state(&controls);
        let targets = self
            .chats
            .iter()
            .map(|chat| {
                (
                    Arc::clone(&chat.terminal),
                    chat.terminal_interaction.clone(),
                )
            })
            .collect::<Vec<_>>();
        let bar = state.as_ref().map(|state| {
            let kind = if state.left {
                ControlBarKind::RemoteLeft {
                    name: state.name.clone(),
                }
            } else {
                ControlBarKind::Remote {
                    name: state.name.clone(),
                    host_desktop: state.host_desktop,
                }
            };
            let take_targets = targets.clone();
            ControlBar::new("test-take-back", kind, ControlBarPlacement::SplitBanner)
                .meta(Some(ControlBarMeta::SplitTab {
                    count: self.chats.len(),
                }))
                .on_take_control(Some(std::rc::Rc::new(move |_, cx| {
                    take_back_targets(&take_targets, cx);
                })))
                .into_any_element()
        });
        let panes = self
            .chats
            .iter()
            .enumerate()
            .map(|(index, chat)| {
                div()
                    .track_focus(&chat.terminal_focus)
                    .key_context("Terminal")
                    .w(gpui::px(if index == 0 { 400. } else { 200. }))
                    .h(gpui::px(if index == 0 { 300. } else { 400. }))
                    .child(
                        super::super::TerminalElement::new(
                            chat.terminal.clone(),
                            chat.terminal_interaction.clone(),
                            chat.terminal_input.clone(),
                            chat.terminal_focus.clone(),
                            state.is_none(),
                            state.is_none(),
                            style.clone(),
                        )
                        .passive_framing(state.is_some()),
                    )
            })
            .collect::<Vec<_>>();
        let enter_targets = targets;
        let passive = state.is_some();
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if passive && is_passive_enter(event) {
                    cx.stop_propagation();
                    take_back_targets(&enter_targets, cx);
                }
            })
            .children(bar)
            .child(div().flex_1().flex().children(panes))
    }
}
pub(crate) fn attached<T: 'static>(
    terminal: Arc<TerminalMirror>,
    cx: &mut Context<T>,
    cols: u16,
    rows: u16,
) -> AttachedChat {
    let interaction = cx.new(|_| super::super::TerminalInteraction::new(terminal.clone()));
    interaction.update(cx, |interaction, _| {
        interaction.pane_size = Some(runner_app::terminal_resize::TerminalGridSize {
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
        })
    });
    let input = cx.new(|_| TerminalInput::new(terminal.clone()));
    let focus = cx.focus_handle();
    let find = cx.new(|cx| {
        super::super::TerminalFind::new(terminal.clone(), focus.clone(), cx)
            .with_interaction(interaction.clone())
    });
    AttachedChat {
        _terminal_view: terminal.view(),
        terminal_scrollbar: cx.new(|_| Scrollbar::terminal(terminal.clone())),
        terminal,
        terminal_interaction: interaction,
        _terminal_input_subscription: cx.observe(&input, |_, _, _| {}),
        _terminal_focus_subscription: Some(cx.observe(&input, |_, _, _| {})),
        terminal_input: input,
        terminal_focus: focus,
        terminal_find: find,
    }
}

#[test]
fn take_control_and_fit_here_send_each_panes_size_and_enter_activates_the_bar() {
    for controller in [remote(), TerminalController::None] {
        let (left_host, left, _left_tx, _) = mirror(controller.clone());
        let (right_host, right, _right_tx, _) = mirror(controller);
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|_, cx| ControlView {
            chats: vec![attached(left, cx, 101, 30), attached(right, cx, 72, 45)],
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        let bounds = visual.debug_bounds("CONTROL_BAR").expect("control bar");
        assert!((f32::from(bounds.size.height) - CONTROL_BAR_HEIGHT).abs() < 1.);
        window
            .update(&mut cx, |view, window, cx| {
                view.chats[0].terminal_focus.focus(window, cx)
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "enter");
        let measured = window
            .read_with(&cx, |view, cx| {
                view.chats
                    .iter()
                    .map(|chat| chat.terminal_interaction.read(cx).pane_size.unwrap())
                    .collect::<Vec<_>>()
            })
            .unwrap();
        for (host, size) in [(&left_host, measured[0]), (&right_host, measured[1])] {
            assert!(
                host.sizes.lock().unwrap().is_empty(),
                "passive prepaint pushes no size"
            );
            assert!(
                matches!(host.calls.lock().unwrap().as_slice(), [Request::terminal_take_back { cols, rows, .. }] if (*cols, *rows) == (size.cols, size.rows))
            );
        }
        assert_ne!(measured[0], measured[1]);
        left_host.calls.lock().unwrap().clear();
        right_host.calls.lock().unwrap().clear();
        let action = visual.debug_bounds("CONTROL_BAR_TAKE_ACTION").unwrap();
        visual.simulate_click(action.center(), Default::default());
        for (host, size) in [(&left_host, measured[0]), (&right_host, measured[1])] {
            assert!(
                matches!(host.calls.lock().unwrap().as_slice(), [Request::terminal_take_back { cols, rows, .. }] if (*cols, *rows) == (size.cols, size.rows))
            );
        }
    }
}

#[cfg(debug_assertions)]
#[test]
fn control_bar_fits_single_line_and_actions_in_both_themes_and_languages_including_narrow() {
    use runner_app::i18n::{testing::with_locale, Locale};
    struct Preview {
        kind: ControlBarKind,
        meta: ControlBarMeta,
        placement: ControlBarPlacement,
        has_focus: bool,
    }
    impl Render for Preview {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let offline = matches!(self.kind, ControlBarKind::Offline { .. });
            let on_take: Option<runner_app::ui::PressHandler> = (!offline).then(|| {
                std::rc::Rc::new(|_: &mut Window, _: &mut App| {}) as runner_app::ui::PressHandler
            });
            let on_focus: Option<runner_app::ui::PressHandler> = self.has_focus.then(|| {
                std::rc::Rc::new(|_: &mut Window, _: &mut App| {}) as runner_app::ui::PressHandler
            });
            div().size_full().flex().flex_col().child(
                ControlBar::new("preview-control-bar", self.kind.clone(), self.placement)
                    .meta(Some(self.meta))
                    .on_take_control(on_take)
                    .on_focus_window(on_focus)
                    .into_any_element(),
            )
        }
    }
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        for locale in [Locale::English, Locale::SimplifiedChinese] {
            with_locale(locale, || {
                for (kind, meta, placement, has_focus) in [
                    (
                        ControlBarKind::Remote {
                            name: "Jason's iPhone".into(),
                            host_desktop: false,
                        },
                        ControlBarMeta::SinglePane {
                            cols: 120,
                            rows: 32,
                            pane_cols: Some(80),
                            pane_rows: Some(32),
                        },
                        ControlBarPlacement::Attached,
                        false,
                    ),
                    (
                        ControlBarKind::LocalDuplicate,
                        ControlBarMeta::SplitTab { count: 2 },
                        ControlBarPlacement::SplitBanner,
                        true,
                    ),
                    (
                        ControlBarKind::RemoteLeft {
                            name: "MacBook Air".into(),
                        },
                        ControlBarMeta::Mission,
                        ControlBarPlacement::Attached,
                        false,
                    ),
                    (
                        ControlBarKind::Offline {
                            name: "Mac Studio".into(),
                            host_desktop: true,
                        },
                        ControlBarMeta::SinglePane {
                            cols: 80,
                            rows: 24,
                            pane_cols: Some(80),
                            pane_rows: Some(24),
                        },
                        ControlBarPlacement::Attached,
                        false,
                    ),
                ] {
                    let mut cx = TestAppContext::single();
                    let window = cx.add_window(|_, _| Preview {
                        kind: kind.clone(),
                        meta,
                        placement,
                        has_focus,
                    });
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    for width in [720., 360.] {
                        visual.simulate_resize(gpui::size(gpui::px(width), gpui::px(120.)));
                        visual.run_until_parked();
                        let bar = visual.debug_bounds("CONTROL_BAR").unwrap();
                        let title = visual.debug_bounds("CONTROL_BAR_TITLE").unwrap();
                        let action = visual.debug_bounds("CONTROL_BAR_TAKE_ACTION").unwrap();
                        assert!((f32::from(bar.size.height) - CONTROL_BAR_HEIGHT).abs() < 1.);
                        assert!(action.right() <= bar.right() + gpui::px(0.5));
                        assert!(title.right() <= action.left() + gpui::px(0.5));
                        if has_focus {
                            let focus = visual.debug_bounds("CONTROL_BAR_FOCUS_WINDOW").unwrap();
                            assert!(focus.right() <= action.left());
                        }
                    }
                }
            });
        }
    }
}

#[test]
fn resync_keeps_the_last_name_while_a_fresh_unowned_snapshot_has_none() {
    let (host, terminal, tx, ack) = mirror(remote());
    let (next_tx, next_rx) = mpsc::channel();
    *host.controller.lock().unwrap() = TerminalController::None;
    *host.stream.lock().unwrap() = Some((next_tx.clone(), next_rx));
    tx.send(TerminalFrame::Resync).unwrap();
    ack.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(terminal.control().controller, TerminalController::None);
    assert_eq!(
        terminal.control().last_remote_name.as_deref(),
        Some("MacBook Air")
    );
    let (_, fresh, _fresh_tx, _) = mirror(TerminalController::None);
    assert_eq!(fresh.control().last_remote_name, None);
    assert_eq!(
        remote_control_state(&[fresh.control()]).unwrap().name,
        "Another computer"
    );
}

#[test]
fn split_tab_keeps_one_shared_control_bar_through_mixed_control_frames() {
    use runner_app::pane_layout::{PaneLayout, SplitOrientation, TabSet};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let (left_host, left, left_tx, left_ack) = mirror_named("direct-agent", remote());
    let (right_host, right, right_tx, right_ack) = mirror_named("busy-shell", remote());
    let mut layout = PaneLayout::single(Some("direct-agent"), &[]);
    let second = layout.split("p1", SplitOrientation::Row).unwrap();
    layout.assign_session(&second, "busy-shell").unwrap();
    let row = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
                parent_id: None,
                name: "Control test".into(),
                layout: layout.serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, _| store.nodes = vec![row.clone()]);
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "control-test".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = crate::AppRoute::Chat;
        root.tabs = TabSet::from_rows(&[row]);
        root.attached
            .insert("direct-agent".into(), attached(left, cx, 101, 30));
        root.attached
            .insert("busy-shell".into(), attached(right, cx, 72, 45));
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let bar = visual
        .debug_bounds("CONTROL_BAR")
        .expect("split tab shows one shared ControlBar");
    let left_pane = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let right_selector: &'static str = Box::leak(format!("PANE_ISLAND:{second}").into_boxed_str());
    let right_pane = visual.debug_bounds(right_selector).unwrap();
    assert!(
        bar.bottom() <= left_pane.top() && bar.bottom() <= right_pane.top(),
        "shared split ControlBar must sit above both split islands"
    );
    assert!(left_host.sizes.lock().unwrap().is_empty());
    assert!(right_host.sizes.lock().unwrap().is_empty());
    change(&left_tx, &left_ack, 1, TerminalController::Desktop);
    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    cx.run_until_parked();
    assert!(
        visual.debug_bounds("CONTROL_BAR").is_some(),
        "shared ControlBar remains visible while sibling is still controlled"
    );
    window
        .read_with(&cx, |root, cx| {
            assert!(!root.session_is_interactive("direct-agent", cx));
            assert!(!root.cached_session_is_interactive("direct-agent", cx));
        })
        .unwrap();
    // Neither pane pushes resize while the split tab is still passive.
    assert!(left_host.sizes.lock().unwrap().is_empty());
    assert!(right_host.sizes.lock().unwrap().is_empty());
    change(&right_tx, &right_ack, 1, TerminalController::None);
    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    cx.run_until_parked();
    assert!(visual.debug_bounds("CONTROL_BAR").is_some());
    change(&right_tx, &right_ack, 2, TerminalController::Desktop);
    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    cx.run_until_parked();
    assert!(visual.debug_bounds("CONTROL_BAR").is_none());
    assert!(!right_host.sizes.lock().unwrap().is_empty());
    change(&left_tx, &left_ack, 2, remote());
    store.update(&mut cx, |store, _| {
        store
            .session_statuses
            .get_mut("busy-shell")
            .unwrap()
            .lifecycle = runner_core::protocol::status::Lifecycle::Stopped;
    });
    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    cx.run_until_parked();
    assert!(
        visual.debug_bounds("CONTROL_BAR").is_some(),
        "stopped sibling keeps the tab ControlBar"
    );
    window
        .update(&mut cx, |root, _, cx| {
            root.tabs.active_mut().unwrap().remove_session("busy-shell");
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        visual.debug_bounds("CONTROL_BAR").is_some(),
        "empty sibling keeps the tab ControlBar"
    );
}

#[test]
fn composition_started_before_takeover_clears_authoritative_drafting_on_desktop_ack() {
    use runner_terminal::input_state::{InputState, InputTracker};
    for resync in [false, true] {
        let (host, terminal, tx, ack) = mirror(TerminalController::Desktop);
        let now = std::time::Instant::now();
        let mut tracker = InputTracker::new(now);
        *host.input_observation.lock().unwrap() = Some(tracker.initial_observation(now));
        *host.input_tracker.lock().unwrap() = Some(tracker);
        let mut input = TerminalInput::new(terminal.clone());
        input.replace_and_mark_text(None, "preedit", None);
        let observation = host.input_observation.lock().unwrap().unwrap();
        assert!(observation.composing);
        assert_eq!(observation.state, InputState::Drafting);
        host.calls.lock().unwrap().clear();
        change(&tx, &ack, 1, remote());
        if resync {
            input.replace_and_mark_text(None, "blocked preedit update", None);
        } else {
            assert!(input.cancel_composition());
        }
        assert!(!input.is_composing());
        assert!(
            host.calls.lock().unwrap().is_empty(),
            "cancel stays local while covered"
        );
        change(&tx, &ack, 2, TerminalController::None);
        terminal.take_back(120, 40, 0, 0).unwrap();
        assert!(
            host.input_observation.lock().unwrap().unwrap().composing,
            "Take back must await Desktop acknowledgment"
        );
        change(&tx, &ack, 1, TerminalController::Desktop);
        assert!(
            host.input_observation.lock().unwrap().unwrap().composing,
            "stale acknowledgment cannot flush cancellation"
        );
        host.calls.lock().unwrap().clear();
        let (_next_tx, active_tx) = if resync {
            let (next_tx, next_rx) = mpsc::channel();
            *host.controller.lock().unwrap() = TerminalController::Desktop;
            *host.stream.lock().unwrap() = Some((next_tx.clone(), next_rx));
            tx.send(TerminalFrame::Resync).unwrap();
            ack.recv_timeout(Duration::from_secs(5)).unwrap();
            (Some(next_tx.clone()), next_tx)
        } else {
            change(&tx, &ack, 3, TerminalController::Desktop);
            (None, tx.clone())
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while host.input_observation.lock().unwrap().unwrap().composing
            || host.calls.lock().unwrap().is_empty()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "authoritative preedit must clear on Desktop acknowledgment"
            );
            std::thread::yield_now();
        }
        let observation = host.input_observation.lock().unwrap().unwrap();
        assert!(
            !observation.composing,
            "authoritative preedit must clear on Desktop acknowledgment"
        );
        assert_eq!(
            observation.state,
            InputState::Idle,
            "cancelled preedit must release the Drafting delivery hold without a local commit"
        );
        assert!(matches!(
            host.calls.lock().unwrap().as_slice(),
            [Request::terminal_observe_input {
                input: runner_core::protocol::terminal::InputEvent::Composing { composing: false },
                ..
            }]
        ));
        assert!(host.inputs.lock().unwrap().is_empty());
        assert!(host.sizes.lock().unwrap().is_empty());
        input.replace_and_mark_text(None, "new preedit", None);
        change(&active_tx, &ack, 4, TerminalController::Desktop);
        assert!(
            host.input_observation.lock().unwrap().unwrap().composing,
            "the cancellation must not outlive handover and clear a new preedit"
        );
        input.cancel_composition();
        assert_eq!(
            host.input_observation.lock().unwrap().unwrap().state,
            InputState::Idle
        );
    }
}

#[test]
fn failed_composition_clear_retries_without_output_and_cannot_clear_a_new_preedit() {
    use runner_terminal::input_state::{InputState, InputTracker};
    for restart in [false, true] {
        let (host, terminal, _tx, _ack) = mirror(TerminalController::Desktop);
        let now = std::time::Instant::now();
        let mut tracker = InputTracker::new(now);
        *host.input_observation.lock().unwrap() = Some(tracker.initial_observation(now));
        *host.input_tracker.lock().unwrap() = Some(tracker);
        let mut input = TerminalInput::new(terminal.clone());
        input.replace_and_mark_text(None, "拼", None);
        *host.composition_clear_failures.lock().unwrap() = 1;
        input.cancel_composition();
        assert!(host.input_observation.lock().unwrap().unwrap().composing);
        if restart {
            input.replace_and_mark_text(None, "音", None);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !restart && host.input_observation.lock().unwrap().unwrap().composing {
            assert!(
                std::time::Instant::now() < deadline,
                "failed clear was never retried"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        if restart {
            std::thread::sleep(Duration::from_millis(250));
        }
        let observation = host.input_observation.lock().unwrap().unwrap();
        assert_eq!(observation.composing, restart);
        assert_eq!(
            observation.state,
            if restart {
                InputState::Drafting
            } else {
                InputState::Idle
            }
        );
        assert!(host.inputs.lock().unwrap().is_empty());
    }
}

#[test]
fn passive_terminal_surface_measures_live_pane_grid_for_take_control() {
    use crate::surfaces::panes::{TerminalSurface, TERMINAL_SURFACE_PADDING_Y};

    struct BoundaryHarness {
        drawer_surface_chat: AttachedChat,
        style: super::super::element::TerminalStyle,
    }
    impl Render for BoundaryHarness {
        fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let drawer_surface = TerminalSurface {
                terminal: Arc::clone(&self.drawer_surface_chat.terminal),
                interaction: self.drawer_surface_chat.terminal_interaction.clone(),
                input: self.drawer_surface_chat.terminal_input.clone(),
                focus: self.drawer_surface_chat.terminal_focus.clone(),
                scrollbar: self.drawer_surface_chat.terminal_scrollbar.clone(),
                style: self.style.clone(),
                interactive: false,
                resize_owner: false,
                scrollable: true,
                passive_framing: true,
                show_margin_tag: false,
                find: None,
                file_links: None,
            }
            .render(window);
            div().relative().size_full().child(drawer_surface)
        }
    }

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (drawer_host, drawer_terminal, _tx1, _) = mirror(remote());

    let make_attached = |terminal: Arc<TerminalMirror>, cx: &mut App| {
        let interaction = cx.new(|_| super::super::TerminalInteraction::new(terminal.clone()));
        let input = cx.new(|_| TerminalInput::new(terminal.clone()));
        let focus = cx.focus_handle();
        let find = cx.new(|cx| {
            super::super::TerminalFind::new(terminal.clone(), focus.clone(), cx)
                .with_interaction(interaction.clone())
        });
        AttachedChat {
            _terminal_view: terminal.view(),
            terminal_scrollbar: cx.new(|_| Scrollbar::terminal(terminal.clone())),
            terminal,
            terminal_interaction: interaction,
            _terminal_input_subscription: cx.observe(&input, |_, _| {}),
            _terminal_focus_subscription: Some(cx.observe(&input, |_, _| {})),
            terminal_input: input,
            terminal_focus: focus,
            terminal_find: find,
        }
    };

    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, cx| {
        let style = super::super::element::TerminalStyle {
            palette: runner_terminal::palette::RUNNER,
            font: crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx),
            font_size: 13.,
            app_zoom: 1.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            icon_font: None,
            copy_on_select: false,
        };
        BoundaryHarness {
            drawer_surface_chat: make_attached(drawer_terminal.clone(), cx),
            style,
        }
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let scale = visual.update(|window, _| window.scale_factor());
    let (_, cell_h_dp) = super::super::grid::device_cell_size_dp(
        13. * 0.6,
        13. * crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
        scale,
    );
    let cell_h = f32::from(cell_h_dp) / scale;
    let boundary_height = TERMINAL_SURFACE_PADDING_Y + 6. * cell_h + 1.;
    visual.simulate_resize(gpui::size(gpui::px(600.), gpui::px(boundary_height)));
    visual.run_until_parked();

    let inner_radius =
        visual.update(|window, _| runner_app::ui::work_card::island_inner_corner_radius(window));
    assert_eq!(
        crate::theme_snapshot::recorded_bottom_corners("TERMINAL_SURFACE"),
        Some((Some(inner_radius.into()), Some(inner_radius.into())))
    );

    let drawer_measured = window
        .read_with(&visual, |view, cx| {
            view.drawer_surface_chat
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap()
        })
        .unwrap();
    assert_eq!(drawer_measured.rows, 6);
    assert!(drawer_host.sizes.lock().unwrap().is_empty());

    window
        .update(&mut visual, |view, _, cx| {
            take_back(&[&view.drawer_surface_chat], cx);
        })
        .unwrap();
    assert!(
        matches!(
            drawer_host.calls.lock().unwrap().as_slice(),
            [Request::terminal_take_back { cols, rows, .. }]
                if (*cols, *rows) == (drawer_measured.cols, 6)
        ),
        "passive live surface take-back request must carry the 6-row measurement"
    );
}

#[test]
fn passive_framing_geometry_and_theme_fade_match_spec() {
    use runner_terminal::palette::{ROSE_PINE_DAWN, RUNNER};

    struct FramingHarness {
        chat: AttachedChat,
        style: super::super::element::TerminalStyle,
        passive_framing: bool,
        show_margin_tag: bool,
    }
    impl Render for FramingHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                super::super::TerminalElement::new(
                    self.chat.terminal.clone(),
                    self.chat.terminal_interaction.clone(),
                    self.chat.terminal_input.clone(),
                    self.chat.terminal_focus.clone(),
                    !self.passive_framing,
                    !self.passive_framing,
                    self.style.clone(),
                )
                .scrollable(true)
                .passive_framing(self.passive_framing)
                .show_margin_tag(self.show_margin_tag),
            )
        }
    }

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_, terminal, tx, ack) = mirror(remote());
    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, cx| {
        let style = super::super::element::TerminalStyle {
            palette: RUNNER,
            font: crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx),
            font_size: 13.,
            app_zoom: 1.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            icon_font: None,
            copy_on_select: false,
        };
        FramingHarness {
            chat: attached(terminal.clone(), cx, 80, 24),
            style,
            passive_framing: true,
            show_margin_tag: true,
        }
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    // 1. Active grid smaller than pane -> 1 px inner bounds + diagonal hatch + optional margin tag,
    //    suppressed cursor, no edge fade.
    tx.send(TerminalFrame::Resized {
        seq: 1,
        cols: 40,
        rows: 12,
        cell_width: 0,
        cell_height: 0,
        controller: remote(),
    })
    .unwrap();
    ack.recv_timeout(Duration::from_secs(2)).unwrap();
    visual.simulate_resize(gpui::size(gpui::px(800.), gpui::px(500.)));
    visual.refresh().unwrap();
    visual.run_until_parked();
    let smaller = window
        .read_with(&visual, |view, cx| {
            view.chat
                .terminal_interaction
                .read(cx)
                .passive_framing_snapshot()
                .expect("framing snapshot")
        })
        .unwrap();
    assert!(smaller.active);
    assert!(!smaller.cursor_painted);
    assert!(smaller.smaller_cols);
    assert!(smaller.smaller_rows);
    assert!(!smaller.larger_cols);
    assert!(!smaller.larger_rows);
    assert!(!smaller.inner_edges.is_empty());
    assert!(!smaller.hatch_rects.is_empty());
    assert!(smaller.right_fade.is_none());
    assert!(smaller.bottom_fade.is_none());
    assert_eq!(smaller.margin_tag.as_deref(), Some("40×12"));

    // Turning off show_margin_tag hides the corner tag while keeping hatch and edges.
    window
        .update(&mut visual, |view, _, cx| {
            view.show_margin_tag = false;
            cx.notify();
        })
        .unwrap();
    visual.refresh().unwrap();
    let without_tag = window
        .read_with(&visual, |view, cx| {
            view.chat
                .terminal_interaction
                .read(cx)
                .passive_framing_snapshot()
                .unwrap()
        })
        .unwrap();
    assert!(without_tag.margin_tag.is_none());
    assert!(!without_tag.hatch_rects.is_empty());

    // 2. Active grid larger than pane in Dark (#1C1D23) and Runner Light (#F5F1EB) ->
    //    terminal_background edge fade (72 px right, 32 px bottom), no hatch, no cursor.
    tx.send(TerminalFrame::Resized {
        seq: 2,
        cols: 160,
        rows: 60,
        cell_width: 0,
        cell_height: 0,
        controller: remote(),
    })
    .unwrap();
    ack.recv_timeout(Duration::from_secs(2)).unwrap();
    visual.simulate_resize(gpui::size(gpui::px(400.), gpui::px(240.)));
    for (variant, palette) in [
        (theme::ThemeVariant::Carbon, RUNNER),
        (theme::ThemeVariant::RunnerLight, ROSE_PINE_DAWN),
    ] {
        theme::set_active_variant(variant);
        window
            .update(&mut visual, |view, _, cx| {
                view.style.palette = palette;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        visual.run_until_parked();
        let larger = window
            .read_with(&visual, |view, cx| {
                view.chat
                    .terminal_interaction
                    .read(cx)
                    .passive_framing_snapshot()
                    .unwrap()
            })
            .unwrap();
        assert!(larger.active);
        assert!(!larger.cursor_painted);
        assert!(larger.larger_cols);
        assert!(larger.larger_rows);
        assert!(!larger.smaller_cols);
        assert!(!larger.smaller_rows);
        assert!(larger.inner_edges.is_empty());
        assert!(larger.hatch_rects.is_empty());
        let right_fade = larger.right_fade.expect("right edge fade");
        let bottom_fade = larger.bottom_fade.expect("bottom edge fade");
        assert!((f32::from(right_fade.size.width) - 72.).abs() <= 1.);
        assert!((f32::from(bottom_fade.size.height) - 32.).abs() <= 1.);
        assert_eq!(larger.fade_rgb, palette.background);
    }

    // 3. Matching measured cell capacity with fractional spare pixels (< 1 cell) ->
    //    ZERO hatch, ZERO inner edges, ZERO edge fades.
    let style = window.read_with(&visual, |v, _| v.style.clone()).unwrap();
    let (cell_w, cell_h) = visual.update(|window, _| {
        let font_id = window.text_system().resolve_font(&style.font);
        let cw = f32::from(
            window
                .text_system()
                .em_advance(font_id, gpui::px(style.font_size))
                .unwrap_or(gpui::px(style.font_size * 0.6)),
        );
        let scale = window.scale_factor();
        let (cw_dp, ch_dp) =
            super::super::grid::device_cell_size_dp(cw, style.raw_line_height(), scale);
        (f32::from(cw_dp) / scale, f32::from(ch_dp) / scale)
    });
    tx.send(TerminalFrame::Resized {
        seq: 3,
        cols: 60,
        rows: 20,
        cell_width: 0,
        cell_height: 0,
        controller: remote(),
    })
    .unwrap();
    ack.recv_timeout(Duration::from_secs(2)).unwrap();
    // Add 0.6 cells of fractional spare pixels on both axes: pane capacity is still exactly 60x20.
    visual.simulate_resize(gpui::size(
        gpui::px(60. * cell_w + cell_w * 0.6),
        gpui::px(20. * cell_h + cell_h * 0.6),
    ));
    visual.refresh().unwrap();
    visual.run_until_parked();
    let matched = window
        .read_with(&visual, |view, cx| {
            view.chat
                .terminal_interaction
                .read(cx)
                .passive_framing_snapshot()
                .unwrap()
        })
        .unwrap();
    assert!(matched.active);
    assert!(!matched.cursor_painted);
    assert!(!matched.smaller_cols);
    assert!(!matched.smaller_rows);
    assert!(!matched.larger_cols);
    assert!(!matched.larger_rows);
    assert!(matched.inner_edges.is_empty());
    assert!(matched.hatch_rects.is_empty());
    assert!(matched.right_fade.is_none());
    assert!(matched.bottom_fade.is_none());
}

#[test]
fn control_bar_keyboard_tab_navigation_and_offline_disable() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct BarHarness {
        kind: ControlBarKind,
        chat: AttachedChat,
        interactive: bool,
        style: super::super::element::TerminalStyle,
        focus_clicks: Arc<AtomicUsize>,
        take_clicks: Arc<AtomicUsize>,
    }
    impl Render for BarHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let offline = matches!(self.kind, ControlBarKind::Offline { .. });
            let focus_clicks = Arc::clone(&self.focus_clicks);
            let take_clicks = Arc::clone(&self.take_clicks);
            let on_focus = matches!(self.kind, ControlBarKind::LocalDuplicate).then(|| {
                std::rc::Rc::new(move |_: &mut Window, _: &mut App| {
                    focus_clicks.fetch_add(1, Ordering::SeqCst);
                }) as runner_app::ui::PressHandler
            });
            let on_take = (!offline).then(|| {
                std::rc::Rc::new(move |_: &mut Window, _: &mut App| {
                    take_clicks.fetch_add(1, Ordering::SeqCst);
                }) as runner_app::ui::PressHandler
            });
            let interactive = self.interactive;
            let key_terminal = self.chat.terminal.clone();
            let input = self.chat.terminal_input.clone();
            let bar = (!interactive).then(|| {
                ControlBar::new("kbd-bar", self.kind.clone(), ControlBarPlacement::Attached)
                    .on_focus_window(on_focus)
                    .on_take_control(on_take)
                    .into_any_element()
            });
            div().size_full().flex().flex_col().children(bar).child(
                div()
                    .flex_1()
                    .track_focus(&self.chat.terminal_focus)
                    .on_key_down(move |event: &KeyDownEvent, window, cx| {
                        if !interactive {
                            if handle_passive_tab(event, window, cx) {
                                return;
                            }
                            if is_unmodified_text_or_control_key(event) {
                                cx.stop_propagation();
                            }
                            return;
                        }
                        let _ = crate::terminal::input::handle_key(
                            &key_terminal,
                            input.read(cx).is_composing(),
                            &event.keystroke,
                            false,
                            cx,
                        );
                    })
                    .child(
                        super::super::TerminalElement::new(
                            self.chat.terminal.clone(),
                            self.chat.terminal_interaction.clone(),
                            self.chat.terminal_input.clone(),
                            self.chat.terminal_focus.clone(),
                            interactive,
                            interactive,
                            self.style.clone(),
                        )
                        .passive_framing(!interactive),
                    ),
            )
        }
    }

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (host, terminal, _tx, _) = mirror(TerminalController::Desktop);
    let focus_clicks = Arc::new(AtomicUsize::new(0));
    let take_clicks = Arc::new(AtomicUsize::new(0));
    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, cx| {
        let style = super::super::element::TerminalStyle {
            palette: runner_terminal::palette::RUNNER,
            font: crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx),
            font_size: 13.,
            app_zoom: 1.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            icon_font: None,
            copy_on_select: false,
        };
        BarHarness {
            kind: ControlBarKind::LocalDuplicate,
            chat: attached(terminal.clone(), cx, 80, 24),
            interactive: false,
            style,
            focus_clicks: Arc::clone(&focus_clicks),
            take_clicks: Arc::clone(&take_clicks),
        }
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.refresh().unwrap();

    // Real Tab key from the focused passive pane traverses into ControlBar buttons:
    // Focus passive pane -> Tab -> Focus window -> Space (fires once) -> Tab -> Take control -> Enter (fires once).
    window
        .update(&mut visual, |view, window, cx| {
            view.chat.terminal_focus.focus(window, cx);
        })
        .unwrap();
    visual.simulate_keystrokes("tab");
    visual.simulate_keystrokes("space");
    assert_eq!(focus_clicks.load(Ordering::SeqCst), 1);
    assert_eq!(take_clicks.load(Ordering::SeqCst), 0);
    assert!(
        host.inputs.lock().unwrap().is_empty(),
        "Tab on passive pane must not write to PTY"
    );

    visual.simulate_keystrokes("tab");
    visual.simulate_keystrokes("enter");
    assert_eq!(focus_clicks.load(Ordering::SeqCst), 1);
    assert_eq!(take_clicks.load(Ordering::SeqCst), 1);

    // Shift+Tab moves focus back from Take control to Focus window.
    visual.simulate_keystrokes("shift-tab");
    visual.simulate_keystrokes("space");
    assert_eq!(focus_clicks.load(Ordering::SeqCst), 2);
    assert_eq!(take_clicks.load(Ordering::SeqCst), 1);

    // Offline disables Take control: clicking it does nothing.
    window
        .update(&mut visual, |view, _, cx| {
            view.kind = ControlBarKind::Offline {
                name: "Mac Studio".into(),
                host_desktop: true,
            };
            cx.notify();
        })
        .unwrap();
    visual.refresh().unwrap();
    assert!(visual.debug_bounds("CONTROL_BAR_FOCUS_WINDOW").is_none());
    let take_btn = visual.debug_bounds("CONTROL_BAR_TAKE_ACTION").unwrap();
    visual.simulate_click(take_btn.center(), Default::default());
    assert_eq!(take_clicks.load(Ordering::SeqCst), 1);

    // Active interactive PTY still receives Tab bytes unchanged.
    window
        .update(&mut visual, |view, window, cx| {
            view.interactive = true;
            view.chat.terminal_focus.focus(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.refresh().unwrap();
    visual.simulate_keystrokes("tab");
    assert_eq!(
        *host.inputs.lock().unwrap(),
        vec![b"\t".to_vec()],
        "active interactive pane must forward Tab straight to PTY"
    );
}

#[test]
fn auto_reclaim_triggers_respect_unfocused_protection_and_secondary_exclusion_1053() {
    use runner_app::pane_layout::{PaneLayout, SplitOrientation, TabSet};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let (left_host, left, left_tx, left_ack) = mirror_named("direct-agent", remote());
    let (right_host, right, right_tx, right_ack) = mirror_named("busy-shell", remote());
    let mut layout = PaneLayout::single(Some("direct-agent"), &[]);
    let second_pane = layout.split("p1", SplitOrientation::Row).unwrap();
    layout.assign_session(&second_pane, "busy-shell").unwrap();
    let tab_split = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: "01ARZ3NDEKTSV4RRFFQ69G5F10".into(),
                parent_id: None,
                name: "Split Reclaim".into(),
                layout: layout.serialize().unwrap(),
            })
            .unwrap()
    });
    let tab_other = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: "01ARZ3NDEKTSV4RRFFQ69G5F11".into(),
                parent_id: None,
                name: "Other Tab".into(),
                layout: PaneLayout::single(None, &[]).serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, _| {
        store.nodes = vec![tab_split.clone(), tab_other.clone()]
    });

    let make_window = |cx: &mut TestAppContext, label: &str| {
        let left = left.clone();
        let right = right.clone();
        let tab_split = tab_split.clone();
        let tab_other = tab_other.clone();
        let store = store.clone();
        let logs = temp.path().join("logs");
        let label = label.to_owned();
        cx.add_window(move |window, cx| {
            let mut root = NativeRoot::new(label, logs, None, None, store, window, cx);
            root.route = crate::AppRoute::Chat;
            root.tabs = TabSet::from_rows(&[tab_split, tab_other]);
            root.attached
                .insert("direct-agent".into(), attached(left, cx, 96, 28));
            root.attached
                .insert("busy-shell".into(), attached(right, cx, 84, 28));
            root
        })
    };

    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let primary = make_window(&mut cx, "win-primary");
    let secondary = make_window(&mut cx, "win-secondary");
    cx.run_until_parked();
    let subjects = vec![
        runner_core::protocol::window::Subject::DirectChat("direct-agent".into()),
        runner_core::protocol::window::Subject::DirectChat("busy-shell".into()),
    ];
    core.windows.register("win-primary");
    core.windows.set_subjects("win-primary", subjects.clone());
    core.windows.register("win-secondary");
    core.windows.set_subjects("win-secondary", subjects);
    let snap = core.windows.snapshot();
    store.update(&mut cx, |store, _| store.window_entries = snap);
    secondary
        .update(&mut cx, |root, _, cx| {
            root.refresh_chat_secondaries(cx);
            root.window_active = false;
        })
        .unwrap();
    primary
        .update(&mut cx, |root, _, cx| {
            root.refresh_chat_secondaries(cx);
            root.window_active = false;
        })
        .unwrap();

    // 1. Remote detaches -> Controller::None while unfocused: ZERO automatic reclaim calls!
    change(&left_tx, &left_ack, 1, TerminalController::None);
    change(&right_tx, &right_ack, 1, TerminalController::None);
    let mut visual_primary = VisualTestContext::from_window(primary.into(), &cx);
    visual_primary.refresh().unwrap();
    visual_primary.run_until_parked();
    assert!(
        visual_primary.debug_bounds("CONTROL_BAR").is_some(),
        "unfocused Controller::None tab keeps quiet ControlBar without stealing"
    );
    assert!(left_host.calls.lock().unwrap().is_empty());
    assert!(right_host.calls.lock().unwrap().is_empty());

    // 2. Secondary local window NEVER auto-reclaims on focus_pane, activate_tab, or activation.
    secondary
        .update(&mut cx, |root, window, cx| {
            root.focus_pane("p1", cx);
            root.activate_tab(&tab_other.id, window, cx);
            root.activate_tab(&tab_split.id, window, cx);
            window.activate_window();
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        left_host.calls.lock().unwrap().is_empty() && right_host.calls.lock().unwrap().is_empty(),
        "secondary local window must never auto-reclaim Controller::None terminals"
    );

    let reclaim_count = |host: &RecordingHost| {
        host.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|req| matches!(req, Request::terminal_reclaim_if_free { .. }))
            .count()
    };

    // 3a. Primary false -> true window activation auto-reclaims the whole split tab.
    visual_primary.update(|window, _| window.activate_window());
    visual_primary.run_until_parked();
    assert_eq!(reclaim_count(&left_host), 1);
    assert_eq!(reclaim_count(&right_host), 1);

    // 3b. Primary focus_pane auto-reclaims the whole split tab.
    primary
        .update(&mut visual_primary, |root, _, cx| {
            root.focus_pane(&second_pane, cx);
        })
        .unwrap();
    assert_eq!(reclaim_count(&left_host), 2);
    assert_eq!(reclaim_count(&right_host), 2);

    // 3c. Primary activate_tab auto-reclaims the whole split tab.
    primary
        .update(&mut visual_primary, |root, window, cx| {
            root.activate_tab(&tab_other.id, window, cx);
            root.activate_tab(&tab_split.id, window, cx);
            // Re-insert attached mirrors (ensure_active_tab_attached uses store.bridge in real daemon)
            root.attached
                .insert("direct-agent".into(), attached(left.clone(), cx, 96, 28));
            root.attached
                .insert("busy-shell".into(), attached(right.clone(), cx, 84, 28));
            root.reclaim_active_tab_if_free(cx);
        })
        .unwrap();
    assert_eq!(reclaim_count(&left_host), 3);
    assert_eq!(reclaim_count(&right_host), 3);
}

#[test]
fn remote_and_local_duplicate_precedence_reclaims_both_on_take_control() {
    use runner_app::pane_layout::{PaneLayout, TabSet};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let (host, terminal, _tx, _) = mirror_named("direct-agent", remote());
    let layout = PaneLayout::single(Some("direct-agent"), &[]);
    let row = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: "01ARZ3NDEKTSV4RRFFQ69G5F20".into(),
                parent_id: None,
                name: "Precedence".into(),
                layout: layout.serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, _| store.nodes = vec![row.clone()]);

    let subject = runner_core::protocol::window::Subject::DirectChat("direct-agent".into());
    core.windows.register("win-1");
    core.windows.set_subjects("win-1", vec![subject.clone()]);
    core.windows.register("win-2");
    core.windows.set_subjects("win-2", vec![subject.clone()]);
    let snap = core.windows.snapshot();
    store.update(&mut cx, |store, _| store.window_entries = snap);

    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "win-2".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = crate::AppRoute::Chat;
        root.tabs = TabSet::from_rows(&[row]);
        root.attached
            .insert("direct-agent".into(), attached(terminal, cx, 90, 26));
        root.refresh_chat_secondaries(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.refresh().unwrap();

    // Secondary window sees remote owner precedence -> ControlBar shows remote owner,
    // NOT Focus window (local duplicate is subordinated to remote owner).
    assert!(visual.debug_bounds("CONTROL_BAR").is_some());
    assert!(
        visual.debug_bounds("CONTROL_BAR_FOCUS_WINDOW").is_none(),
        "remote ownership takes precedence over local duplicate Focus window button"
    );
    window
        .read_with(&visual, |root, cx| {
            let layout = root.tabs.active().unwrap();
            let (kind, focus) = root.tab_control_bar_spec(layout, cx).unwrap();
            assert!(matches!(kind, ControlBarKind::Remote { .. }));
            assert!(focus.is_none());
        })
        .unwrap();

    // Clicking Take control atomically claims BOTH local window ownership AND terminal_take_back.
    let take_btn = visual.debug_bounds("CONTROL_BAR_TAKE_ACTION").unwrap();
    visual.simulate_click(take_btn.center(), Default::default());
    visual.run_until_parked();

    assert!(
        host.calls
            .lock()
            .unwrap()
            .iter()
            .any(|req| matches!(req, Request::terminal_take_back { .. })),
        "Take control must reclaim PTY control from the remote device"
    );
    assert_eq!(
        runner_core::protocol::window::is_secondary_for(
            &core.windows.snapshot(),
            "win-1",
            &subject,
        )
        .primary_label
        .as_deref(),
        Some("win-2"),
        "Take control must also transfer local window ownership to win-2"
    );
}

#[test]
fn passive_pane_supports_isolated_selection_copy_find_and_scroll_without_pty_writes() {
    struct DualMirrorHarness {
        primary: AttachedChat,
        passive: AttachedChat,
        style: super::super::element::TerminalStyle,
    }
    impl Render for DualMirrorHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .child(
                    div().w(gpui::px(400.)).h(gpui::px(300.)).child(
                        super::super::TerminalElement::new(
                            self.primary.terminal.clone(),
                            self.primary.terminal_interaction.clone(),
                            self.primary.terminal_input.clone(),
                            self.primary.terminal_focus.clone(),
                            true,
                            true,
                            self.style.clone(),
                        )
                        .scrollable(true),
                    ),
                )
                .child(
                    div().w(gpui::px(400.)).h(gpui::px(300.)).child(
                        super::super::TerminalElement::new(
                            self.passive.terminal.clone(),
                            self.passive.terminal_interaction.clone(),
                            self.passive.terminal_input.clone(),
                            self.passive.terminal_focus.clone(),
                            false,
                            false,
                            self.style.clone(),
                        )
                        .scrollable(true)
                        .passive_framing(true),
                    ),
                )
        }
    }

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (host, terminal, _tx, _ack) = mirror(TerminalController::Desktop);
    let mut payload = Vec::new();
    for i in 0..40 {
        payload
            .extend_from_slice(format!("line-{i:02} alpha https://example.com/{i}\r\n").as_bytes());
    }
    terminal.test_feed(1, &payload);

    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, cx| {
        let style = super::super::element::TerminalStyle {
            palette: runner_terminal::palette::RUNNER,
            font: crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx),
            font_size: 13.,
            app_zoom: 1.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            icon_font: None,
            copy_on_select: false,
        };
        DualMirrorHarness {
            primary: attached(terminal.clone(), cx, 80, 24),
            passive: attached(terminal.clone(), cx, 80, 24),
            style,
        }
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(gpui::px(800.), gpui::px(300.)));
    visual.refresh().unwrap();
    visual.run_until_parked();
    host.inputs.lock().unwrap().clear();
    host.sizes.lock().unwrap().clear();

    // Establish distinct selections on primary and passive panes (both use stable non-zero IDs).
    let (primary_sel_id, passive_sel_id) = window
        .read_with(&visual, |view, cx| {
            let primary_id = view
                .primary
                .terminal_interaction
                .read(cx)
                .active_selection_id();
            let passive_id = view
                .passive
                .terminal_interaction
                .read(cx)
                .active_selection_id();
            assert_ne!(primary_id, 0);
            assert_ne!(passive_id, 0);
            assert_ne!(primary_id, passive_id);
            assert_eq!(terminal.primary_selection_owner(), Some(primary_id));
            (primary_id, passive_id)
        })
        .unwrap();

    use runner_terminal::types::{Column, GridPoint, Line, SelectionKind, Side};
    terminal.start_selection_for(
        primary_sel_id,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    terminal.update_selection_for(
        primary_sel_id,
        GridPoint::new(Line(0), Column(6)),
        Side::Right,
    );
    terminal.start_selection_for(
        passive_sel_id,
        SelectionKind::Simple,
        GridPoint::new(Line(1), Column(8)),
        Side::Left,
    );
    terminal.update_selection_for(
        passive_sel_id,
        GridPoint::new(Line(1), Column(12)),
        Side::Right,
    );

    let primary_text = terminal
        .selection_text_for(primary_sel_id)
        .expect("primary selection");
    let passive_text = terminal
        .selection_text_for(passive_sel_id)
        .expect("passive selection");
    assert_ne!(primary_text, passive_text);

    // Copy on passive pane copies ONLY passive selection to clipboard.
    window
        .update(&mut visual, |view, _, cx| {
            let id = view
                .passive
                .terminal_interaction
                .read(cx)
                .active_selection_id();
            assert!(crate::terminal::input::copy_selection_for(
                &view.passive.terminal,
                id,
                cx
            ));
        })
        .unwrap();
    let clip = visual.read(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clip.as_deref(), Some(passive_text.as_str()));

    // TerminalFind on passive pane works and resolves matches against the shared mirror.
    window
        .update(&mut visual, |view, window, cx| {
            crate::terminal::find::tests::open_with_query(
                &view.passive.terminal_find,
                "alpha",
                window,
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |view, cx| {
            let snapshot = view.passive.terminal.viewport_snapshot();
            let highlights = view
                .passive
                .terminal_find
                .read(cx)
                .highlights(&snapshot)
                .expect("find highlights on passive mirror");
            assert!(!highlights.matches.is_empty());
        })
        .unwrap();

    // Passive scroll works without writing any bytes to the PTY.
    terminal.scroll_local(5);
    assert!(terminal.scroll_state().display_offset > 0);
    assert!(host.inputs.lock().unwrap().is_empty());
}

#[test]
fn reclaim_if_free_fits_all_siblings_even_when_early_desktop_frame_arrives_1563() {
    let cx = TestAppContext::single();
    let (host_a, term_a, _tx_a, _ack_a) = mirror_named("sib-a", TerminalController::None);
    let (host_b, term_b, tx_b, ack_b) = mirror_named("sib-b", TerminalController::None);

    // Build a wrapper host for sib-a whose reclaim_if_free immediately delivers a Desktop
    // frame onto sib-b (simulating daemon switching the whole control group on RPC #1!).
    struct EarlySiblingHost {
        inner: Arc<RecordingHost>,
        sibling_tx: mpsc::Sender<TerminalFrame>,
        sibling_ack: Mutex<mpsc::Receiver<()>>,
    }
    impl Transport for EarlySiblingHost {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            let is_reclaim = matches!(request, Request::terminal_reclaim_if_free { .. });
            let response = self.inner.call(request)?;
            if is_reclaim {
                change(
                    &self.sibling_tx,
                    &self.sibling_ack.lock().unwrap(),
                    1,
                    TerminalController::Desktop,
                );
            }
            Ok(response)
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, session: &str) -> Result<TerminalAttachment, ClientError> {
            self.inner.attach(session)
        }
        fn input(&self, session: &str, bytes: &[u8]) -> Result<(), ClientError> {
            self.inner.input(session, bytes)
        }
        fn resize(&self, session: &str, sub: u64, cols: u16, rows: u16, cw: u16, ch: u16) {
            self.inner.resize(session, sub, cols, rows, cw, ch);
        }
    }

    let (tx_a2, rx_a2) = mpsc::channel();
    let inner_a2 = Arc::new(RecordingHost {
        controller: Mutex::new(TerminalController::None),
        stream: Mutex::new(Some((tx_a2, rx_a2))),
        ..Default::default()
    });
    let early_a = Arc::new(EarlySiblingHost {
        inner: inner_a2.clone(),
        sibling_tx: tx_b,
        sibling_ack: Mutex::new(ack_b),
    });
    let mirror_a =
        TerminalMirror::attach(DaemonClient::new(early_a), "sib-a".into(), Arc::new(|| {}))
            .unwrap();
    let _ = (host_a, term_a);

    let (int_a, int_b) = cx.update(|cx| {
        let a = cx.new(|_| super::super::TerminalInteraction::new(mirror_a.clone()));
        a.update(cx, |i, _| {
            i.pane_size = Some(runner_app::terminal_resize::TerminalGridSize {
                cols: 105,
                rows: 32,
                cell_width: 0,
                cell_height: 0,
            })
        });
        let b = cx.new(|_| super::super::TerminalInteraction::new(term_b.clone()));
        b.update(cx, |i, _| {
            i.pane_size = Some(runner_app::terminal_resize::TerminalGridSize {
                cols: 74,
                rows: 41,
                cell_width: 0,
                cell_height: 0,
            })
        });
        (a, b)
    });

    cx.update(|cx| {
        assert!(reclaim_if_free_targets(
            &[(mirror_a.clone(), int_a), (term_b.clone(), int_b)],
            cx
        ));
    });

    // Even though RPC #1 transitioned sib-b to Desktop BEFORE RPC #2 ran, sib-b MUST still
    // receive terminal_reclaim_if_free at its exact measured (74, 41) size!
    assert!(matches!(
        inner_a2.calls.lock().unwrap().as_slice(),
        [Request::terminal_reclaim_if_free {
            cols: 105,
            rows: 32,
            ..
        }]
    ));
    assert!(
        matches!(
            host_b.calls.lock().unwrap().as_slice(),
            [Request::terminal_reclaim_if_free {
                cols: 74,
                rows: 41,
                ..
            }]
        ),
        "early sibling Desktop frame must not skip fitting sib-b, got {:?}",
        host_b.calls.lock().unwrap()
    );
}

#[test]
fn gpui_dual_pane_selection_survives_reversed_paint_order_and_hidden_pane_1563() {
    struct SwappableHarness {
        pane_a: AttachedChat,
        pane_b: AttachedChat,
        a_interactive: bool,
        b_interactive: bool,
        hide_a: bool,
        paint_b_first: bool,
        style: super::super::element::TerminalStyle,
    }
    impl Render for SwappableHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let make_el = |chat: &AttachedChat,
                           interactive: bool,
                           style: &super::super::element::TerminalStyle| {
                div().w(gpui::px(300.)).h(gpui::px(200.)).child(
                    super::super::TerminalElement::new(
                        chat.terminal.clone(),
                        chat.terminal_interaction.clone(),
                        chat.terminal_input.clone(),
                        chat.terminal_focus.clone(),
                        interactive,
                        interactive,
                        style.clone(),
                    )
                    .scrollable(true)
                    .passive_framing(!interactive),
                )
            };
            let a = (!self.hide_a).then(|| make_el(&self.pane_a, self.a_interactive, &self.style));
            let b = make_el(&self.pane_b, self.b_interactive, &self.style);
            let mut row = div().size_full().flex();
            if self.paint_b_first {
                row = row.child(b).children(a);
            } else {
                row = row.children(a).child(b);
            }
            row
        }
    }

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_, terminal, _tx, _ack) = mirror(TerminalController::Desktop);
    terminal.test_feed(1, b"alpha beta\r\ngamma delta\r\n");

    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, cx| {
        let style = super::super::element::TerminalStyle {
            palette: runner_terminal::palette::RUNNER,
            font: crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx),
            font_size: 13.,
            app_zoom: 1.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            icon_font: None,
            copy_on_select: false,
        };
        SwappableHarness {
            pane_a: attached(terminal.clone(), cx, 80, 24),
            pane_b: attached(terminal.clone(), cx, 80, 24),
            a_interactive: true,
            b_interactive: false,
            hide_a: false,
            paint_b_first: false,
            style,
        }
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.refresh().unwrap();

    let (id_a, id_b) = window
        .read_with(&visual, |view, cx| {
            (
                view.pane_a
                    .terminal_interaction
                    .read(cx)
                    .active_selection_id(),
                view.pane_b
                    .terminal_interaction
                    .read(cx)
                    .active_selection_id(),
            )
        })
        .unwrap();
    use runner_terminal::types::{Column, GridPoint, Line, SelectionKind, Side};
    terminal.start_selection_for(
        id_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    terminal.update_selection_for(id_a, GridPoint::new(Line(0), Column(4)), Side::Right);
    terminal.start_selection_for(
        id_b,
        SelectionKind::Simple,
        GridPoint::new(Line(1), Column(0)),
        Side::Left,
    );
    terminal.update_selection_for(id_b, GridPoint::new(Line(1), Column(4)), Side::Right);
    assert_eq!(terminal.selection_text_for(id_a).as_deref(), Some("alpha"));
    assert_eq!(terminal.selection_text_for(id_b).as_deref(), Some("gamma"));

    // Flip ownership A -> B while A is HIDDEN (so ONLY B paints and promotes FIRST!).
    window
        .update(&mut visual, |view, _, cx| {
            view.a_interactive = false;
            view.b_interactive = true;
            view.hide_a = true;
            view.paint_b_first = true;
            cx.notify();
        })
        .unwrap();
    visual.refresh().unwrap();
    assert_eq!(terminal.primary_selection_owner(), Some(id_b));
    assert_eq!(terminal.selection_text_for(id_b).as_deref(), Some("gamma"));
    assert_eq!(
        terminal.selection_text_for(id_a).as_deref(),
        Some("alpha"),
        "hidden demoted pane A must keep its selection when B promotes first"
    );

    // Unhide A later (still passive, painting AFTER B): must NOT demote B into A!
    window
        .update(&mut visual, |view, _, cx| {
            view.hide_a = false;
            cx.notify();
        })
        .unwrap();
    visual.refresh().unwrap();
    assert_eq!(terminal.primary_selection_owner(), Some(id_b));
    assert_eq!(terminal.selection_text_for(id_b).as_deref(), Some("gamma"));
    assert_eq!(terminal.selection_text_for(id_a).as_deref(), Some("alpha"));

    // Now flip back B -> A with B painted BEFORE A (reversed order, both visible).
    window
        .update(&mut visual, |view, _, cx| {
            view.a_interactive = true;
            view.b_interactive = false;
            view.paint_b_first = true;
            cx.notify();
        })
        .unwrap();
    visual.refresh().unwrap();
    assert_eq!(terminal.primary_selection_owner(), Some(id_a));
    assert_eq!(terminal.selection_text_for(id_a).as_deref(), Some("alpha"));
    assert_eq!(terminal.selection_text_for(id_b).as_deref(), Some("gamma"));
}
