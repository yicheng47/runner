use super::*;
use crate::surfaces::agent_install::{self, Surface};

impl AgentsPane {
    pub(super) fn render_refresh(&self, cx: &mut Context<Self>) -> Button {
        let checking = self.refreshing
            || self
                .status
                .as_ref()
                .is_some_and(|status| status.shell.checking);
        let pane = cx.entity();
        Button::new(
            "agents-refresh",
            if checking {
                crate::i18n::text("ui.checking")
            } else {
                crate::i18n::text("ui.refresh")
            },
        )
        .icon("refresh-cw.svg")
        .size(ButtonSize::Sm)
        .variant(ButtonVariant::Secondary)
        .loading(checking)
        .on_press(move |_, cx| {
            pane.update(cx, |this, cx| this.refresh_discovery(cx));
        })
    }

    pub(super) fn render_agent_page(
        &self,
        runtime: &RuntimeExecutableStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = cx.entity();
        // A pending Windows install must never replace the Linux executable view.
        let installed = runtime_uses_wsl(runtime)
            || (runtime_defaults_visible(runtime)
                && agent_install::pending_install(&self.tasks, runtime.name).is_none());
        div()
            .debug_selector(|| format!("AGENT_PAGE_{}", runtime.name))
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "AGENTS_BREADCRUMB".into()).child(
                            Button::new("agents-back", crate::i18n::text("ui.agents"))
                                .icon("arrow-left.svg")
                                .variant(ButtonVariant::Ghost)
                                .size(ButtonSize::Sm)
                                .on_press(move |_, cx| {
                                    pane.update(cx, |this, cx| {
                                        this.show_list(cx);
                                    });
                                }),
                        ),
                    )
                    .child(
                        svg()
                            .path("chevron-right.svg")
                            .size(rems(12. / 16.))
                            .text_color(theme::faint()),
                    )
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::muted())
                            .child(runtime.display_name.clone()),
                    ),
            )
            .child(if installed {
                self.render_runtime_page(runtime, cx)
            } else {
                self.render_not_installed_page(runtime, cx)
            })
            .children((self.tab == AgentTab::General).then(|| self.render_launch(runtime, cx)))
            .children(
                (self.tab == AgentTab::General)
                    .then(|| self.render_hooks(runtime, cx))
                    .flatten(),
            )
            .children(
                (self.tab == AgentTab::General
                    && installed
                    && runtime.name == Runtime::ClaudeCode
                    && !runtime_uses_wsl(runtime))
                .then(|| self.accounts.clone()),
            )
            .into_any_element()
    }

    pub(super) fn render_agent_row(
        &self,
        runtime: &RuntimeExecutableStatus,
        installed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = runtime.name;
        let pane = cx.entity();
        let key_pane = pane.clone();
        let presentation = runtime_presentation(
            runtime,
            self.status.as_ref().and_then(|status| status.shell.outcome),
            self.validation.get(&name).map(String::as_str),
            self.saving.contains(&name),
        );
        let catalog = self.catalog.iter().find(|entry| entry.name == name);
        let task = agent_install::pending_install(&self.tasks, name);
        let failed = task.filter(|task| !task.state.active());
        let wsl_active = runtime_uses_wsl(runtime);
        let wsl_snapshot = self.status.as_ref().and_then(|status| status.wsl.as_ref());
        let wsl_distro_opt = wsl_snapshot.and_then(|wsl| wsl.distro.as_deref());
        let wsl_distro = wsl_distro_opt.unwrap_or("WSL2");
        let wsl_host_ok = wsl_host_ready(wsl_snapshot);
        let wsl_running = wsl_snapshot.is_some_and(|w| w.state == WslDistroState::Running);
        let wsl_has_cache = wsl_snapshot.is_some_and(|w| w.cached || w.captured_at.is_some());
        let detail = if wsl_active {
            let env_label = match wsl_distro_opt {
                Some(distro) => {
                    crate::i18n::tf("wsl.subtitle_inline", &[("distro", distro.to_owned())])
                }
                None => crate::i18n::text("wsl.env_wsl2_plain").to_owned(),
            };
            let mut parts = vec![env_label];
            if !wsl_host_ok {
                parts.push(crate::i18n::text("wsl.state_unavailable").to_owned());
            } else if let Some(probe) = &runtime.wsl {
                if let Some(version) = &probe.installed_version {
                    parts.push(version.clone());
                }
                if let Some(path) = &probe.detected_path {
                    parts.push(path.clone());
                } else if let Some(error) = probe
                    .error
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    parts.push(error.to_owned());
                } else if probe.probed {
                    parts.push(crate::i18n::tf(
                        "wsl.executable_not_found",
                        &[("distro", wsl_distro.to_owned())],
                    ));
                } else if wsl_running {
                    parts.push(crate::i18n::text("ui.checking").to_owned());
                } else {
                    parts.push(
                        crate::i18n::text(if wsl_has_cache {
                            "wsl.state_stopped_cached"
                        } else {
                            "wsl.state_stopped"
                        })
                        .to_owned(),
                    );
                }
            } else if wsl_running {
                parts.push(crate::i18n::text("ui.checking").to_owned());
            } else {
                parts.push(
                    crate::i18n::text(if wsl_has_cache {
                        "wsl.state_stopped_cached"
                    } else {
                        "wsl.state_stopped"
                    })
                    .to_owned(),
                );
            }
            parts.join(" · ")
        } else if installed {
            let mut parts = Vec::new();
            if let Some(version) = &runtime.installed_version {
                parts.push(version.clone());
            }
            if let Some(path) = runtime
                .override_path
                .as_ref()
                .or(runtime.detected_path.as_ref())
            {
                parts.push(path.clone());
            }
            if runtime.override_path.is_some() {
                parts.push(crate::i18n::text("ui.custom_path").to_owned());
            }
            if name == Runtime::ClaudeCode {
                let accounts = &self.app_store.read(cx).claude_accounts;
                if accounts.multiple() {
                    if let Some(active) = accounts.active() {
                        parts.push(crate::i18n::tf(
                            "accounts.active_count",
                            &[
                                ("name", active.name.clone()),
                                ("count", accounts.accounts.len().to_string()),
                            ],
                        ));
                    }
                }
            }
            if parts.is_empty() {
                parts.push(presentation.badge.to_owned());
            }
            parts.join(" · ")
        } else if let Some(reason) = runtime
            .invalid_reason
            .as_ref()
            .filter(|_| runtime.below_minimum)
        {
            reason.clone()
        } else if let Some(unsupported) = unsupported_detected_version(runtime) {
            unsupported
        } else if let Some(task) = failed {
            agent_install::failure_message(task).unwrap_or_else(|| task.step.clone())
        } else {
            agent_install::command(runtime, catalog).unwrap_or_default()
        };
        let hint = if wsl_active {
            None
        } else if failed.is_some() {
            Some(crate::i18n::text("agent_updates.settings_install_failed").to_owned())
        } else if !installed && task.is_none() {
            agent_install::needs_tool(runtime)
        } else {
            None
        };
        div()
            .id(SharedString::from(format!("agent-row-{name}")))
            .debug_selector(|| format!("AGENT_CARD_{name}"))
            .tab_index(0)
            .tab_stop(true)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_3()
            .h(rems(64. / 16.))
            .px_5()
            .hover(|style| style.bg(theme::raised()))
            .focus_visible(|style| style.bg(theme::raised()))
            .on_click(move |_, _, cx| {
                pane.update(cx, |this, cx| this.open_runtime(name, cx));
            })
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    key_pane.update(cx, |this, cx| this.open_runtime(name, cx));
                }
            })
            .child(runtime_mark(name, 32.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .debug_selector(|| format!("AGENT_IDENTITY_{name}"))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme::text_body())
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(runtime.display_name.clone()),
                            )
                            .children(
                                (self.app_store.read(cx).settings.default_runtime == name.key())
                                    .then(|| self.render_default_action(name, false, false, cx))
                                    .flatten(),
                            )
                            .children(hint.map(|hint| {
                                div()
                                    .debug_selector(move || format!("AGENT_TASK_CAPTION_{name}"))
                                    .flex_none()
                                    .text_size(theme::text_meta())
                                    .text_color(if failed.is_some() {
                                        theme::danger()
                                    } else {
                                        theme::muted()
                                    })
                                    .child(hint)
                            }))
                            .when(
                                installed
                                    && !wsl_active
                                    && !matches!(
                                        presentation.tone,
                                        BadgeTone::Accent | BadgeTone::Neutral
                                    ),
                                |row| row.child(runtime_badge(name, &presentation)),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .when(
                                !installed
                                    && !wsl_active
                                    && !runtime.below_minimum
                                    && failed.is_none(),
                                |line| line.font_family(theme::UI_MONOSPACE_FONT),
                            )
                            .child(detail),
                    ),
            )
            .when(installed, |row| {
                row.child(
                    div()
                        .id(SharedString::from(format!("agent-row-actions-{name}")))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_3()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .children(self.render_update_button(runtime, cx))
                        .child(self.render_toggle(runtime, cx)),
                )
            })
            .when(!installed && !wsl_active, |row| {
                row.child(
                    div()
                        .id(SharedString::from(format!("agent-row-install-{name}")))
                        .debug_selector(move || format!("AGENT_INSTALL_ROW_{name}"))
                        .flex_none()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(agent_install::actions(
                            Surface::List {
                                windows: wsl_snapshot.is_some(),
                            },
                            runtime,
                            catalog,
                            task,
                            self.shell.clone(),
                        )),
                )
            })
            .child(
                svg()
                    .flex_none()
                    .path("chevron-right.svg")
                    .size(rems(14. / 16.))
                    .text_color(theme::faint()),
            )
            .into_any_element()
    }

    pub(super) fn render_update_button(
        &self,
        runtime: &RuntimeExecutableStatus,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if runtime_uses_wsl(runtime) {
            return None;
        }
        if let Some(task) = self.tasks.iter().find(|task| task.runtime == runtime.name) {
            use runner_core::protocol::RuntimeUpdateState as State;
            let name = task.runtime;
            let install = task.kind == runner_core::protocol::RuntimeTaskKind::Install;
            let answer = task.state == State::MayNeedInput;
            let failed = matches!(task.state, State::Failed | State::BrokenAfterStop);
            let broken = task.state == State::BrokenAfterStop;
            let caption = if answer || failed {
                super::super::super::background_tasks::label(task)
            } else if task.state.active() {
                if install {
                    crate::i18n::text("agent_updates.settings_installing").into()
                } else {
                    crate::i18n::tf(
                        "agent_updates.settings_updating",
                        &[(
                            "version",
                            task.to_version.clone().unwrap_or_else(|| {
                                crate::i18n::text("agent_updates.latest_version").into()
                            }),
                        )],
                    )
                }
            } else if task.state == State::Succeeded {
                if install {
                    crate::i18n::text("ui.installed").into()
                } else {
                    crate::i18n::tf(
                        "agent_updates.settings_updated",
                        &[(
                            "version",
                            task.installed_version.clone().unwrap_or_else(|| {
                                crate::i18n::text("agent_updates.latest_version").into()
                            }),
                        )],
                    )
                }
            } else if install {
                crate::i18n::text("agent_updates.settings_install_failed").into()
            } else {
                crate::i18n::text("agent_updates.settings_failed").into()
            };
            return Some(
                div()
                    .debug_selector(|| format!("AGENT_UPDATE_{}", runtime.name))
                    .flex()
                    .flex_col()
                    .items_end()
                    .child(
                        div()
                            .debug_selector(|| format!("AGENT_TASK_CAPTION_{name}"))
                            .text_size(theme::text_meta())
                            .text_color(if answer {
                                theme::warning()
                            } else if failed {
                                theme::danger()
                            } else {
                                theme::muted()
                            })
                            .child(caption),
                    )
                    .when(failed, |el| {
                        let shell = self.shell.clone();
                        el.gap_1().child(
                            Button::new(
                                SharedString::from(format!("agent-task-retry-{name}")),
                                if broken {
                                    crate::i18n::text("agent_updates.reinstall")
                                } else {
                                    crate::i18n::text("ui.retry")
                                },
                            )
                            .debug_selector(format!("AGENT_TASK_RETRY_{name}"))
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Secondary)
                            .on_press(move |window, cx| {
                                let _ = shell.update(cx, |root, cx| {
                                    root.start_agent_task(name, install, window, cx);
                                });
                            }),
                        )
                    })
                    .into_any_element(),
            );
        }
        update_action(runtime, 0).map(|_| {
            let pane = cx.entity();
            let status = runtime.clone();
            div()
                .debug_selector(|| format!("AGENT_UPDATE_{}", runtime.name))
                .child(
                    Button::new(
                        SharedString::from(format!("agent-update-{}", runtime.name)),
                        crate::i18n::text("ui.update"),
                    )
                    .size(ButtonSize::Sm)
                    .variant(ButtonVariant::Secondary)
                    .on_press(move |window, cx| {
                        pane.update(cx, |this, cx| this.open_update(&status, window, cx));
                    }),
                )
                .into_any_element()
        })
    }

    pub(super) fn render_toggle(
        &self,
        runtime: &RuntimeExecutableStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = runtime.name;
        let enabled = runtime_default_enabled(&self.catalog, name).is_some_and(|default_enabled| {
            self.app_store
                .read(cx)
                .settings
                .is_agent_enabled(name, default_enabled)
        });
        let pane = cx.entity();
        div()
            .debug_selector(|| format!("AGENT_TOGGLE_{name}"))
            .child(Tooltip::new(
                SharedString::from(format!("agent-toggle-tip-{name}")),
                format!(
                    "{} {}",
                    if enabled {
                        crate::i18n::text("ui.disable")
                    } else {
                        crate::i18n::text("ui.enable")
                    },
                    runtime.display_name
                ),
                Toggle::new(SharedString::from(format!("agent-toggle-{name}")), enabled).on_change(
                    move |enabled, _, cx| {
                        pane.update(cx, |this, cx| this.set_enabled(name, enabled, cx));
                    },
                ),
            ))
            .into_any_element()
    }

    pub(super) fn render_default_action(
        &self,
        runtime: Runtime,
        eligible: bool,
        checking: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.app_store.read(cx).settings.default_runtime == runtime.key() {
            Some(
                div()
                    .debug_selector(|| format!("AGENT_DEFAULT_{runtime}"))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(rems(5. / 16.))
                    .rounded(rems(10. / 16.))
                    .bg(theme::with_alpha(theme::accent(), 0.1))
                    .px(rems(9. / 16.))
                    .py(rems(3. / 16.))
                    .text_size(theme::text_meta())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::accent())
                    .child(
                        svg()
                            .path("check.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::accent()),
                    )
                    .child(crate::i18n::text("ui.default"))
                    .into_any_element(),
            )
        } else {
            eligible.then(|| {
                let pane = cx.entity();
                div()
                    .debug_selector(|| format!("AGENT_SET_DEFAULT_{runtime}"))
                    .child(
                        Button::new(
                            SharedString::from(format!("agent-set-default-{runtime}")),
                            crate::i18n::text("ui.set_as_default"),
                        )
                        .size(ButtonSize::Sm)
                        .variant(ButtonVariant::Secondary)
                        .disabled(checking)
                        .on_press(move |_, cx| {
                            pane.update(cx, |this, pane_cx| {
                                this.set_default_runtime(Some(runtime), pane_cx)
                            });
                        }),
                    )
                    .into_any_element()
            })
        }
    }

    pub(super) fn render_browse_field(
        &self,
        runtime: Runtime,
        cx: &mut Context<Self>,
    ) -> Option<BrowseField> {
        let pane = cx.entity();
        self.overrides.get(&runtime).cloned().map(|field| {
            BrowseField::new(
                field,
                self.saving.contains(&runtime),
                Rc::new(move |_, cx| {
                    pane.update(cx, |this, pane_cx| this.browse_override(runtime, pane_cx));
                }),
            )
            .browse_id(SharedString::from(format!("agent-browse-{runtime}")))
            .browse_label(crate::i18n::text("ui.browse"))
        })
    }

    pub(super) fn render_not_installed_page(
        &self,
        runtime: &RuntimeExecutableStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let catalog = self.catalog.iter().find(|entry| entry.name == runtime.name);
        let validation = self.validation.get(&runtime.name).map(String::as_str);
        let unsupported_caption = validation
            .is_none()
            .then(|| {
                runtime_presentation(
                    runtime,
                    self.status.as_ref().and_then(|status| status.shell.outcome),
                    validation,
                    self.saving.contains(&runtime.name),
                )
                .caption
                .filter(|_| runtime.state == RuntimeRowState::NotFound && runtime.below_minimum)
            })
            .flatten();
        let pane = cx.entity();
        let name = runtime.name;
        div()
            .debug_selector(|| format!("AGENT_DETAILS_{}", runtime.name))
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(rems(10. / 16.))
                    .child(runtime_mark(runtime.name, 36.))
                    .child(
                        div()
                            .text_size(theme::text_display())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(runtime.display_name.clone()),
                    ),
            )
            .children(self.render_tabs(name, cx))
            .when(self.tab == AgentTab::Skills, |page| {
                page.child(self.skills.clone())
            })
            .when(self.tab == AgentTab::Mcp, |page| {
                page.child(self.mcp.clone())
            })
            .when(self.tab == AgentTab::General, |page| {
                let task = agent_install::pending_install(&self.tasks, name);
                page.children(
                    catalog
                        .filter(|entry| !entry.description.is_empty())
                        .map(|entry| {
                            runtime_section_caption(
                                runner_app::ui::select::runtime_description(
                                    entry.name,
                                    &entry.description,
                                )
                                .resolve(),
                            )
                            .debug_selector(|| format!("AGENT_DESCRIPTION_{name}"))
                        }),
                )
                .children(self.render_wsl_environment_section(runtime, cx))
                .children(agent_install::command(runtime, catalog).map(|command| {
                    let failure = task
                        .filter(|task| !task.state.active())
                        .and_then(agent_install::failure_message);
                    let caption = agent_install::needs_tool(runtime).or_else(|| {
                        runtime
                            .can_install
                            .then(|| crate::i18n::text("onboarding.install_caption").to_owned())
                    });
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(runtime_section_header(
                            crate::i18n::text("onboarding.install"),
                            None,
                        ))
                        .child(
                            div()
                                .debug_selector(|| format!("AGENT_INSTALL_{name}"))
                                .flex()
                                .items_center()
                                .gap_2()
                                .bg(theme::bg())
                                .border_1()
                                .border_color(theme::border())
                                .rounded(rems(8. / 16.))
                                .px_3()
                                .py_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(theme::UI_MONOSPACE_FONT)
                                        .text_size(theme::text_ui())
                                        .text_color(theme::text())
                                        .child(command),
                                )
                                .child(agent_install::actions(
                                    Surface::Detail {
                                        windows: self
                                            .status
                                            .as_ref()
                                            .is_some_and(|s| s.wsl.is_some()),
                                    },
                                    runtime,
                                    catalog,
                                    task,
                                    self.shell.clone(),
                                )),
                        )
                        .children(failure.map(|message| runtime_caption(message, true)))
                        .children(caption.map(runtime_section_caption))
                }))
                .child(runtime_section_header(
                    crate::i18n::text("ui.executable"),
                    None,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .debug_selector(|| format!("AGENT_EXECUTABLE_{name}"))
                                .min_w_0()
                                .flex_1()
                                .children(self.render_browse_field(name, cx)),
                        )
                        .children(runtime.override_path.is_some().then(|| {
                            div()
                                .debug_selector(|| format!("AGENT_RESET_{name}"))
                                .child(
                                    Button::new(
                                        SharedString::from(format!("agent-reset-{name}")),
                                        crate::i18n::text("ui.reset"),
                                    )
                                    .variant(ButtonVariant::Ghost)
                                    .disabled(self.saving.contains(&name))
                                    .on_press(move |_, cx| {
                                        pane.update(cx, |this, cx| this.reset_override(name, cx));
                                    }),
                                )
                        })),
                )
                .children(validation.map(|message| {
                    runtime_caption(message.to_owned(), true)
                        .debug_selector(|| format!("AGENT_VALIDATION_{}", runtime.name))
                }))
                .children(unsupported_caption.map(|message| {
                    runtime_caption(message, false)
                        .debug_selector(|| format!("AGENT_UNSUPPORTED_CAPTION_{}", runtime.name))
                }))
            })
            .into_any_element()
    }

    fn render_tabs(&self, runtime: Runtime, cx: &Context<Self>) -> Option<AnyElement> {
        let tabs: Vec<_> = [AgentTab::General, AgentTab::Skills, AgentTab::Mcp]
            .into_iter()
            .filter(|tab| supports_tab(runtime, *tab))
            .collect();
        if tabs.len() == 1 {
            return None;
        }
        Some(
            div()
                .flex()
                .gap_4()
                .border_b_1()
                .border_color(theme::border())
                .children(tabs.into_iter().map(|tab| {
                    let count = match tab {
                        AgentTab::Skills => Some(self.skills.read(cx).count()),
                        AgentTab::Mcp => Some(self.mcp.read(cx).count(cx)),
                        _ => None,
                    };
                    let label = match tab {
                        AgentTab::General => crate::i18n::text("ui.general"),
                        AgentTab::Skills => crate::i18n::text("ui.skills"),
                        AgentTab::Mcp => "MCP",
                    };
                    let owner = cx.entity();
                    let key_owner = owner.clone();
                    div()
                        .id(gpui::SharedString::from(format!("agent-tab-{tab:?}")))
                        .debug_selector(move || format!("AGENT_TAB_{tab:?}"))
                        .tab_index(0)
                        .pb_2()
                        .cursor_pointer()
                        .text_size(theme::text_body())
                        .text_color(if self.tab == tab {
                            theme::text()
                        } else {
                            theme::muted()
                        })
                        .when(self.tab == tab, |tab| {
                            tab.border_b_2().border_color(theme::accent())
                        })
                        .child(
                            count.map_or_else(
                                || label.to_owned(),
                                |count| format!("{label} {count}"),
                            ),
                        )
                        .on_click(move |_, _, cx| {
                            owner.update(cx, |this, cx| this.select_tab(tab, cx))
                        })
                        .on_key_down(move |event: &gpui::KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                key_owner.update(cx, |this, cx| this.select_tab(tab, cx));
                            }
                        })
                }))
                .into_any_element(),
        )
    }

    pub(super) fn render_runtime_page(
        &self,
        runtime: &RuntimeExecutableStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = runtime.name;
        let validation = self.validation.get(&name).map(String::as_str);
        let saving = self.saving.contains(&name);
        let mut presentation = runtime_presentation(
            runtime,
            self.status.as_ref().and_then(|status| status.shell.outcome),
            validation,
            saving,
        );
        presentation.show_reset |= self
            .overrides
            .get(&name)
            .is_some_and(|field| !field.read(cx).text().trim().is_empty());
        let reset_pane = cx.entity();
        let wsl_active = runtime_uses_wsl(runtime);
        let default_action = self.render_default_action(
            name,
            runtime_default_eligible(runtime, &self.catalog, &self.app_store.read(cx).settings),
            !wsl_active && runtime.state == RuntimeRowState::Checking,
            cx,
        );
        let update_caption = (!wsl_active)
            .then(|| update_action(runtime, self.live_sessions.get(&name).copied().unwrap_or(0)))
            .flatten()
            .and_then(|update| update.caption);
        div()
            .debug_selector(|| format!("AGENT_DETAILS_{name}"))
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| format!("AGENT_HEADER_{name}"))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .debug_selector(|| format!("AGENT_IDENTITY_{name}"))
                                    .min_w_0()
                                    .max_w_full()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_3()
                                    .child(runtime_mark(name, 36.))
                                    .child(
                                        div()
                                            .text_size(theme::text_display())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(runtime.display_name.clone()),
                                    )
                                    .children(default_action)
                                    .when(
                                        !wsl_active
                                            && !matches!(
                                                presentation.tone,
                                                BadgeTone::Accent | BadgeTone::Neutral
                                            ),
                                        |identity| {
                                            identity.child(runtime_badge(name, &presentation))
                                        },
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(|| format!("AGENT_ACTIONS_{name}"))
                                    .ml_auto()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_3()
                                    .children(self.render_update_button(runtime, cx))
                                    .child(self.render_toggle(runtime, cx)),
                            ),
                    )
                    .children(
                        (!wsl_active)
                            .then_some(presentation.caption)
                            .flatten()
                            .map(|caption| runtime_caption(caption, validation.is_some())),
                    )
                    .children(update_caption.map(|caption| {
                        runtime_caption(caption, false)
                            .debug_selector(|| format!("AGENT_UPDATE_CAPTION_{name}"))
                    })),
            )
            .children(self.render_tabs(name, cx))
            .when(self.tab == AgentTab::Skills, |page| {
                page.child(self.skills.clone())
            })
            .when(self.tab == AgentTab::Mcp, |page| {
                page.child(self.mcp.clone())
            })
            .when(self.tab == AgentTab::General, |page| {
                page.children(self.render_wsl_environment_section(runtime, cx))
                    .child(if wsl_active {
                        self.render_wsl_executable_section(runtime, cx)
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(runtime_section_header(
                                crate::i18n::text("ui.executable"),
                                None,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .debug_selector(|| format!("AGENT_EXECUTABLE_{name}"))
                                            .min_w_0()
                                            .flex_1()
                                            .children(self.render_browse_field(name, cx)),
                                    )
                                    .children(presentation.show_reset.then(|| {
                                        Button::new(
                                            SharedString::from(format!("agent-reset-{name}")),
                                            crate::i18n::text("ui.reset"),
                                        )
                                        .variant(ButtonVariant::Ghost)
                                        .disabled(saving)
                                        .on_press(
                                            move |_, cx| {
                                                reset_pane.update(cx, |this, cx| {
                                                    this.reset_override(name, cx)
                                                });
                                            },
                                        )
                                    })),
                            )
                            .child(runtime_section_caption(crate::i18n::text(
                                "ui.agent_executable_hint",
                            )))
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(runtime_section_header(
                                crate::i18n::text("ui.defaults"),
                                None,
                            ))
                            .child({
                                let default_model = if wsl_active {
                                    runtime
                                        .wsl
                                        .as_ref()
                                        .and_then(|probe| probe.default_model.as_deref())
                                } else {
                                    runtime.default_model.as_deref()
                                };
                                let default_effort = if wsl_active {
                                    runtime
                                        .wsl
                                        .as_ref()
                                        .and_then(|probe| probe.default_effort.as_deref())
                                } else {
                                    runtime.default_effort.as_deref()
                                };
                                runtime_property_line(name, "MODEL", crate::i18n::text("ui.model"))
                                    .child(runtime_property_value(runtime_default_value(
                                        default_model,
                                    )))
                                    .child(div().text_color(theme::muted()).child("·"))
                                    .child(
                                        div()
                                            .text_color(theme::muted())
                                            .child(crate::i18n::text("ui.effort")),
                                    )
                                    .child(runtime_property_value(runtime_default_effort_value(
                                        default_effort,
                                    )))
                            })
                            .child(runtime_section_caption(crate::i18n::text(
                                "ui.agent_defaults_hint",
                            ))),
                    )
            })
            .into_any_element()
    }

    pub(super) fn render_wsl_card(
        &self,
        wsl: &WslStatusSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = cx.entity();
        let distro_name = wsl.distro.as_deref().unwrap_or("WSL2");
        let subtitle = match (wsl.distro.as_deref(), wsl.user.as_deref()) {
            (Some(distro), Some(user)) => crate::i18n::tf(
                "wsl.card_subtitle_distro",
                &[("distro", distro.to_owned()), ("user", user.to_owned())],
            ),
            (Some(distro), None) => crate::i18n::tf(
                "wsl.card_subtitle_no_user",
                &[("distro", distro.to_owned())],
            ),
            (None, _) => crate::i18n::text("wsl.card_subtitle_unavailable").to_owned(),
        };
        let (state_label, state_tone) = match wsl.state {
            WslDistroState::Running => (crate::i18n::text("wsl.state_running"), Tone::Accent),
            WslDistroState::Stopped => {
                let has_cache = wsl.cached || wsl.captured_at.is_some();
                (
                    if has_cache {
                        crate::i18n::text("wsl.state_stopped_cached")
                    } else {
                        crate::i18n::text("wsl.state_stopped")
                    },
                    Tone::Muted,
                )
            }
            WslDistroState::UnsupportedWsl1
            | WslDistroState::InteropDisabled
            | WslDistroState::Unavailable => {
                (crate::i18n::text("wsl.state_unavailable"), Tone::Warning)
            }
        };
        let diagnostic = match wsl.state {
            WslDistroState::UnsupportedWsl1 => Some(crate::i18n::tf(
                "wsl.banner_wsl1",
                &[("distro", distro_name.to_owned())],
            )),
            WslDistroState::InteropDisabled => Some(crate::i18n::tf(
                "wsl.banner_interop_disabled",
                &[("distro", distro_name.to_owned())],
            )),
            WslDistroState::Unavailable if !wsl.available => {
                Some(crate::i18n::text("wsl.banner_unavailable").to_owned())
            }
            _ => None,
        };
        let extra_error = if diagnostic.is_some() {
            None
        } else {
            wsl.error.clone().filter(|err| !err.trim().is_empty())
        };

        let chips = wsl.runtimes.iter().map(|probe| {
            let display_name = runner_core::protocol::runtime_metadata::catalog_for(probe.runtime)
                .map(|c| c.display_name)
                .unwrap_or_else(|| probe.runtime.key());
            let (label, tone) = if probe.detected_path.is_some() {
                if probe.below_minimum {
                    (
                        crate::i18n::tf(
                            "wsl.chip_below_min",
                            &[("runtime", display_name.to_owned())],
                        ),
                        Tone::Warning,
                    )
                } else {
                    (
                        crate::i18n::tf("wsl.chip_ready", &[("runtime", display_name.to_owned())]),
                        Tone::Accent,
                    )
                }
            } else if probe.probed || probe.error.is_some() {
                (
                    crate::i18n::tf("wsl.chip_missing", &[("runtime", display_name.to_owned())]),
                    Tone::Muted,
                )
            } else {
                (
                    crate::i18n::tf("wsl.chip_unknown", &[("runtime", display_name.to_owned())]),
                    Tone::Muted,
                )
            };
            div()
                .debug_selector(|| format!("WSL_CHIP_{}", probe.runtime))
                .child(Badge::new(label, tone))
                .into_any_element()
        });

        let wake_button = Button::new(
            "wsl-wake-refresh",
            if self.wsl_waking {
                crate::i18n::text("wsl.waking")
            } else {
                crate::i18n::text("wsl.wake_and_refresh")
            },
        )
        .debug_selector("WSL_WAKE_REFRESH")
        .icon("refresh-cw.svg")
        .size(ButtonSize::Sm)
        .variant(ButtonVariant::Secondary)
        .loading(self.wsl_waking)
        .disabled(self.wsl_waking)
        .on_press(move |_, cx| {
            pane.update(cx, |this, cx| this.wake_refresh_wsl(cx));
        });

        div()
            .debug_selector(|| "AGENTS_WSL_SECTION".into())
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .debug_selector(|| "AGENTS_WSL_CARD".into())
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded(rems(12. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_size(theme::text_body())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme::text())
                                                    .child(crate::i18n::text("wsl.card_title")),
                                            )
                                            .child(Badge::new(state_label, state_tone)),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::muted())
                                            .child(subtitle),
                                    ),
                            )
                            .child(wake_button),
                    )
                    .children(diagnostic.map(|message| InlineAlert::new(Tone::Warning, message)))
                    .children(extra_error.map(|message| InlineAlert::new(Tone::Warning, message)))
                    .when(!wsl.runtimes.is_empty(), |card| {
                        card.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .children(chips),
                        )
                    })
                    .child(runtime_section_caption(crate::i18n::text("wsl.card_hint"))),
            )
            .into_any_element()
    }

    pub(super) fn render_wsl_environment_section(
        &self,
        runtime: &RuntimeExecutableStatus,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let wsl = self.status.as_ref()?.wsl.as_ref()?;
        if !runtime.wsl_supported {
            return (!runtime_defaults_visible(runtime)).then(|| {
                runtime_section_caption(crate::i18n::text("wsl.windows_only").to_owned())
                    .debug_selector(|| "AGENT_WINDOWS_ONLY".into())
                    .into_any_element()
            });
        }
        let name = runtime.name;
        let is_wsl = runtime_uses_wsl(runtime);
        let saving = self.saving_execution_preference.contains(&name);
        let wsl_ready =
            wsl.available && matches!(wsl.state, WslDistroState::Running | WslDistroState::Stopped);
        let wsl_label = match wsl.distro.as_deref() {
            Some(distro) => crate::i18n::tf("wsl.env_wsl2", &[("distro", distro.to_owned())]),
            None => crate::i18n::text("wsl.env_wsl2_plain").to_owned(),
        };
        let pane_native = cx.entity();
        let pane_wsl = cx.entity();
        let control = SegmentedControl::new([
            SegmentOption::new(
                SharedString::from(format!("agent-env-native-{name}")),
                crate::i18n::text("wsl.env_windows"),
                !is_wsl,
                move |_, cx| {
                    pane_native.update(cx, |this, cx| {
                        this.set_execution_preference(name, ExecutionPreference::Native, cx);
                    });
                },
            )
            .disabled(saving)
            .debug_selector("AGENT_ENV_WINDOWS"),
            SegmentOption::new(
                SharedString::from(format!("agent-env-wsl-{name}")),
                wsl_label,
                is_wsl,
                move |_, cx| {
                    pane_wsl.update(cx, |this, cx| {
                        this.set_execution_preference(name, ExecutionPreference::Wsl2, cx);
                    });
                },
            )
            .disabled(saving || (!wsl_ready && !is_wsl))
            .debug_selector("AGENT_ENV_WSL2"),
        ])
        .debug_selector("AGENT_ENV_SEGMENTED");

        let caption = if !wsl_ready {
            crate::i18n::text("wsl.env_hint_unavailable").to_owned()
        } else if is_wsl {
            crate::i18n::tf(
                "wsl.env_hint_wsl2",
                &[(
                    "distro",
                    wsl.distro.clone().unwrap_or_else(|| "WSL2".into()),
                )],
            )
        } else {
            crate::i18n::text("wsl.env_hint_windows").to_owned()
        };

        Some(
            div()
                .debug_selector(|| format!("AGENT_WSL_ENV_{name}"))
                .flex()
                .flex_col()
                .gap_2()
                .child(runtime_section_header(
                    crate::i18n::text("wsl.env_section"),
                    None,
                ))
                .child(SettingsCard::new([SettingsRow::new(
                    crate::i18n::text("wsl.env_run_in"),
                    control,
                )
                .wrap_control()
                .into_any_element()]))
                .child(runtime_section_caption(caption))
                .into_any_element(),
        )
    }

    pub(super) fn render_wsl_executable_section(
        &self,
        runtime: &RuntimeExecutableStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = runtime.name;
        let wsl = self.status.as_ref().and_then(|status| status.wsl.as_ref());
        let distro = wsl.and_then(|w| w.distro.as_deref()).unwrap_or("WSL2");
        let probe = runtime.wsl.as_ref();
        let pane = cx.entity();

        let wsl_host_ok = wsl_host_ready(wsl);
        let wsl_running = wsl.is_some_and(|w| w.state == WslDistroState::Running);
        let (path_text, path_muted, badge) = if !wsl_host_ok {
            (
                crate::i18n::text("wsl.env_hint_unavailable").to_owned(),
                true,
                Some(Badge::new(
                    crate::i18n::text("wsl.state_unavailable"),
                    Tone::Warning,
                )),
            )
        } else {
            match probe {
                Some(probe) if probe.detected_path.is_some() => {
                    let path = probe.detected_path.clone().unwrap_or_default();
                    let badge = if probe.below_minimum {
                        Badge::new(
                            crate::i18n::tf(
                                "wsl.chip_below_min",
                                &[("runtime", runtime.display_name.clone())],
                            ),
                            Tone::Warning,
                        )
                    } else if let Some(version) = &probe.installed_version {
                        Badge::new(
                            crate::i18n::tf(
                                "wsl.executable_ready",
                                &[("version", version.clone())],
                            ),
                            Tone::Accent,
                        )
                    } else {
                        Badge::new(
                            crate::i18n::text("wsl.executable_ready_no_version"),
                            Tone::Accent,
                        )
                    };
                    (path, false, Some(badge))
                }
                Some(probe)
                    if probe
                        .error
                        .as_deref()
                        .is_some_and(|err| !err.trim().is_empty()) =>
                {
                    (
                        probe.error.clone().unwrap_or_default(),
                        true,
                        Some(Badge::new(crate::i18n::text("ui.error"), Tone::Danger)),
                    )
                }
                Some(probe) if probe.probed => (
                    crate::i18n::tf("wsl.executable_not_found", &[("distro", distro.to_owned())]),
                    true,
                    Some(Badge::new(crate::i18n::text("ui.not_found"), Tone::Danger)),
                ),
                _ if wsl_running => (
                    crate::i18n::text("ui.checking").to_owned(),
                    true,
                    Some(Badge::new(crate::i18n::text("ui.checking"), Tone::Muted)),
                ),
                _ => (
                    crate::i18n::text("wsl.executable_not_probed").to_owned(),
                    true,
                    Some(Badge::new(
                        crate::i18n::text(
                            if wsl.is_some_and(|w| w.cached || w.captured_at.is_some()) {
                                "wsl.state_stopped_cached"
                            } else {
                                "wsl.state_stopped"
                            },
                        ),
                        Tone::Muted,
                    )),
                ),
            }
        };

        let below_min_alert = probe.filter(|p| p.below_minimum).map(|p| {
            let version = p.installed_version.clone().unwrap_or_default();
            let min_version = p
                .min_version
                .clone()
                .or_else(|| runtime.min_version.clone())
                .unwrap_or_default();
            InlineAlert::new(
                Tone::Warning,
                crate::i18n::tf(
                    "wsl.below_minimum_notice",
                    &[
                        ("runtime", runtime.display_name.clone()),
                        ("version", version),
                        ("min_version", min_version),
                        ("distro", distro.to_owned()),
                    ],
                ),
            )
        });

        let missing = agent_install::wsl_missing(runtime, wsl);
        let refresh_button = Button::new(
            SharedString::from(format!("agent-wsl-refresh-{name}")),
            if self.wsl_waking {
                crate::i18n::text("wsl.waking")
            } else {
                crate::i18n::text("wsl.wake_and_refresh")
            },
        )
        .debug_selector(format!("AGENT_WSL_REFRESH_{name}"))
        .icon("refresh-cw.svg")
        .size(ButtonSize::Sm)
        .variant(ButtonVariant::Secondary)
        .loading(self.wsl_waking)
        .disabled(self.wsl_waking)
        .on_press(move |_, cx| {
            pane.update(cx, |this, cx| this.wake_refresh_wsl(cx));
        });

        div()
            .debug_selector(|| format!("AGENT_WSL_EXECUTABLE_{name}"))
            .flex()
            .flex_col()
            .gap_2()
            .child(runtime_section_header(
                crate::i18n::text("ui.executable"),
                None,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme::UI_MONOSPACE_FONT)
                                    .text_size(theme::text_meta())
                                    .text_color(if path_muted {
                                        theme::muted()
                                    } else {
                                        theme::text()
                                    })
                                    .child(path_text),
                            )
                            .children(badge),
                    )
                    .child(refresh_button),
            )
            .children(below_min_alert)
            .when(missing, |section| {
                let catalog = self.catalog.iter().find(|entry| entry.name == name);
                section.child(agent_install::wsl_actions("AGENT", name, catalog))
            })
            .child(runtime_section_caption(if missing {
                crate::i18n::tf(
                    "wsl.install_manual",
                    &[
                        ("runtime", runtime.display_name.clone()),
                        ("distro", distro.to_owned()),
                    ],
                )
            } else {
                crate::i18n::tf("wsl.executable_wsl_hint", &[("distro", distro.to_owned())])
            }))
            .into_any_element()
    }
}

pub(super) fn runtime_mark(runtime: Runtime, size: f32) -> Div {
    let mark = ChatIcon::for_runtime(runtime.key());
    div()
        .flex_none()
        .size(rems(size / 16.))
        .rounded(rems(8. / 16.))
        .bg(theme::raised())
        .flex()
        .items_center()
        .justify_center()
        .child(mark.render(rems(1.), mark.color(theme::text(), true), true))
}

pub(super) fn runtime_section_header(label: &'static str, count: Option<usize>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_size(theme::text_body())
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
        .children(count.map(|count| Badge::new(count.to_string(), Tone::Muted)))
}

pub(super) fn runtime_section_caption(caption: impl Into<SharedString>) -> Div {
    div()
        .text_size(theme::text_ui())
        .line_height(rems(17.4 / 16.))
        .text_color(theme::muted())
        .child(caption.into())
}

pub(super) fn runtime_property_line(
    runtime: Runtime,
    key: &'static str,
    label: &'static str,
) -> Div {
    let line_selector = format!("AGENT_{key}_LINE_{runtime}");
    let label_selector = format!("AGENT_{key}_LABEL_{runtime}");
    div()
        .debug_selector(|| line_selector)
        .flex()
        .items_baseline()
        .flex_wrap()
        .gap_2()
        .text_size(theme::text_meta())
        .line_height(rems(15.4 / 16.))
        .child(
            div()
                .debug_selector(|| label_selector)
                .flex_none()
                .text_color(theme::muted())
                .child(label),
        )
}

pub(super) fn runtime_property_value(value: String) -> Div {
    div()
        .font_family(theme::UI_MONOSPACE_FONT)
        .text_color(theme::text())
        .when(cfg!(test), |property| {
            let value = value.clone();
            property.debug_selector(move || format!("AGENT_PROPERTY_VALUE {value}"))
        })
        .child(value)
}

pub(super) fn runtime_caption(caption: String, danger: bool) -> Div {
    div()
        .font_family(theme::UI_MONOSPACE_FONT)
        .text_size(theme::text_meta())
        .line_height(rems(15.4 / 16.))
        .text_color(if danger {
            theme::danger()
        } else {
            theme::faint()
        })
        .child(caption)
}

impl Render for AgentsPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.selected_runtime.and_then(|name| {
            self.status
                .as_ref()?
                .runtimes
                .iter()
                .find(|runtime| runtime.name == name)
        });
        let sections = if let Some(runtime) = page {
            self.render_agent_page(runtime, cx)
        } else {
            let lists = if let Some(status) = &self.status {
                let (installed, not_installed) =
                    partition_runtimes(&status.runtimes, &self.tasks, status.wsl.as_ref());
                div()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(
                        div()
                            .debug_selector(|| "AGENTS_INSTALLED".into())
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                runtime_section_header(
                                    crate::i18n::text("ui.installed"),
                                    Some(installed.len()),
                                )
                                .debug_selector(|| "AGENTS_INSTALLED_HEADER".into()),
                            )
                            .when(installed.is_empty(), |section| {
                                section.child(
                                    runtime_section_caption(crate::i18n::text(NO_INSTALLED_AGENTS))
                                        .debug_selector(|| "AGENTS_INSTALLED_EMPTY".into()),
                                )
                            })
                            .when(!installed.is_empty(), |section| {
                                section.child(SettingsCard::new(
                                    installed
                                        .into_iter()
                                        .map(|runtime| self.render_agent_row(runtime, true, cx)),
                                ))
                            }),
                    )
                    .children(status.wsl.as_ref().map(|wsl| self.render_wsl_card(wsl, cx)))
                    .children(if not_installed.is_empty() {
                        (!status.shell.checking).then(|| {
                            runtime_section_caption(crate::i18n::text(ALL_AGENTS_INSTALLED))
                                .debug_selector(|| "AGENTS_NOT_INSTALLED_EMPTY".into())
                        })
                    } else {
                        Some(
                            div()
                                .debug_selector(|| "AGENTS_NOT_INSTALLED".into())
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    runtime_section_header(
                                        crate::i18n::text("ui.not_installed"),
                                        Some(not_installed.len()),
                                    )
                                    .debug_selector(|| "AGENTS_NOT_INSTALLED_HEADER".into()),
                                )
                                .child(SettingsCard::new(
                                    not_installed
                                        .into_iter()
                                        .map(|runtime| self.render_agent_row(runtime, false, cx)),
                                )),
                        )
                    })
                    .into_any_element()
            } else {
                SettingsCard::new(
                    runner_core::protocol::runtime_metadata::runtime_list()
                        .into_iter()
                        .map(|_| {
                            div()
                                .h(rems(64. / 16.))
                                .bg(theme::with_alpha(theme::raised(), 0.2))
                                .into_any_element()
                        }),
                )
                .into_any_element()
            };
            let setup_pane = cx.entity();
            let header_actions = div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new(
                        "agents-open-setup",
                        crate::i18n::text("onboarding.open_setup"),
                    )
                    .debug_selector("AGENTS_OPEN_SETUP")
                    .icon("list-checks.svg")
                    .size(ButtonSize::Sm)
                    .variant(ButtonVariant::Secondary)
                    .on_press(move |window, cx| {
                        setup_pane.update(cx, |this, cx| this.open_setup(window, cx));
                    }),
                )
                .child(self.render_refresh(cx));
            div().flex().flex_col().gap_5()
                .child(PaneHeader::new(crate::i18n::text("ui.agents"), shell_description(self.status.as_ref().map(|status| &status.shell))).action(header_actions))
                .child(runtime_section_caption(crate::i18n::text("ui.open_agent_settings_hint")))
                .child(lists)
                .child(runtime_section_caption(crate::i18n::text("ui.disabled_agents_stay_configured_but_are_hidden_from_agent_pickers_overrides_apply_to_new_s")))
                .into_any_element()
        };
        let retry = cx.entity();
        div().flex().flex_col().gap_5().child(sections).children(
            self.error
                .clone()
                .filter(|_| !self.app_store.read(cx).daemon_disconnected)
                .map(|error| {
                    runner_app::ui::InlineAlert::new(runner_app::ui::Tone::Danger, error).action(
                        Button::new("agents-retry", crate::i18n::text("ui.retry"))
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Secondary)
                            .radius(6.)
                            .on_press(move |_, cx| {
                                retry.update(cx, |this, pane_cx| this.refresh(pane_cx));
                            }),
                    )
                }),
        )
    }
}
