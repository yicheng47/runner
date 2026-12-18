use gpui::prelude::*;
use gpui::{div, rems, AnyElement, App, SharedString, WeakEntity, Window};
use runner_app::ui::{
    Button, ButtonSize, ButtonVariant, CopyValueButton, IconButton, IconButtonSize,
};
use runner_core::protocol::runtime::{WslDistroState, WslStatusSnapshot};
use runner_core::protocol::{
    Runtime, RuntimeCatalogEntry, RuntimeExecutableStatus, RuntimeTaskKind,
    RuntimeUpdateState as State, RuntimeUpdateTask,
};

use crate::i18n::{text, tf};
use crate::NativeRoot;

pub(super) fn runtime_uses_wsl(runtime: &RuntimeExecutableStatus) -> bool {
    runtime.wsl_supported
        && runtime.execution_preference == runner_core::wsl_paths::ExecutionPreference::Wsl2
}

pub(super) fn runtime_wsl_ready(runtime: &RuntimeExecutableStatus) -> bool {
    runtime_uses_wsl(runtime)
        && runtime
            .wsl
            .as_ref()
            .is_some_and(|probe| probe.detected_path.is_some() && !probe.below_minimum)
}

pub(super) fn wsl_host_ready(wsl: Option<&WslStatusSnapshot>) -> bool {
    wsl.is_some_and(|w| {
        w.available && matches!(w.state, WslDistroState::Running | WslDistroState::Stopped)
    })
}

pub(super) fn wsl_missing(
    runtime: &RuntimeExecutableStatus,
    wsl: Option<&WslStatusSnapshot>,
) -> bool {
    wsl_host_ready(wsl)
        && runtime.wsl.as_ref().is_some_and(|p| {
            p.probed
                && p.detected_path.is_none()
                && p.error.as_deref().is_none_or(|e| e.trim().is_empty())
        })
}

pub(super) fn wsl_actions(
    prefix: &'static str,
    name: Runtime,
    catalog: Option<&RuntimeCatalogEntry>,
) -> AnyElement {
    let guide = catalog
        .map(|entry| entry.install_url.clone())
        .filter(|url| !url.is_empty());
    div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap_2()
        .child(
            Button::new(
                SharedString::from(format!("wsl-install-{name}")),
                crate::i18n::text("wsl.install_linux"),
            )
            .debug_selector(format!("{prefix}_WSL_INSTALL_{name}"))
            .icon("download.svg")
            .size(ButtonSize::Sm)
            .variant(ButtonVariant::Secondary)
            .disabled(true),
        )
        .children(guide.map(|url| {
            Button::new(
                SharedString::from(format!("wsl-guide-{name}")),
                crate::i18n::text("onboarding.install_guide"),
            )
            .debug_selector(format!("{prefix}_WSL_GUIDE_{name}"))
            .icon("external-link.svg")
            .size(ButtonSize::Sm)
            .variant(ButtonVariant::Ghost)
            .on_press(move |_, cx| cx.open_url(&url))
        }))
        .into_any_element()
}

pub(super) fn pending_install(
    tasks: &[RuntimeUpdateTask],
    runtime: Runtime,
) -> Option<&RuntimeUpdateTask> {
    tasks.iter().find(|task| {
        task.runtime == runtime
            && task.kind == RuntimeTaskKind::Install
            && task.state != State::Succeeded
    })
}

pub(super) fn failure_message(task: &RuntimeUpdateTask) -> Option<String> {
    if task.kind == RuntimeTaskKind::Install
        && task.state == State::Failed
        && task.exit_code == Some(0)
        && task.installed_version.is_none()
    {
        return Some(tf(
            "agent_updates.command_missing",
            &[("command", task.runtime.command()?.into())],
        ));
    }
    task.message.clone()
}

pub(super) fn needs_tool(runtime: &RuntimeExecutableStatus) -> Option<String> {
    runtime
        .install_missing_tool
        .as_ref()
        .map(|tool| tf("onboarding.needs_tool", &[("tool", tool.clone())]))
}

pub(super) fn command(
    runtime: &RuntimeExecutableStatus,
    catalog: Option<&RuntimeCatalogEntry>,
) -> Option<String> {
    runtime.install_command.clone().or_else(|| {
        catalog
            .map(|entry| entry.install_url.clone())
            .filter(|url| !url.is_empty())
    })
}

#[derive(IntoElement)]
struct CopyCommand {
    name: Runtime,
    value: String,
    selector: String,
    guide: bool,
}

impl RenderOnce for CopyCommand {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = SharedString::from(format!("copy-installer-{}-{}", self.name, self.guide));
        let button = window.use_keyed_state(id, cx, |_, cx| {
            CopyValueButton::new(
                cx.focus_handle(),
                None,
                crate::i18n::message(if self.guide {
                    "onboarding.copy_guide"
                } else {
                    "onboarding.copy"
                }),
            )
            .debug_selector(self.selector)
        });
        button.update(cx, |button, cx| button.set_value(Some(self.value), cx));
        button
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Surface {
    Setup { windows: bool },
    List { windows: bool },
    Detail { windows: bool },
}

pub(super) fn actions(
    surface: Surface,
    runtime: &RuntimeExecutableStatus,
    catalog: Option<&RuntimeCatalogEntry>,
    task: Option<&RuntimeUpdateTask>,
    root: WeakEntity<NativeRoot>,
) -> AnyElement {
    let name = runtime.name;
    let setup = matches!(surface, Surface::Setup { .. });
    let windows = match surface {
        Surface::Setup { windows } | Surface::List { windows } | Surface::Detail { windows } => {
            windows
        }
    };
    let prefix = if setup { "SETUP" } else { "AGENT" };
    let mut row = div().flex_none().flex().items_center().gap(rems(6. / 16.));
    if let Some(task) = task.filter(|task| task.state.active() || task.state == State::Succeeded) {
        let answer = task.state == State::MayNeedInput;
        if !setup {
            let caption = if answer {
                super::background_tasks::label(task)
            } else if task.state == State::Succeeded {
                text("ui.installed").into()
            } else {
                text("agent_updates.settings_installing").into()
            };
            row = row
                .when(!answer && task.state.active(), |row| {
                    row.child(runner_app::ui::button::spinner(
                        SharedString::from(format!("install-spinner-{name}")),
                        12.,
                        crate::theme::muted(),
                    ))
                })
                .child(
                    div()
                        .debug_selector(move || format!("AGENT_TASK_CAPTION_{name}"))
                        .text_size(crate::theme::text_meta())
                        .text_color(if answer {
                            crate::theme::warning()
                        } else {
                            crate::theme::muted()
                        })
                        .child(caption),
                );
        }
        if matches!(task.state, State::Running | State::MayNeedInput) {
            let output = task.clone();
            let shell = root.clone();
            let (action, label, icon) = if answer {
                ("ANSWER", "agent_updates.answer", "corner-down-left.svg")
            } else {
                ("OUTPUT", "agent_updates.show_output", "terminal.svg")
            };
            row = row.child(
                Button::new(
                    SharedString::from(format!("install-output-{name}")),
                    text(label),
                )
                .debug_selector(format!("{prefix}_INSTALL_{action}_{name}"))
                .icon(icon)
                .size(ButtonSize::Sm)
                .variant(ButtonVariant::Secondary)
                .on_press(move |window, cx| {
                    let _ = shell.update(cx, |root, cx| {
                        root.show_agent_task(output.clone(), window, cx)
                    });
                }),
            );
            let task = task.clone();
            row = row.child(
                div()
                    .debug_selector(move || format!("{prefix}_INSTALL_STOP_{name}"))
                    .child(
                        IconButton::new(
                            SharedString::from(format!("install-stop-{name}")),
                            "close.svg",
                        )
                        .size(IconButtonSize::Sm)
                        .tooltip(text("ui.stop"))
                        .on_press(move |_, cx| {
                            let _ = root
                                .update(cx, |root, cx| root.stop_or_dismiss_task(task.clone(), cx));
                        }),
                    ),
            );
        }
        return row.into_any_element();
    }
    if let Some(value) = command(runtime, catalog) {
        row = row.child(CopyCommand {
            name,
            value,
            guide: runtime.install_command.is_none(),
            selector: format!("{prefix}_COPY_{name}"),
        });
    }
    if let Some(url) = catalog
        .map(|entry| entry.install_url.clone())
        .filter(|url| !url.is_empty())
    {
        let id = SharedString::from(format!("install-guide-{name}"));
        let guide = if runtime.can_install && !matches!(surface, Surface::Detail { .. }) {
            IconButton::new(id, "external-link.svg")
                .size(IconButtonSize::Sm)
                .tooltip(text("onboarding.install_guide"))
                .on_press(move |_, cx| cx.open_url(&url))
                .into_any_element()
        } else {
            Button::new(id, text("onboarding.guide"))
                .icon("external-link.svg")
                .size(ButtonSize::Sm)
                .variant(ButtonVariant::Secondary)
                .tooltip(text("onboarding.install_guide"))
                .on_press(move |_, cx| cx.open_url(&url))
                .into_any_element()
        };
        row = row.child(
            div()
                .debug_selector(move || format!("{prefix}_GUIDE_{name}"))
                .child(guide),
        );
    }
    if runtime.can_install {
        let retry = task.is_some();
        let selector = match (setup, retry) {
            (true, false) => "SETUP_INSTALL",
            (true, true) => "SETUP_INSTALL_RETRY",
            (false, false) => "AGENT_ROW_INSTALL",
            (false, true) => "AGENT_TASK_RETRY",
        };
        row = row.child(
            Button::new(
                SharedString::from(format!("install-{name}")),
                text(match (windows, retry) {
                    (true, false) => "wsl.install_windows",
                    (true, true) => "wsl.retry_windows",
                    (_, true) => "onboarding.retry",
                    (_, false) => "onboarding.install",
                }),
            )
            .debug_selector(format!("{selector}_{name}"))
            .icon(if retry {
                "rotate-cw.svg"
            } else {
                "download.svg"
            })
            .size(ButtonSize::Sm)
            .variant(ButtonVariant::Secondary)
            .on_press(move |window, cx| {
                let _ = root.update(cx, |root, cx| root.start_agent_task(name, true, window, cx));
            }),
        );
    }
    row.into_any_element()
}
