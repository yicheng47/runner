//! Live terminal for a daemon-owned install or update task.

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, px, rems, AnyElement, App, Context, Entity, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, Render, Subscription, Task, Window,
};
use runner_app::terminal_ime::TerminalInput;
use runner_app::ui::button::spinner;
use runner_app::ui::{Button, ButtonSize, ButtonVariant, Scrollbar};
use runner_app::{Copy, CopyKeepSelection, Paste};
use runner_core::protocol::{ClientEvent, DaemonClient, Runtime};
use runner_terminal::terminal::{TerminalMirror, TerminalView};

use crate::app_settings;
use crate::app_store::AppStore;
use crate::chat_icon::ChatIcon;
use crate::surfaces::app_shell::terminal_style_for;
use crate::terminal::element::{TerminalElement, TerminalInteraction, TerminalStyle};
use crate::{theme, NativeRoot};

const PANEL_WIDTH: f32 = 640.;
const TERMINAL_HEIGHT: f32 = 320.;
type CloseHandler = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct AgentUpdateRequest {
    pub(crate) terminal: Option<(
        DaemonClient,
        crate::surfaces::remote_client::transport::AttachmentLifetime,
    )>,
    pub(crate) task_id: String,
    pub(crate) runtime: Runtime,
    pub(crate) kind: runner_core::protocol::RuntimeTaskKind,
    pub(crate) display_name: String,
    /// The host installer command or the catalog executable for an update.
    pub(crate) command: String,
    pub(crate) installed: String,
    pub(crate) available: String,
}

impl AgentUpdateRequest {
    fn command_label(&self) -> String {
        if self.kind == runner_core::protocol::RuntimeTaskKind::Install {
            return self.command.clone();
        }
        let catalog = runner_core::protocol::runtime_metadata::catalog_for(self.runtime);
        let args = catalog
            .map(|definition| definition.update_args.join(" "))
            .unwrap_or_default();
        format!("{} {args}", self.command).trim().to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    Starting,
    Running,
    Verifying,
    Succeeded {
        version: Option<String>,
        running_sessions: usize,
    },
    Failed(String),
}

impl Phase {
    fn dismissible(&self) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FooterTone {
    Text,
    Muted,
    Warning,
    Danger,
}

#[derive(Debug, PartialEq, Eq)]
struct Footer {
    lines: Vec<(String, FooterTone)>,
    busy: bool,
    button: Option<&'static str>,
}

fn footer(
    phase: &Phase,
    waiting: bool,
    request: &AgentUpdateRequest,
    input_error: Option<&str>,
) -> Footer {
    let line = |text: String, tone| Footer {
        lines: vec![(text, tone)],
        busy: false,
        button: None,
    };
    let mut footer = match phase {
        Phase::Starting => Footer {
            busy: true,
            ..line(
                crate::i18n::tf(
                    "format.starting",
                    &[("command", (request.command_label()).to_string())],
                ),
                FooterTone::Muted,
            )
        },
        Phase::Running if waiting => line(
            crate::i18n::tf(
                "agent_updates.input_warning",
                &[("runtime", request.display_name.clone())],
            ),
            FooterTone::Warning,
        ),
        Phase::Running => Footer {
            busy: true,
            ..line(
                crate::i18n::tf(
                    "format.running",
                    &[("command", (request.command_label()).to_string())],
                ),
                FooterTone::Muted,
            )
        },
        Phase::Verifying => Footer {
            busy: true,
            ..line(
                crate::i18n::text("ui.checking_the_installed_version").into(),
                FooterTone::Muted,
            )
        },
        Phase::Succeeded {
            version,
            running_sessions,
        } => {
            let install = request.kind == runner_core::protocol::RuntimeTaskKind::Install;
            let mut lines = vec![(
                version.as_ref().map_or_else(
                    || {
                        crate::i18n::tf(
                            if install {
                                "agent_updates.install_finished"
                            } else {
                                "format.update_finished"
                            },
                            &[("runtime", (request.display_name).to_string())],
                        )
                    },
                    |version| {
                        crate::i18n::tf(
                            if install {
                                "agent_updates.installed_version"
                            } else {
                                "format.is_now"
                            },
                            &[
                                ("runtime", (request.display_name).to_string()),
                                ("version", (version).to_string()),
                            ],
                        )
                    },
                ),
                FooterTone::Text,
            )];
            if *running_sessions > 0 {
                lines.push((
                    crate::i18n::tf(
                        "format.running_sessions_keep_until_they_relaunch",
                        &[("version", (request.installed).to_string())],
                    ),
                    FooterTone::Muted,
                ));
            }
            Footer {
                lines,
                busy: false,
                button: Some(crate::i18n::text("ui.done")),
            }
        }
        Phase::Failed(message) => Footer {
            button: Some(crate::i18n::text("ui.close")),
            ..line(message.clone(), FooterTone::Danger)
        },
    };
    if *phase == Phase::Running {
        if let Some(error) = input_error {
            footer.lines.push((error.to_owned(), FooterTone::Danger));
        }
    }
    footer.button = Some(crate::i18n::text("agent_updates.hide"));
    footer
}

fn exit_message(kind: runner_core::protocol::RuntimeTaskKind, exit_code: Option<i32>) -> String {
    match exit_code {
        Some(code) => crate::i18n::tf("format.exited_with_code", &[("code", (code).to_string())]),
        None if kind == runner_core::protocol::RuntimeTaskKind::Install => {
            crate::i18n::text("agent_updates.no_exit_code_install").into()
        }
        None => crate::i18n::text("ui.the_update_ended_without_an_exit_code").into(),
    }
}

/// A first guess at the terminal grid; the element resizes the PTY to the
/// grid it actually lays out on first paint.
fn initial_grid(style: &TerminalStyle, scale_factor: f32) -> (u16, u16) {
    let cell_width = style.font_size * 0.6;
    let line_height = style.raw_line_height();
    let width = (PANEL_WIDTH - 44. - 28.) * style.app_zoom;
    let height = (TERMINAL_HEIGHT - 24.) * style.app_zoom;
    crate::terminal::grid::measure_terminal_grid(
        width,
        height,
        cell_width,
        line_height,
        scale_factor,
    )
    .map(|grid| (grid.cols.max(20), grid.rows.max(5)))
    .unwrap_or((20, 5))
}

struct UpdateTerminal {
    terminal: Arc<TerminalMirror>,
    _view: TerminalView,
    interaction: Entity<TerminalInteraction>,
    input: Entity<TerminalInput>,
    scrollbar: Entity<Scrollbar>,
    focus: FocusHandle,
}

pub(crate) struct AgentUpdateDialog {
    request: AgentUpdateRequest,
    app_store: Entity<AppStore>,
    phase: Phase,
    waiting: bool,
    terminal: Option<UpdateTerminal>,
    exit: Arc<Mutex<Option<Option<i32>>>>,
    input_error: Arc<Mutex<Option<String>>>,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    close: CloseHandler,
    terminal_settings_revision: u64,
    _settings: Subscription,
    _tasks: Vec<Task<()>>,
    cancel: Option<futures::channel::oneshot::Sender<()>>,
}

impl AgentUpdateDialog {
    fn new(
        request: AgentUpdateRequest,
        app_store: Entity<AppStore>,
        close: CloseHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let previous_focus = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let terminal_settings_revision = app_store.read(cx).revisions.terminal_settings;
        let settings = cx.observe(&app_store, |this: &mut Self, store, cx| {
            let revision = store.read(cx).revisions.terminal_settings;
            if revision == this.terminal_settings_revision {
                return;
            }
            this.terminal_settings_revision = revision;
            if let Some(update) = &this.terminal {
                let settings = &store.read(cx).settings;
                update
                    .terminal
                    .set_palette(terminal_style_for(settings, cx).palette);
                app_settings::configure_terminal(&update.terminal, settings);
            }
            cx.notify();
        });
        Self {
            request,
            app_store,
            phase: Phase::Starting,
            waiting: false,
            terminal: None,
            exit: Arc::new(Mutex::new(None)),
            input_error: Arc::new(Mutex::new(None)),
            focus,
            previous_focus,
            close,
            terminal_settings_revision,
            _settings: settings,
            _tasks: Vec::new(),
            cancel: None,
        }
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = self
            .request
            .terminal
            .as_ref()
            .map(|(client, _)| client.clone())
            .unwrap_or_else(|| self.app_store.read(cx).client.clone());
        let size = initial_grid(
            &terminal_style_for(&self.app_store.read(cx).settings, cx),
            window.scale_factor(),
        );
        let (wake_tx, mut wake_rx) = futures::channel::mpsc::unbounded::<()>();
        let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = wake_tx.unbounded_send(());
        });
        let (cancel, cancelled) = futures::channel::oneshot::channel();
        self.cancel = Some(cancel);
        let start = {
            let exit = Arc::clone(&self.exit);
            let input_error = Arc::clone(&self.input_error);
            let id = self.request.task_id.clone();
            cx.background_spawn(async move {
                start_update(client, id, size, exit, input_error, waker, cancelled)
                    .map_err(|error| error.to_string())
            })
        };
        let started = cx.spawn_in(window, async move |this, cx| {
            let result = start.await;
            let _ = this.update_in(cx, |this, window, cx| this.started(result, window, cx));
        });
        let wakes = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while wake_rx.next().await.is_some() {
                while wake_rx.try_recv().is_ok() {}
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        });
        let ticks = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            match this.update(cx, |this, cx| {
                this.tick(cx);
                !this.phase.dismissible()
            }) {
                Ok(true) => {}
                _ => break,
            }
        });
        self._tasks = vec![started, wakes, ticks];
    }

    pub(crate) fn restore_focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(focus) = &self.previous_focus {
            focus.focus(window, cx);
        }
    }

    fn started(
        &mut self,
        result: Result<Arc<TerminalMirror>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal = match result {
            Ok(terminal) => terminal,
            Err(error) => {
                self.phase = Phase::Failed(error);
                cx.notify();
                return;
            }
        };
        let settings = self.app_store.read(cx).settings.clone();
        terminal.set_palette(terminal_style_for(&settings, cx).palette);
        app_settings::configure_terminal(&terminal, &settings);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.terminal = Some(UpdateTerminal {
            _view: terminal.view(),
            interaction: cx.new(|_| TerminalInteraction::new(Arc::clone(&terminal))),
            input: cx.new(|_| TerminalInput::new(Arc::clone(&terminal))),
            scrollbar: cx.new(|_| Scrollbar::terminal(Arc::clone(&terminal))),
            terminal,
            focus,
        });
        self.tick(cx);
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub(crate) fn task_id(&self) -> &str {
        &self.request.task_id
    }

    pub(crate) fn apply_task(
        &mut self,
        task: &runner_core::protocol::RuntimeUpdateTask,
        cx: &mut Context<Self>,
    ) {
        use runner_core::protocol::RuntimeUpdateState as State;
        self.waiting = task.state == State::MayNeedInput;
        self.phase = match task.state {
            State::Succeeded => Phase::Succeeded {
                version: task.installed_version.clone(),
                running_sessions: task.running_sessions,
            },
            State::Failed | State::BrokenAfterStop => Phase::Failed(
                super::agent_install::failure_message(task)
                    .unwrap_or_else(|| exit_message(task.kind, task.exit_code)),
            ),
            State::Verifying => Phase::Verifying,
            _ => Phase::Running,
        };
        cx.notify();
    }

    /// Closing reads this dialog to restore focus, so it waits until the
    /// update that called `dismiss` has released the dialog.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase.dismissible() {
            let close = self.close.clone();
            window.defer(cx, move |window, cx| close(window, cx));
        }
    }

    fn on_terminal_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(attached) = &self.terminal else {
            return;
        };
        let option_is_meta = self.app_store.read(cx).settings.option_as_meta.is_meta(cx);
        match crate::terminal::input::handle_key(
            &attached.terminal,
            attached.input.read(cx).is_composing(),
            &event.keystroke,
            option_is_meta,
            cx,
        ) {
            Ok(true) => {
                cx.stop_propagation();
                cx.notify();
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!("agent update terminal input failed: {error}");
                *self.input_error.lock().unwrap() = Some(error.to_string());
                cx.notify();
                cx.stop_propagation();
            }
        }
    }

    fn on_terminal_paste(&mut self, cx: &mut Context<Self>) {
        let Some(attached) = &self.terminal else {
            return;
        };
        if let Err(error) =
            crate::terminal::input::paste_text_from_clipboard(&attached.terminal, cx)
        {
            tracing::warn!("agent update terminal paste failed: {error}");
            *self.input_error.lock().unwrap() = Some(error.to_string());
            cx.notify();
        }
    }

    fn on_terminal_copy(&mut self, cx: &mut Context<Self>) {
        if let Some(attached) = &self.terminal {
            crate::terminal::input::copy_selection(&attached.terminal, cx);
        }
    }

    fn on_terminal_copy_preserving_selection(&mut self, cx: &mut Context<Self>) {
        let copied = self.terminal.as_ref().is_some_and(|attached| {
            let selection_id = attached.interaction.read(cx).active_selection_id();
            crate::terminal::input::copy_selection_preserving_for(
                &attached.terminal,
                selection_id,
                cx,
            )
        });
        if !copied {
            cx.propagate();
        }
    }

    fn render_terminal(&self, style: TerminalStyle, cx: &mut Context<Self>) -> AnyElement {
        let background = crate::terminal::element::to_hsla(style.palette.background, 1.);
        let Some(attached) = &self.terminal else {
            return div().absolute().inset_0().bg(background).into_any_element();
        };
        let running = self.phase == Phase::Running;
        div()
            .id("agent-update-terminal")
            .debug_selector(|| "AGENT_UPDATE_TERMINAL".into())
            .absolute()
            .inset_0()
            .key_context("Terminal")
            .track_focus(&attached.focus)
            .flex()
            .py_3()
            .pl_3()
            .pr_1()
            .bg(background)
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.on_terminal_copy(cx)))
            .on_action(cx.listener(|this, _: &CopyKeepSelection, _, cx| {
                this.on_terminal_copy_preserving_selection(cx);
            }))
            .when(running, |surface| {
                surface
                    .on_key_down(cx.listener(|this, event, _, cx| this.on_terminal_key(event, cx)))
                    .on_action(cx.listener(|this, _: &Paste, _, cx| this.on_terminal_paste(cx)))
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
                            Arc::clone(&attached.terminal),
                            attached.interaction.clone(),
                            attached.input.clone(),
                            attached.focus.clone(),
                            running,
                            running,
                            style,
                        )
                        .scrollable(true),
                    )
                    .child(attached.scrollbar.clone()),
            )
            .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let footer = footer(
            &self.phase,
            self.waiting,
            &self.request,
            self.input_error.lock().unwrap().as_deref(),
        );
        let done = cx.weak_entity();
        div()
            .debug_selector(|| "AGENT_UPDATE_FOOTER".into())
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .min_w(px(0.))
                    .flex()
                    .items_start()
                    .gap_2()
                    .children(
                        footer
                            .busy
                            .then(|| spinner("agent-update-spinner", 12., theme::muted())),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .children(footer.lines.into_iter().map(|(text, tone)| {
                                div()
                                    .when(footer.busy, |line| line.truncate())
                                    .when(!footer.busy, |line| line.whitespace_normal())
                                    .text_size(theme::text_ui())
                                    .line_height(rems(18. / 16.))
                                    .text_color(match tone {
                                        FooterTone::Text => theme::text(),
                                        FooterTone::Muted => theme::muted(),
                                        FooterTone::Warning => theme::warning(),
                                        FooterTone::Danger => theme::danger(),
                                    })
                                    .child(text)
                            })),
                    ),
            )
            .children(footer.button.map(|label| {
                div()
                    .flex_none()
                    .debug_selector(|| "AGENT_UPDATE_CLOSE".into())
                    .child(
                        Button::new("agent-update-close", label)
                            .size(ButtonSize::Sm)
                            .variant(if label == crate::i18n::text("ui.done") {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Secondary
                            })
                            .on_press(move |window, cx| {
                                let _ = done.update(cx, |dialog, cx| dialog.dismiss(window, cx));
                            }),
                    )
            }))
            .into_any_element()
    }
}

fn start_update(
    client: DaemonClient,
    id: String,
    size: (u16, u16),
    exit: Arc<Mutex<Option<Option<i32>>>>,
    input_error: Arc<Mutex<Option<String>>>,
    waker: Arc<dyn Fn() + Send + Sync>,
    cancelled: futures::channel::oneshot::Receiver<()>,
) -> anyhow::Result<Arc<TerminalMirror>> {
    let mut events = client.subscribe();
    let terminal = TerminalMirror::attach(client.clone(), id.clone(), Arc::clone(&waker))?;
    terminal.resize(size.0, size.1, 0, 0);
    std::thread::spawn(move || {
        futures::executor::block_on(async move {
            use futures::FutureExt;
            let cancelled = cancelled.fuse();
            futures::pin_mut!(cancelled);
            loop {
                let event = futures::select! { _ = cancelled => break, event = events.recv().fuse() => match event { Ok(event) => event, Err(_) => break } };
                if let Some(exited) = record_terminal_event(&event, &id, &exit, &input_error) {
                    (waker)();
                    if exited {
                        break;
                    }
                }
            }
        })
    });
    Ok(terminal)
}

fn record_terminal_event(
    event: &ClientEvent,
    id: &str,
    exit: &Mutex<Option<Option<i32>>>,
    input_error: &Mutex<Option<String>>,
) -> Option<bool> {
    if event.payload.get("session_id").and_then(|id| id.as_str()) != Some(id) {
        return None;
    }
    match event.name.as_str() {
        "session/input-error" => {
            *input_error.lock().unwrap() = event
                .payload
                .get("message")
                .and_then(|message| message.as_str())
                .map(str::to_owned);
            Some(false)
        }
        "session/exit" => {
            *exit.lock().unwrap() = Some(
                event
                    .payload
                    .get("exit_code")
                    .and_then(|code| code.as_i64())
                    .and_then(|code| i32::try_from(code).ok()),
            );
            Some(true)
        }
        _ => None,
    }
}

impl Drop for AgentUpdateDialog {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }
}

impl Render for AgentUpdateDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = terminal_style_for(&self.app_store.read(cx).settings, cx);
        let mark = ChatIcon::for_runtime(self.request.runtime.key());
        let install = self.request.kind == runner_core::protocol::RuntimeTaskKind::Install;
        let title = crate::i18n::tf(
            if install {
                "agent_updates.installing"
            } else {
                "format.updating"
            },
            &[("runtime", (self.request.display_name).to_string())],
        );
        let subtitle = if install {
            self.request.command_label()
        } else {
            format!(
                "{} → {} · {}",
                self.request.installed,
                self.request.available,
                self.request.command_label()
            )
        };
        let close = cx.weak_entity();
        let terminal = self.render_terminal(style.clone(), cx);
        let footer = self.render_footer(cx);
        let terminal_background = crate::terminal::element::to_hsla(style.palette.background, 1.);
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(gpui::rgba(0x00000099))
            .occlude()
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.dismiss(window, cx)),
            )
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.dismiss(window, cx);
                }
            }))
            .child(
                div()
                    .debug_selector(|| "AGENT_UPDATE_PANEL".into())
                    .w_full()
                    .max_w(rems(PANEL_WIDTH / 16.))
                    .flex()
                    .flex_col()
                    .gap(rems(14. / 16.))
                    .rounded(rems(14. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .px(rems(22. / 16.))
                    .py(rems(20. / 16.))
                    .shadow_2xl()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(12. / 16.))
                            .child(mark.render(
                                rems(20. / 16.),
                                mark.color(theme::text(), true),
                                true,
                            ))
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(rems(2. / 16.))
                                    .child(
                                        div()
                                            .text_size(theme::text_title())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme::UI_MONOSPACE_FONT)
                                            .text_size(theme::text_meta())
                                            .text_color(theme::muted())
                                            .truncate()
                                            .child(subtitle),
                                    ),
                            )
                            .child(
                                Button::new("agent-update-x", "×")
                                    .size(ButtonSize::Sm)
                                    .variant(ButtonVariant::Ghost)
                                    .on_press(move |window, cx| {
                                        let _ = close
                                            .update(cx, |dialog, cx| dialog.dismiss(window, cx));
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(rems(TERMINAL_HEIGHT / 16.))
                            .overflow_hidden()
                            .rounded(rems(10. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(terminal_background)
                            .child(terminal),
                    )
                    .child(footer),
            )
            .map(crate::platform_ui::window_scrim)
    }
}

impl NativeRoot {
    pub(crate) fn open_agent_update(
        &mut self,
        request: AgentUpdateRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.agent_update.is_some() {
            return;
        }
        let root = cx.weak_entity();
        let close: CloseHandler = Rc::new(move |window: &mut Window, cx: &mut App| {
            let _ = root.update(cx, |root, cx| root.close_agent_update(window, cx));
        });
        let app_store = self.app_store.clone();
        self.agent_update = Some(cx.new(|cx| {
            let mut dialog = AgentUpdateDialog::new(request, app_store, close, window, cx);
            dialog.start(window, cx);
            dialog
        }));
        cx.notify();
    }

    pub(crate) fn close_agent_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.agent_update.take() {
            dialog.update(cx, |dialog, cx| dialog.restore_focus(window, cx));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> AgentUpdateRequest {
        AgentUpdateRequest {
            terminal: None,
            task_id: "update".into(),
            runtime: Runtime::Codex,
            kind: runner_core::protocol::RuntimeTaskKind::Update,
            display_name: "Codex".into(),
            command: "codex".into(),
            installed: "0.153.4".into(),
            available: "0.155.0".into(),
        }
    }

    #[test]
    fn install_request_formats_command_and_completion() {
        let mut request = request();
        request.kind = runner_core::protocol::RuntimeTaskKind::Install;
        request.command = "irm https://chatgpt.com/codex/install.ps1 | iex".into();
        assert_eq!(
            request.command_label(),
            "irm https://chatgpt.com/codex/install.ps1 | iex"
        );
        assert_eq!(
            footer(
                &Phase::Succeeded {
                    version: Some("0.155.0".into()),
                    running_sessions: 0,
                },
                false,
                &request,
                None,
            ),
            Footer {
                lines: vec![("Codex 0.155.0 installed".into(), FooterTone::Text)],
                busy: false,
                button: Some(crate::i18n::text("agent_updates.hide")),
            }
        );
    }

    #[test]
    fn footer_follows_the_four_states() {
        let request = request();
        assert_eq!(request.command_label(), "codex update");
        assert_eq!(
            footer(&Phase::Running, false, &request, None),
            Footer {
                lines: vec![("Running codex update…".into(), FooterTone::Muted)],
                busy: true,
                button: Some(crate::i18n::text("agent_updates.hide")),
            }
        );
        assert_eq!(
            footer(&Phase::Running, true, &request, None),
            Footer {
                lines: vec![(
                    "Codex may be waiting for your input. Typing goes to the installer.".into(),
                    FooterTone::Warning
                )],
                busy: false,
                button: Some(crate::i18n::text("agent_updates.hide")),
            }
        );
        assert_eq!(
            footer(
                &Phase::Succeeded {
                    version: Some("0.155.0".into()),
                    running_sessions: 0,
                },
                false,
                &request,
                None
            ),
            Footer {
                lines: vec![("Codex is now 0.155.0.".into(), FooterTone::Text)],
                busy: false,
                button: Some(crate::i18n::text("agent_updates.hide")),
            }
        );
        assert_eq!(
            footer(
                &Phase::Succeeded {
                    version: Some("0.155.0".into()),
                    running_sessions: 3,
                },
                false,
                &request,
                None
            )
            .lines,
            [
                ("Codex is now 0.155.0.".into(), FooterTone::Text),
                (
                    "Running sessions keep 0.153.4 until they relaunch.".into(),
                    FooterTone::Muted
                ),
            ]
        );
        assert_eq!(
            footer(
                &Phase::Failed(exit_message(
                    runner_core::protocol::RuntimeTaskKind::Update,
                    Some(243)
                )),
                false,
                &request,
                None
            ),
            Footer {
                lines: vec![("Exited with code 243.".into(), FooterTone::Danger)],
                busy: false,
                button: Some(crate::i18n::text("agent_updates.hide")),
            }
        );
        assert!(footer(&Phase::Starting, false, &request, None)
            .button
            .is_some());
        assert!(footer(&Phase::Verifying, false, &request, None)
            .button
            .is_some());
    }

    #[test]
    fn every_update_phase_can_be_hidden() {
        assert!(Phase::Starting.dismissible());
        assert!(Phase::Running.dismissible());
        assert!(Phase::Verifying.dismissible());
        assert!(Phase::Succeeded {
            version: None,
            running_sessions: 0
        }
        .dismissible());
        assert!(Phase::Failed("Exited with code 1.".into()).dismissible());
    }

    fn test_store(path: &std::path::Path, cx: &mut gpui::TestAppContext) -> Entity<AppStore> {
        use runner_daemon::{db, session, shell_path};
        use std::sync::RwLock;
        let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
        let runtime_discovery =
            Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
        let core = crate::test_support::core(
            Arc::new(db::open_fixture_pool(&path.join("runner.db")).unwrap()),
            path.into(),
            session::SessionManager::new(
                runtime_shell_env.clone(),
                runtime_discovery.clone(),
                Arc::new(session::pty_runtime::PtyRuntime::new()),
            ),
            runtime_shell_env,
            runtime_discovery,
        );
        cx.new(|cx| {
            AppStore::new(
                core,
                None,
                None,
                path.join("settings.json"),
                app_settings::AppSettings::default(),
                None,
                cx,
            )
        })
    }

    #[test]
    fn queued_update_input_errors_are_scoped_and_visible_in_the_running_footer() {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = gpui::TestAppContext::single();
        let store = test_store(temp.path(), &mut cx);
        let core = cx.update(|cx| store.read(cx).test_core.clone());
        let client = runner_daemon::daemon::InProcessTransport::client(core.clone());
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("update", (80, 24), &core.db, &events)
            .unwrap();
        let mut received = client.subscribe();
        let mirror = TerminalMirror::attach(client, "update".into(), Arc::new(|| {})).unwrap();
        mirror.paste("x").unwrap();
        let event = futures::executor::block_on(received.recv()).unwrap();
        assert_eq!(event.name, "session/input-error");
        let exit = Mutex::new(None);
        let input_error = Mutex::new(None);
        assert_eq!(
            record_terminal_event(&event, "other-update", &exit, &input_error),
            None
        );
        assert!(input_error.lock().unwrap().is_none());
        assert_eq!(
            record_terminal_event(&event, "update", &exit, &input_error),
            Some(false)
        );
        let input_error = input_error.lock().unwrap();
        let footer = footer(&Phase::Running, false, &request(), input_error.as_deref());
        assert!(footer
            .lines
            .iter()
            .any(|(text, tone)| text.contains("session not found") && *tone == FooterTone::Danger));
        assert_eq!(footer.button, Some(crate::i18n::text("agent_updates.hide")));
        assert!(exit.lock().unwrap().is_none());
    }

    #[test]
    fn an_open_update_terminal_follows_terminal_settings_changes() {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = gpui::TestAppContext::single();
        let store = test_store(temp.path(), &mut cx);
        let core = cx.update(|cx| store.read(cx).test_core.clone());
        let client = runner_daemon::daemon::InProcessTransport::client(core.clone());
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("update", (80, 24), &core.db, &events)
            .unwrap();
        let mirror = TerminalMirror::attach(client, "update".into(), Arc::new(|| {})).unwrap();
        let _window = cx.add_window(|window, cx| {
            let dialog = cx.new(|cx| {
                AgentUpdateDialog::new(request(), store.clone(), Rc::new(|_, _| {}), window, cx)
            });
            dialog.update(cx, |dialog, cx| {
                dialog.started(Ok(Arc::clone(&mirror)), window, cx)
            });
            Host(dialog)
        });
        cx.run_until_parked();
        let blinks = |mirror: &TerminalMirror| {
            mirror.flush();
            mirror.cursor_style().blinking
        };
        assert!(!blinks(&mirror));

        store.update(&mut cx, |store, cx| {
            store.update_settings(
                |settings| {
                    settings.terminal_cursor_blink = true;
                    true
                },
                false,
                cx,
            )
        });
        cx.run_until_parked();
        assert!(blinks(&mirror));
    }

    struct Host(Entity<AgentUpdateDialog>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[test]
    fn escape_hides_a_prompting_update_with_its_attached_terminal_focused() {
        use gpui::{px, size, TestAppContext, VisualTestContext};
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = test_store(temp.path(), &mut cx);
        let core = cx.update(|cx| store.read(cx).test_core.clone());
        let client = runner_daemon::daemon::InProcessTransport::client(core.clone());
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("update", (80, 24), &core.db, &events)
            .unwrap();
        let mirror = TerminalMirror::attach(client, "update".into(), Arc::new(|| {})).unwrap();
        let closes = Rc::new(std::cell::Cell::new(0));
        let counter = Rc::clone(&closes);
        let window = cx.add_window(|window, cx| {
            let close: CloseHandler = Rc::new(move |_, _| counter.set(counter.get() + 1));
            let dialog = cx.new(|cx| AgentUpdateDialog::new(request(), store, close, window, cx));
            dialog.update(cx, |dialog, cx| {
                dialog.phase = Phase::Running;
                dialog.waiting = true;
                dialog.started(Ok(mirror), window, cx);
            });
            Host(dialog)
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(size(px(1200.), px(800.)));
        visual.run_until_parked();
        window
            .update(&mut visual, |host, window, cx| {
                assert!(host
                    .0
                    .read(cx)
                    .terminal
                    .as_ref()
                    .unwrap()
                    .focus
                    .is_focused(window));
            })
            .unwrap();

        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        assert_eq!(closes.get(), 1);
        window
            .read_with(&visual, |host, cx| {
                let dialog = host.0.read(cx);
                assert_eq!(dialog.phase, Phase::Running);
                assert!(dialog.waiting);
                assert!(dialog.terminal.is_some());
                assert!(dialog.input_error.lock().unwrap().is_none());
            })
            .unwrap();
    }

    /// Builds the dialog without `start`, so no update process ever runs.
    #[test]
    fn running_and_finished_updates_can_hide_with_escape_scrim_and_button() {
        use gpui::{point, px, size, Modifiers, TestAppContext, VisualTestContext};
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = test_store(temp.path(), &mut cx);
        let closes = Rc::new(std::cell::Cell::new(0));
        let counter = Rc::clone(&closes);
        let dialog_slot: Rc<std::cell::RefCell<Option<Entity<AgentUpdateDialog>>>> = Rc::default();
        let closing = Rc::clone(&dialog_slot);
        let window = cx.add_window(|window, cx| {
            // Like `NativeRoot::close_agent_update`, the handler updates the
            // dialog, which panics if it runs while the dialog is updating.
            let close: CloseHandler = Rc::new(move |window, cx| {
                if let Some(dialog) = closing.borrow().as_ref() {
                    dialog.update(cx, |dialog, cx| dialog.restore_focus(window, cx));
                }
                counter.set(counter.get() + 1);
            });
            let dialog = cx.new(|cx| AgentUpdateDialog::new(request(), store, close, window, cx));
            *dialog_slot.borrow_mut() = Some(dialog.clone());
            Host(dialog)
        });
        let host = window.update(&mut cx, |host, _, _| host.0.clone()).unwrap();
        let mut window = VisualTestContext::from_window(window.into(), &cx);
        let viewport = size(px(1200.), px(800.));
        window.simulate_resize(viewport);
        host.update(&mut window, |dialog, cx| {
            dialog.phase = Phase::Running;
            cx.notify();
        });
        window.run_until_parked();

        let panel = window.debug_bounds("AGENT_UPDATE_PANEL").unwrap();
        let footer = window.debug_bounds("AGENT_UPDATE_FOOTER").unwrap();
        assert!((panel.center().x - viewport.width / 2.).abs() <= px(1.));
        assert!((panel.center().y - viewport.height / 2.).abs() <= px(1.));
        assert!(footer.bottom() <= panel.bottom());

        window.simulate_keystrokes("escape");
        window.simulate_click(point(px(8.), px(8.)), Modifiers::default());
        window.run_until_parked();
        assert_eq!(closes.get(), 2);

        host.update(&mut window, |dialog, cx| {
            dialog.phase = Phase::Failed(exit_message(
                runner_core::protocol::RuntimeTaskKind::Update,
                Some(1),
            ));
            cx.notify();
        });
        window.run_until_parked();
        window.simulate_click(point(px(8.), px(8.)), Modifiers::default());
        window.run_until_parked();
        assert_eq!(closes.get(), 3);
        window.simulate_keystrokes("escape");
        window.run_until_parked();
        assert_eq!(closes.get(), 4);

        host.update(&mut window, |dialog, cx| {
            dialog.phase = Phase::Succeeded {
                version: Some("0.155.0".into()),
                running_sessions: 0,
            };
            cx.notify();
        });
        window.run_until_parked();
        let done = window.debug_bounds("AGENT_UPDATE_CLOSE").unwrap();
        window.simulate_click(done.center(), Modifiers::default());
        window.run_until_parked();
        assert_eq!(closes.get(), 5);
    }
}
