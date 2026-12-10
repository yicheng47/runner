use super::render::{runtime_section_caption, runtime_section_header};
use super::*;
use runner_core::protocol::runtime::RuntimeLaunchOption;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StatusSource {
    Osc7501,
    HooksPlugin,
    TerminalActivity,
}

impl StatusSource {
    pub(super) const fn label_key(self) -> &'static str {
        match self {
            Self::Osc7501 => "ui.hooks_status_osc7501",
            Self::HooksPlugin => "ui.hooks_status_plugin",
            Self::TerminalActivity => "ui.hooks_status_terminal_activity",
        }
    }

    pub(super) const fn accent(self) -> bool {
        matches!(self, Self::Osc7501)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HookScope {
    ChatsAndMissions,
    Always,
    MissionRequired,
    ChatsToggle,
}

impl HookScope {
    pub(super) const fn label_key(self) -> &'static str {
        match self {
            Self::ChatsAndMissions => "ui.hooks_scope_chats_missions",
            Self::Always => "ui.hooks_scope_always_chats_missions",
            Self::MissionRequired => "ui.hooks_scope_required_missions",
            Self::ChatsToggle => "ui.hooks_scope_chats_toggle_missions",
        }
    }

    pub(super) const fn accent(self) -> bool {
        matches!(self, Self::MissionRequired | Self::ChatsToggle)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HookEventName {
    Literal(&'static str),
    Localized(&'static str),
}

impl HookEventName {
    pub(super) fn resolve(self) -> &'static str {
        match self {
            Self::Literal(name) => name,
            Self::Localized(key) => crate::i18n::text(key),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct HookRowSpec {
    pub(super) event: HookEventName,
    pub(super) scope: HookScope,
    pub(super) description_key: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HooksCaption {
    Hooks,
    GrokConfig,
    Extension,
    Plugin,
    CopilotPlugin,
}

impl HooksCaption {
    pub(super) const fn keys(self) -> (&'static str, &'static str) {
        match self {
            Self::Hooks => (
                "format.hooks_caption_hooks",
                "format.hooks_caption_hooks_unbound",
            ),
            Self::GrokConfig => (
                "format.hooks_caption_grok",
                "format.hooks_caption_grok_unbound",
            ),
            Self::Extension => (
                "format.hooks_caption_extension",
                "format.hooks_caption_extension_unbound",
            ),
            Self::Plugin => (
                "format.hooks_caption_plugin",
                "format.hooks_caption_plugin_unbound",
            ),
            Self::CopilotPlugin => (
                "format.hooks_caption_copilot",
                "format.hooks_caption_copilot_unbound",
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ZeroHooksSpec {
    pub(super) icon: &'static str,
    pub(super) accent_icon: bool,
    pub(super) title_key: &'static str,
    pub(super) body_key: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HooksContent {
    Injected {
        mechanism_label_key: &'static str,
        mechanism_code: &'static str,
        status_hooks_toggle: bool,
        rows: &'static [HookRowSpec],
        caption: HooksCaption,
    },
    Zero(ZeroHooksSpec),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct HooksSpec {
    pub(super) count: usize,
    pub(super) status_source: StatusSource,
    pub(super) content: HooksContent,
}

const CODEX_ROWS: &[HookRowSpec] = &[
    HookRowSpec {
        event: HookEventName::Literal("SessionStart"),
        scope: HookScope::ChatsAndMissions,
        description_key: "ui.hooks_codex_session_start",
    },
    HookRowSpec {
        event: HookEventName::Literal("UserPromptSubmit"),
        scope: HookScope::MissionRequired,
        description_key: "ui.hooks_user_prompt_submit",
    },
];

const CLAUDE_ROWS: &[HookRowSpec] = &[
    HookRowSpec {
        event: HookEventName::Literal("SessionStart"),
        scope: HookScope::ChatsAndMissions,
        description_key: "ui.hooks_claude_session_start",
    },
    HookRowSpec {
        event: HookEventName::Literal("UserPromptSubmit"),
        scope: HookScope::MissionRequired,
        description_key: "ui.hooks_user_prompt_submit",
    },
];

const GROK_ROWS: &[HookRowSpec] = &[
    HookRowSpec {
        event: HookEventName::Literal("SessionStart"),
        scope: HookScope::ChatsAndMissions,
        description_key: "ui.hooks_grok_session_start",
    },
    HookRowSpec {
        event: HookEventName::Literal("UserPromptSubmit"),
        scope: HookScope::MissionRequired,
        description_key: "ui.hooks_user_prompt_submit",
    },
];

const DEVIN_ROWS: &[HookRowSpec] = &[
    HookRowSpec {
        event: HookEventName::Literal("SessionStart"),
        scope: HookScope::ChatsAndMissions,
        description_key: "ui.hooks_devin_session_start",
    },
    HookRowSpec {
        event: HookEventName::Literal("UserPromptSubmit"),
        scope: HookScope::MissionRequired,
        description_key: "ui.hooks_user_prompt_submit",
    },
    HookRowSpec {
        event: HookEventName::Literal("SessionEnd"),
        scope: HookScope::ChatsAndMissions,
        description_key: "ui.hooks_devin_session_end",
    },
];

const PI_ROWS: &[HookRowSpec] = &[
    HookRowSpec {
        event: HookEventName::Literal("session_start"),
        scope: HookScope::ChatsAndMissions,
        description_key: "ui.hooks_pi_session_start",
    },
    HookRowSpec {
        event: HookEventName::Literal("input"),
        scope: HookScope::MissionRequired,
        description_key: "ui.hooks_pi_input",
    },
    HookRowSpec {
        event: HookEventName::Literal("editor_draft"),
        scope: HookScope::MissionRequired,
        description_key: "ui.hooks_pi_editor_draft",
    },
    HookRowSpec {
        event: HookEventName::Literal("ui_prompt_start / end"),
        scope: HookScope::ChatsAndMissions,
        description_key: "ui.hooks_pi_ui_prompt",
    },
    HookRowSpec {
        event: HookEventName::Literal("session_shutdown"),
        scope: HookScope::ChatsAndMissions,
        description_key: "ui.hooks_pi_session_shutdown",
    },
];

const OPENCODE_ROWS: &[HookRowSpec] = &[HookRowSpec {
    event: HookEventName::Localized("ui.hooks_opencode_root_poll_title"),
    scope: HookScope::ChatsAndMissions,
    description_key: "ui.hooks_opencode_root_poll",
}];

const COPILOT_ROWS: &[HookRowSpec] = &[
    HookRowSpec {
        event: HookEventName::Literal("SessionStart"),
        scope: HookScope::Always,
        description_key: "ui.hooks_copilot_session_start",
    },
    HookRowSpec {
        event: HookEventName::Localized("ui.hooks_copilot_status_group_title"),
        scope: HookScope::ChatsToggle,
        description_key: "ui.hooks_copilot_status_group",
    },
];

pub(super) fn hooks_spec(runtime: Runtime) -> Option<HooksSpec> {
    hooks_spec_for_platform(runtime, cfg!(windows))
}

pub(super) fn hooks_spec_for_platform(runtime: Runtime, windows: bool) -> Option<HooksSpec> {
    match runtime {
        Runtime::Codex => Some(HooksSpec {
            count: 2,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Injected {
                mechanism_label_key: "ui.hooks_mechanism_codex",
                mechanism_code: "-c hooks.<event> · runnerd IPC",
                status_hooks_toggle: false,
                rows: CODEX_ROWS,
                caption: HooksCaption::Hooks,
            },
        }),
        Runtime::ClaudeCode => Some(HooksSpec {
            count: 2,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Injected {
                mechanism_label_key: "ui.hooks_mechanism_claude",
                mechanism_code: r#"--settings {"hooks":{…2 events}}"#,
                status_hooks_toggle: false,
                rows: CLAUDE_ROWS,
                caption: HooksCaption::Hooks,
            },
        }),
        Runtime::Grok if windows => Some(HooksSpec {
            count: 0,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Zero(ZeroHooksSpec {
                icon: "circle-check.svg",
                accent_icon: true,
                title_key: "ui.hooks_none_title",
                body_key: "ui.hooks_grok_windows_none_body",
            }),
        }),
        Runtime::Grok => Some(HooksSpec {
            count: 2,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Injected {
                mechanism_label_key: "ui.hooks_mechanism_grok",
                mechanism_code: "hooks/runner-status.json · runnerd IPC",
                status_hooks_toggle: false,
                rows: GROK_ROWS,
                caption: HooksCaption::GrokConfig,
            },
        }),
        Runtime::Devin if windows => Some(HooksSpec {
            count: 0,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Zero(ZeroHooksSpec {
                icon: "circle-check.svg",
                accent_icon: true,
                title_key: "ui.hooks_none_title",
                body_key: "ui.hooks_devin_windows_none_body",
            }),
        }),
        Runtime::Devin => Some(HooksSpec {
            count: 3,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Injected {
                mechanism_label_key: "ui.hooks_mechanism_devin",
                mechanism_code: ".devin/hooks.v1.json · runnerd IPC",
                status_hooks_toggle: false,
                rows: DEVIN_ROWS,
                caption: HooksCaption::Hooks,
            },
        }),
        Runtime::Pi => Some(HooksSpec {
            count: 5,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Injected {
                mechanism_label_key: "ui.hooks_mechanism_pi",
                mechanism_code: "-e runner-status.ts · runnerd IPC",
                status_hooks_toggle: false,
                rows: PI_ROWS,
                caption: HooksCaption::Extension,
            },
        }),
        Runtime::OpenCode => Some(HooksSpec {
            count: 1,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Injected {
                mechanism_label_key: "ui.hooks_mechanism_opencode",
                mechanism_code: "OPENCODE_CLI_CONFIG_CONTENT · tui.mjs",
                status_hooks_toggle: false,
                rows: OPENCODE_ROWS,
                caption: HooksCaption::Plugin,
            },
        }),
        Runtime::Copilot => Some(HooksSpec {
            count: 13,
            status_source: StatusSource::HooksPlugin,
            content: HooksContent::Injected {
                mechanism_label_key: "ui.hooks_mechanism_copilot",
                mechanism_code: "--plugin-dir <Runner plugin>",
                status_hooks_toggle: true,
                rows: COPILOT_ROWS,
                caption: HooksCaption::CopilotPlugin,
            },
        }),
        Runtime::Antigravity => Some(HooksSpec {
            count: 0,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Zero(ZeroHooksSpec {
                icon: "circle-check.svg",
                accent_icon: true,
                title_key: "ui.hooks_antigravity_none_title",
                body_key: "ui.hooks_antigravity_none_body",
            }),
        }),
        Runtime::Trae => Some(HooksSpec {
            count: 0,
            status_source: StatusSource::Osc7501,
            content: HooksContent::Zero(ZeroHooksSpec {
                icon: "circle-check.svg",
                accent_icon: true,
                title_key: "ui.hooks_none_title",
                body_key: "ui.hooks_trae_none_body",
            }),
        }),
        Runtime::Cursor => Some(HooksSpec {
            count: 0,
            status_source: StatusSource::TerminalActivity,
            content: HooksContent::Zero(ZeroHooksSpec {
                icon: "folder-search.svg",
                accent_icon: false,
                title_key: "ui.hooks_cursor_none_title",
                body_key: "ui.hooks_cursor_none_body",
            }),
        }),
        Runtime::Shell => None,
    }
}

pub(super) fn format_hooks_caption(
    caption: HooksCaption,
    agent: &str,
    shortcut: Option<&str>,
) -> String {
    let (bound_key, unbound_key) = caption.keys();
    match shortcut {
        Some(shortcut) => crate::i18n::tf(
            bound_key,
            &[
                ("agent", agent.to_owned()),
                ("shortcut", shortcut.to_owned()),
            ],
        ),
        None => crate::i18n::tf(unbound_key, &[("agent", agent.to_owned())]),
    }
}

const MIN_ACCENT_TEXT_CONTRAST: f64 = 4.8;
const ACCENT_PILL_FILL_ALPHA: f32 = 0.1;

fn srgb_luminance(rgb: gpui::Rgba) -> f64 {
    let channel = |value: f32| {
        let s = f64::from(value.clamp(0., 1.));
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b)
}

pub(super) fn composite_over(foreground: gpui::Rgba, background: gpui::Rgba) -> gpui::Rgba {
    let alpha = foreground.a.clamp(0., 1.);
    let inv = 1. - alpha;
    gpui::Rgba {
        r: foreground.r * alpha + background.r * inv,
        g: foreground.g * alpha + background.g * inv,
        b: foreground.b * alpha + background.b * inv,
        a: 1.,
    }
}

pub(super) fn contrast_ratio(a: gpui::Rgba, b: gpui::Rgba) -> f64 {
    let (la, lb) = (srgb_luminance(a), srgb_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Preserves the theme accent hue and saturation while shifting lightness when
/// needed so small accent labels and icons stay readable (>= 4.8:1) on light
/// and tinted surfaces.
pub(super) fn accent_text_on(surface: gpui::Rgba) -> gpui::Hsla {
    let accent = theme::accent();
    if contrast_ratio(accent.to_rgb(), surface) >= MIN_ACCENT_TEXT_CONTRAST {
        return accent;
    }
    let is_light = theme::active_variant().is_light();
    let (mut lo, mut hi) = if is_light {
        (0.0_f32, accent.l)
    } else {
        (accent.l, 1.0_f32)
    };
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        let candidate = gpui::hsla(accent.h, accent.s, mid, 1.);
        if contrast_ratio(candidate.to_rgb(), surface) >= MIN_ACCENT_TEXT_CONTRAST {
            if is_light {
                lo = mid;
            } else {
                hi = mid;
            }
        } else if is_light {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    gpui::hsla(accent.h, accent.s, if is_light { lo } else { hi }, 1.)
}

pub(super) fn accent_pill_colors() -> (gpui::Hsla, gpui::Hsla, gpui::Hsla) {
    let fill = theme::with_alpha(theme::accent(), ACCENT_PILL_FILL_ALPHA);
    let surface = composite_over(fill.to_rgb(), theme::panel().to_rgb());
    let text = accent_text_on(surface);
    let border_alpha = if theme::active_variant().is_light() {
        0.32
    } else {
        0.25
    };
    (fill, theme::with_alpha(text, border_alpha), text)
}

fn render_scope_pill(scope: HookScope, snapshot_id: Option<&'static str>) -> Div {
    let (bg, border, text_color) = if scope.accent() {
        accent_pill_colors()
    } else {
        (theme::raised(), theme::border(), theme::muted())
    };
    let pill = div()
        .flex_none()
        .flex()
        .items_center()
        .rounded(rems(5. / 16.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .px(rems(7. / 16.))
        .py(rems(2. / 16.))
        .text_size(theme::text_meta())
        .font_weight(FontWeight::MEDIUM)
        .text_color(text_color)
        .child(crate::i18n::text(scope.label_key()));
    #[cfg(test)]
    if let Some(id) = snapshot_id {
        let pill = crate::theme_snapshot::record_fill(id, pill);
        let pill = crate::theme_snapshot::note_border(id, pill);
        return crate::theme_snapshot::note_text(id, pill);
    }
    #[cfg(not(test))]
    let _ = snapshot_id;
    pill
}

impl AgentsPane {
    pub(super) fn render_hooks(
        &self,
        runtime: &RuntimeExecutableStatus,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let name = runtime.name;
        let spec = hooks_spec(name)?;
        let status_color = if spec.status_source.accent() {
            accent_text_on(theme::bg().to_rgb())
        } else {
            theme::muted()
        };
        let status = div()
            .text_size(theme::text_ui())
            .font_weight(FontWeight::MEDIUM)
            .text_color(status_color)
            .child(crate::i18n::text(spec.status_source.label_key()));
        #[cfg(test)]
        let status = div()
            .debug_selector(|| format!("AGENT_HOOKS_STATUS_{name}"))
            .child(crate::theme_snapshot::record_text(
                "AGENT_HOOKS_STATUS_SNAPSHOT",
                status,
            ));
        #[cfg(not(test))]
        let status = status.debug_selector(|| format!("AGENT_HOOKS_STATUS_{name}"));

        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(runtime_section_header(
                crate::i18n::text("ui.hooks"),
                Some(spec.count),
            ))
            .child(status);

        let (rows, caption) = match spec.content {
            HooksContent::Injected {
                mechanism_label_key,
                mechanism_code,
                status_hooks_toggle,
                rows: hook_rows,
                caption,
            } => {
                let mut card_rows =
                    Vec::with_capacity(1 + usize::from(status_hooks_toggle) + hook_rows.len());
                let mech_bar = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_x_3()
                    .gap_y_1()
                    .bg(theme::raised())
                    .px_5()
                    .py(rems(10. / 16.))
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::muted())
                            .child(crate::i18n::text(mechanism_label_key)),
                    )
                    .child(
                        div()
                            .font_family(theme::UI_MONOSPACE_FONT)
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(mechanism_code),
                    );
                #[cfg(test)]
                let mech_bar = div()
                    .debug_selector(|| format!("AGENT_HOOKS_MECHANISM_{name}"))
                    .child(crate::theme_snapshot::record_fill(
                        "AGENT_HOOKS_MECH_SNAPSHOT",
                        mech_bar,
                    ));
                #[cfg(not(test))]
                let mech_bar = mech_bar.debug_selector(|| format!("AGENT_HOOKS_MECHANISM_{name}"));
                card_rows.push(mech_bar.into_any_element());

                if status_hooks_toggle && RuntimeLaunchOption::StatusHooks.supported(name) {
                    let pane = cx.entity();
                    let option = RuntimeLaunchOption::StatusHooks;
                    card_rows.push(
                        div()
                            .debug_selector(|| format!("AGENT_HOOKS_SWITCH_{name}_{option:?}"))
                            .flex()
                            .items_center()
                            .gap_6()
                            .px_5()
                            .py(rems(14. / 16.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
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
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme::text())
                                                    .child(crate::i18n::text(
                                                        "ui.hooks_copilot_status_toggle",
                                                    )),
                                            )
                                            .child(Badge::new(
                                                crate::i18n::text("ui.launch_chats"),
                                                Tone::Muted,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .whitespace_normal()
                                            .text_size(theme::text_ui())
                                            .line_height(rems(17. / 16.))
                                            .text_color(theme::muted())
                                            .child(crate::i18n::text(
                                                "ui.hooks_copilot_status_toggle_description",
                                            )),
                                    ),
                            )
                            .child(
                                Toggle::new(
                                    SharedString::from(format!("hooks-{name}-{option:?}")),
                                    runtime.launch_options.get(option),
                                )
                                .disabled(self.saving.contains(&name))
                                .on_change(
                                    move |enabled, _, cx| {
                                        pane.update(cx, |this, cx| {
                                            this.set_launch_option(name, option, enabled, cx)
                                        })
                                    },
                                ),
                            )
                            .into_any_element(),
                    );
                }

                for (index, row) in hook_rows.iter().enumerate() {
                    let snapshot_id = if row.scope.accent() {
                        Some("AGENT_HOOKS_ACCENT_PILL_SNAPSHOT")
                    } else {
                        Some("AGENT_HOOKS_MUTED_PILL_SNAPSHOT")
                    };
                    card_rows.push(
                        div()
                            .debug_selector(move || format!("AGENT_HOOKS_ROW_{name}_{index}"))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .px_5()
                            .py(rems(12. / 16.))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap_x_3()
                                    .gap_y_1()
                                    .child(
                                        div()
                                            .font_family(theme::UI_MONOSPACE_FONT)
                                            .text_size(theme::text_body())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child(row.event.resolve()),
                                    )
                                    .child(render_scope_pill(row.scope, snapshot_id)),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(theme::text_ui())
                                    .line_height(rems(17. / 16.))
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text(row.description_key)),
                            )
                            .into_any_element(),
                    );
                }

                let shortcut = crate::keymap::effective_binding(
                    "new-terminal",
                    &self.app_store.read(cx).settings.keymap_overrides,
                )
                .map(|combo| crate::keymap::format_combo(&combo));
                let caption_text =
                    format_hooks_caption(caption, &runtime.display_name, shortcut.as_deref());
                (
                    card_rows,
                    Some(
                        runtime_section_caption(caption_text)
                            .debug_selector(|| format!("AGENT_HOOKS_CAPTION_{name}")),
                    ),
                )
            }
            HooksContent::Zero(zero) => {
                let icon_color = if zero.accent_icon {
                    accent_text_on(theme::panel().to_rgb())
                } else {
                    theme::muted()
                };
                let row = div()
                    .debug_selector(|| format!("AGENT_HOOKS_EMPTY_{name}"))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_5()
                    .py(rems(14. / 16.))
                    .child(
                        svg()
                            .flex_none()
                            .path(zero.icon)
                            .size(rems(1.))
                            .text_color(icon_color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .child(
                                div()
                                    .text_size(theme::text_body())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::text())
                                    .child(crate::i18n::text(zero.title_key)),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(theme::text_ui())
                                    .line_height(rems(17. / 16.))
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text(zero.body_key)),
                            ),
                    )
                    .into_any_element();
                (vec![row], None)
            }
        };

        Some(
            div()
                .debug_selector(|| format!("AGENT_HOOKS_{name}"))
                .flex()
                .flex_col()
                .gap_2()
                .child(header)
                .child(SettingsCard::new(rows))
                .children(caption)
                .into_any_element(),
        )
    }
}
