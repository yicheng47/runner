mod appearance;
mod general;
mod render;
mod shortcuts;
mod side_panel;
mod sidebar;

use appearance::*;
pub(crate) use general::*;
#[cfg(test)]
use shortcuts::*;
use side_panel::*;
pub(crate) use sidebar::SidebarSettingsState;

use std::path::{Path, PathBuf};

use std::rc::Rc;

use std::time::Duration;

use gpui::prelude::*;

use gpui::{
    div, px, rems, svg, AnyElement, BoxShadow, Context, Entity, FontWeight, KeyDownEvent,
    PathPromptOptions, Pixels, ScrollHandle, SharedString, Subscription, Window,
};

#[cfg(target_os = "macos")]
use runner_app::terminal_ime::OptionAsMeta;

use runner_app::ui::{
    focus_ring_with_offset, working_dir_text_field, Button, ButtonSize, ButtonVariant, IconButton,
    IconButtonSize, PaneHeader, Scrollbar, SegmentOption, SegmentedControl, SelectHandler,
    SelectLeading, SelectOption, SettingsCard, SettingsRow, StepHandler, Stepper, StyledSelect,
    TextField, Toggle, WorkingDirField,
};

use runner_core::protocol::command::{
    CommandActionOutcome, RunnerCommandState, RunnerCommandStatus,
};

use crate::surfaces::*;

use crate::app_settings::{
    normalize_terminal_line_height, normalize_terminal_scrollback, normalize_zoom, nudge_zoom,
    TerminalCursorStyle, TerminalFontFamily, TERMINAL_FONT_SIZE_MAX, TERMINAL_FONT_SIZE_MIN,
    TERMINAL_LINE_HEIGHT_MAX, TERMINAL_LINE_HEIGHT_MIN, TERMINAL_SCROLLBACK_PRESETS, ZOOM_STEPS,
};

use crate::platform_ui::{SETTINGS_CONTENT_TOP, SETTINGS_DRAG_INSET};

use crate::surfaces::app_shell::TITLEBAR_DRAG_HEIGHT;

use crate::theme::{DarkTheme, LightTheme, ThemeIntent};

use crate::ui::overlay::{ConfirmDialog, ConfirmDialogState};

#[cfg(target_os = "macos")]
use crate::ui_fonts::face_falls_back;
use crate::ui_fonts::{
    chinese_face_options, chinese_family_options, english_face_options, english_family_options,
    face_selector_value, matching_face_postscript, normalize_size, DEFAULT_CHINESE_FAMILY,
    DEFAULT_ENGLISH_FAMILY,
};

use crate::*;

const SETTINGS_SAVE_DELAY_MS: u64 = 300;

const SETTINGS_SELECT_WIDTH: Pixels = px(176.);

const FILE_ICONS_SELECT_WIDTH: Pixels = px(200.);

const TAB_SHORTCUT_ID: &str = "select-tab";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CommandInstallActivity {
    Install,
    Uninstall,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum SettingsPane {
    Account,
    #[default]
    General,
    Missions,
    Appearance,
    Sidebar,
    Notifications,
    Remote,
    Terminal,
    Shortcuts,
    SidePanel,
    Files,
    Agents,
    Usage,
    Skills,
    Mcp,
    Privacy,
    Updates,
    About,
    Archived,
}

impl SettingsPane {
    fn from_route(value: Option<&str>) -> Self {
        match value {
            Some("account") => Self::Account,
            Some("missions") => Self::Missions,
            Some("appearance") => Self::Appearance,
            Some("sidebar") => Self::Sidebar,
            Some("remote") => Self::Remote,
            Some("notifications") => Self::Notifications,
            Some("terminal") => Self::Terminal,
            Some("shortcuts") => Self::Shortcuts,
            Some("side-panel") => Self::SidePanel,
            Some("files") => Self::Files,
            Some("agents") => Self::Agents,
            Some("usage") => Self::Usage,
            Some("mcp") => Self::Mcp,
            Some("skills") => Self::Skills,
            Some("privacy") => Self::Privacy,
            Some("updates") => Self::Updates,
            Some("about") | Some("diagnostics") => Self::About,
            Some("archived") => Self::Archived,
            Some("general") | None | Some(_) => Self::General,
        }
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::General => "general",
            Self::Missions => "missions",
            Self::Appearance => "appearance",
            Self::Sidebar => "sidebar",
            Self::Remote => "remote",
            Self::Notifications => "notifications",
            Self::Terminal => "terminal",
            Self::Shortcuts => "shortcuts",
            Self::SidePanel => "side-panel",
            Self::Files => "files",
            Self::Agents => "agents",
            Self::Usage => "usage",
            Self::Skills => "skills",
            Self::Mcp => "mcp",
            Self::Privacy => "privacy",
            Self::Updates => "updates",
            Self::About => "about",
            Self::Archived => "archived",
        }
    }

    pub(crate) fn label_key(self) -> Option<&'static str> {
        Some(match self {
            Self::Account => "account.title",
            Self::General => "ui.general",
            Self::Missions => "ui.missions",
            Self::Appearance => "ui.appearance",
            Self::Sidebar => "ui.sidebar",
            Self::Remote => "ui.remote_access",
            Self::Notifications => "ui.notifications",
            Self::Terminal => "ui.terminal",
            Self::Shortcuts => "ui.keyboard_shortcuts",
            Self::SidePanel => "side_panel.panel",
            Self::Files => "ui.files",
            Self::Agents => "ui.agents",
            Self::Usage => "ui.usage",
            Self::Skills => "ui.skills",
            Self::Mcp => return None,
            Self::Privacy => "privacy.title",
            Self::Updates => "ui.updates",
            Self::About => "ui.about",
            Self::Archived => "ui.archived",
        })
    }

    pub(crate) fn label(self) -> &'static str {
        self.label_key().map_or("MCP", crate::i18n::text)
    }

    pub(crate) fn label_for(self, locale: crate::i18n::Locale) -> &'static str {
        self.label_key()
            .map_or("MCP", |key| crate::i18n::text_for(locale, key))
    }

    pub(crate) fn search_term_keys(self) -> &'static [&'static str] {
        match self {
            Self::General => &[
                "settings.file_links",
                "settings.file_link_open_in",
                "settings.file_link_editor",
            ],
            #[cfg(target_os = "macos")]
            Self::Appearance => &[
                "appearance.mode",
                "ui.theme",
                "ui.window_material",
                "appearance.interface_font",
                "appearance.chinese_font",
                "appearance.english_font",
                "appearance.interface_font_size",
                "appearance.font_smoothing",
                "appearance.light_mode_theme",
                "appearance.dark_mode_theme",
                "ui.light_theme",
                "ui.dark_theme",
            ],
            #[cfg(not(target_os = "macos"))]
            Self::Appearance => &[
                "appearance.mode",
                "ui.theme",
                "ui.window_material",
                "appearance.light_mode_theme",
                "appearance.dark_mode_theme",
                "ui.light_theme",
                "ui.dark_theme",
            ],
            Self::Sidebar => &[
                "sidebar_settings.views",
                "sidebar_settings.pinned_section",
                "sidebar_settings.status",
                "ui.projects",
                "ui.active",
            ],
            Self::Terminal => &[
                "ui.font_family",
                "terminal.chinese_fallback_font",
                "ui.font_size",
                "terminal.line_height",
                "ui.cursor_style",
                "terminal.blink_cursor",
                #[cfg(target_os = "macos")]
                "terminal.option_as_meta",
                "terminal.scrollback",
                "terminal.copy_on_select",
            ],
            Self::SidePanel => &[
                "side_panel.show",
                "side_panel.surfaces",
                "ui.files",
                "ui.changes",
                "ui.sessions",
            ],
            Self::Files => &[
                "side_panel.file_icons",
                "side_panel.font",
                "side_panel.font_size",
                "side_panel.markdown_open_as",
            ],
            Self::Privacy => &[
                "privacy.telemetry_section",
                "privacy.heartbeat_label",
                "privacy.install_id_label",
                "privacy.reset_id",
                "privacy.honors_dnt",
            ],
            Self::About => &["ui.application_logs"],
            _ => &[],
        }
    }

    /// Row labels the Settings search matches besides the pane's own label.
    fn search_terms(self) -> Vec<&'static str> {
        self.search_term_keys()
            .iter()
            .map(|key| crate::i18n::text(key))
            .collect()
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Account => "user-round.svg",
            Self::General => "settings.svg",
            Self::Missions => "rocket.svg",
            Self::Appearance => "sun.svg",
            Self::Sidebar => "panel-left-open.svg",
            Self::Remote => "globe.svg",
            Self::Notifications => "bell.svg",
            Self::Terminal => "terminal.svg",
            Self::Shortcuts => "keyboard.svg",
            Self::SidePanel => "panel-right-open.svg",
            Self::Files => "folder.svg",
            Self::Agents => "bot.svg",
            Self::Usage => "gauge.svg",
            Self::Skills => "file-text.svg",
            Self::Mcp => "plug.svg",
            Self::Privacy => "shield.svg",
            Self::Updates => "refresh-cw.svg",
            Self::About => "info.svg",
            Self::Archived => "archive.svg",
        }
    }
}

const APP_PANES: &[SettingsPane] = &[
    SettingsPane::General,
    SettingsPane::Appearance,
    SettingsPane::Sidebar,
    SettingsPane::Notifications,
    SettingsPane::Missions,
    SettingsPane::Terminal,
    SettingsPane::Shortcuts,
    SettingsPane::Archived,
];

const SIDE_PANEL_PANES: &[SettingsPane] = &[SettingsPane::SidePanel, SettingsPane::Files];

const INTEGRATION_PANES: &[SettingsPane] = &[SettingsPane::Agents, SettingsPane::Usage];

const CLOUD_PANES: &[SettingsPane] = &[SettingsPane::Account, SettingsPane::Remote];

const SYSTEM_PANES: &[SettingsPane] = &[
    SettingsPane::Privacy,
    SettingsPane::Updates,
    SettingsPane::About,
];

pub(crate) const NAV_GROUPS: &[(&str, &[SettingsPane])] = &[
    ("ui.app", APP_PANES),
    ("side_panel.group", SIDE_PANEL_PANES),
    ("ui.integrations", INTEGRATION_PANES),
    ("ui.cloud", CLOUD_PANES),
    ("ui.system", SYSTEM_PANES),
];

fn filtered_nav_groups(query: &str) -> Vec<(&'static str, Vec<SettingsPane>)> {
    let query = query.trim().to_lowercase();
    NAV_GROUPS
        .iter()
        .filter_map(|(label, panes)| {
            let panes = panes
                .iter()
                .copied()
                .chain(
                    (!query.is_empty() && *panes == INTEGRATION_PANES)
                        .then_some([SettingsPane::Skills, SettingsPane::Mcp])
                        .into_iter()
                        .flatten(),
                )
                .filter(|pane| {
                    query.is_empty()
                        || std::iter::once(pane.label())
                            .chain(pane.search_terms())
                            .any(|term| term.to_lowercase().contains(&query))
                })
                .collect::<Vec<_>>();
            (!panes.is_empty()).then_some((crate::i18n::text(label), panes))
        })
        .collect()
}

#[cfg(test)]
fn launch_dims_for(
    session_id: &str,
    direct_sizes: &HashMap<String, (u16, u16)>,
    mission_size: (u16, u16),
) -> Option<(u16, u16)> {
    direct_sizes.get(session_id).copied().or(Some(mission_size))
}

#[derive(Clone, Copy)]
enum SettingsSelection {
    Language,
    FileLinkEditor,
    DefaultCrew,
    TerminalFont,
    TerminalCjkFont,
    UiFontChineseFamily,
    UiFontChineseFace,
    UiFontEnglishFamily,
    UiFontEnglishFace,
    TerminalCursor,
    TerminalScrollback,
    #[cfg(target_os = "macos")]
    OptionAsMeta,
    QuitBehavior,
    FileIcons,
    FilesFont,
    MarkdownOpenAs,
    UsageThreshold,
}

pub(crate) struct SettingsState {
    pub(crate) remote: settings::remote::RemotePaneState,
    pub(crate) sidebar: SidebarSettingsState,
    pub(crate) pane: SettingsPane,
    focus: FocusHandle,
    search_query: String,
    search: Entity<TextField>,
    shortcut_query: String,
    shortcut_search: Entity<TextField>,
    shortcut_recording: Option<&'static str>,
    shortcut_conflict: Option<ShortcutConflict>,
    shortcut_recording_focus: FocusHandle,
    default_crew: Entity<StyledSelect>,
    default_working_dir: Entity<TextField>,
    working_dir_browse_focus: FocusHandle,
    terminal_font: Entity<StyledSelect>,
    terminal_cjk_font: Entity<StyledSelect>,
    ui_font_chinese_family: Entity<StyledSelect>,
    ui_font_chinese_face: Entity<StyledSelect>,
    ui_font_english_family: Entity<StyledSelect>,
    ui_font_english_face: Entity<StyledSelect>,
    ui_font_size_input: Entity<TextField>,
    /// The last value written into the size field by settings synchronization.
    /// A focused field may hold this stale text while another window changes the
    /// size; committing it unchanged must not overwrite the newer value.
    ui_font_size_synced: String,
    pub(crate) appearance_confirm: ConfirmDialogState,
    terminal_cursor: Entity<StyledSelect>,
    terminal_scrollback: Entity<StyledSelect>,
    #[cfg(target_os = "macos")]
    pub(crate) option_as_meta: Entity<StyledSelect>,
    file_icons: Entity<StyledSelect>,
    files_font: Entity<StyledSelect>,
    markdown_open_as: Entity<StyledSelect>,
    pub(crate) usage_threshold: Entity<StyledSelect>,
    pub(crate) usage_interval: Entity<StyledSelect>,
    pub(crate) language: Entity<StyledSelect>,
    pub(crate) file_link_editor: Entity<StyledSelect>,
    pub(crate) quit_behavior: Entity<StyledSelect>,
    agents: Option<Entity<settings::agents::AgentsPane>>,
    pub(crate) privacy: Option<Entity<settings::privacy::PrivacyPane>>,
    updates: Option<Entity<settings::updates::UpdatesPane>>,
    about: Option<Entity<settings::about::AboutPane>>,
    pub(crate) archived: Option<Entity<settings::archived::ArchivedPane>>,
    nav_scroll: ScrollHandle,
    nav_scrollbar: Entity<Scrollbar>,
    content_scroll: ScrollHandle,
    content_scrollbar: Entity<Scrollbar>,
    light_theme_scroll: ScrollHandle,
    dark_theme_scroll: ScrollHandle,
    light_theme_focus: Vec<FocusHandle>,
    dark_theme_focus: Vec<FocusHandle>,
    light_theme_pending_scroll: Rc<std::cell::Cell<Option<usize>>>,
    dark_theme_pending_scroll: Rc<std::cell::Cell<Option<usize>>>,
    command_install_activity: Option<CommandInstallActivity>,
    command_install_error: Option<(CommandInstallActivity, PathBuf, String)>,
    command_install_task: Option<gpui::Task<()>>,
    save_generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl SettingsState {
    pub(crate) fn new(
        root: Entity<NativeRoot>,
        settings: &AppSettings,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) -> Self {
        let search = cx.new(|input_cx| {
            let mut input = TextField::new(
                input_cx.focus_handle(),
                "",
                crate::i18n::message("ui.search_settings"),
                false,
            )
            .text_size(theme::text_body());
            input.set_bare(true, input_cx);
            input
        });
        let shortcut_search = cx.new(|input_cx| {
            let mut input = TextField::new(
                input_cx.focus_handle(),
                "",
                crate::i18n::message("ui.search_shortcuts"),
                false,
            )
            .text_size(theme::text_body());
            input.set_bare(true, input_cx);
            input
        });
        let default_working_dir = cx.new(|input_cx| {
            working_dir_text_field(
                input_cx.focus_handle(),
                settings.default_working_dir.clone(),
                runner_app::ui::working_dir_placeholder(None, ""),
            )
            .truncate_unfocused()
        });
        let usage_threshold = settings_select(
            &root,
            "usage-threshold",
            settings.notifications.usage.threshold.to_string(),
            [50, 60, 70, 80, 90]
                .into_iter()
                .map(|n| SelectOption::new(n.to_string(), format!("{n}%")))
                .collect(),
            SettingsSelection::UsageThreshold,
            cx,
        );
        let interval_root = root.clone();
        let usage_interval = cx.new(|cx| {
            StyledSelect::new(
                "usage-interval",
                cx.focus_handle(),
                "900",
                [300, 900, 1800, 3600]
                    .into_iter()
                    .map(|n| {
                        SelectOption::new(
                            n.to_string(),
                            crate::i18n::message(match n {
                                300 => "usage.every_5",
                                900 => "usage.every_15",
                                1800 => "usage.every_30",
                                _ => "usage.every_hour",
                            }),
                        )
                    })
                    .collect(),
                Rc::new(move |value, _, cx| {
                    interval_root.update(cx, |root, cx| {
                        if let Ok(seconds) = value.parse() {
                            if let Err(error) = root.core(cx).usage_set_interval(seconds) {
                                if let Ok(seconds) = root.core(cx).usage_interval() {
                                    let select = root.settings_page.usage_interval.clone();
                                    cx.defer(move |cx| {
                                        select.update(cx, |select, cx| {
                                            select.set_value(seconds.to_string(), cx)
                                        })
                                    });
                                }
                                root.show_toast(
                                    error.to_string(),
                                    crate::toast::ToastTone::Error,
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                }),
                cx,
            )
            .width(px(140.))
        });
        let default_crew = settings_select(
            &root,
            "settings-default-crew",
            settings.default_crew_id.clone(),
            vec![SelectOption::new("", crate::i18n::message("ui.no_default"))],
            SettingsSelection::DefaultCrew,
            cx,
        );
        let font_cache = crate::terminal::fonts::FontFamilyCache::global(cx);
        let terminal_font = settings_select(
            &root,
            "settings-terminal-font",
            settings.terminal_font_family.family(),
            terminal_font_options(&settings.terminal_font_family, cx),
            SettingsSelection::TerminalFont,
            cx,
        );
        let terminal_cjk_font = settings_select(
            &root,
            "settings-terminal-cjk-font",
            terminal_cjk_font_value(settings.terminal_cjk_font_family.as_deref()),
            terminal_cjk_font_options(settings.terminal_cjk_font_family.as_deref(), cx),
            SettingsSelection::TerminalCjkFont,
            cx,
        );
        let ui_catalog = crate::terminal::fonts::FontFamilyCache::loaded(cx)
            .and_then(|families| families.ui_catalog.as_ref());
        let ui_chinese_family = settings
            .ui_font_chinese_family
            .as_deref()
            .unwrap_or(DEFAULT_CHINESE_FAMILY);
        let ui_english_family = settings
            .ui_font_english_family
            .as_deref()
            .unwrap_or(DEFAULT_ENGLISH_FAMILY);
        let ui_chinese_face_value = face_selector_value(
            settings.ui_font_chinese_face.as_deref(),
            ui_chinese_family,
            ui_catalog,
        );
        let ui_english_face_value = face_selector_value(
            settings.ui_font_english_face.as_deref(),
            ui_english_family,
            ui_catalog,
        );
        let ui_chinese_family_options =
            chinese_family_options(settings.ui_font_chinese_family.as_deref(), ui_catalog);
        let ui_chinese_face_options = chinese_face_options(
            settings.ui_font_chinese_face.as_deref(),
            ui_chinese_family,
            ui_catalog,
        );
        let ui_english_family_options =
            english_family_options(settings.ui_font_english_family.as_deref(), ui_catalog);
        let ui_english_face_options = english_face_options(
            settings.ui_font_english_face.as_deref(),
            ui_english_family,
            ui_catalog,
        );
        let ui_font_chinese_family = settings_select(
            &root,
            "settings-ui-font-chinese-family",
            ui_chinese_family,
            ui_chinese_family_options,
            SettingsSelection::UiFontChineseFamily,
            cx,
        );
        let ui_font_chinese_face = settings_select(
            &root,
            "settings-ui-font-chinese-face",
            ui_chinese_face_value,
            ui_chinese_face_options,
            SettingsSelection::UiFontChineseFace,
            cx,
        );
        let ui_font_english_family = settings_select(
            &root,
            "settings-ui-font-english-family",
            ui_english_family,
            ui_english_family_options,
            SettingsSelection::UiFontEnglishFamily,
            cx,
        );
        let ui_font_english_face = settings_select(
            &root,
            "settings-ui-font-english-face",
            ui_english_face_value,
            ui_english_face_options,
            SettingsSelection::UiFontEnglishFace,
            cx,
        );
        let size_commit_root = root.downgrade();
        let ui_font_size_input = cx.new(|input_cx| {
            TextField::new(
                input_cx.focus_handle(),
                format!("{:.1}", settings.ui_font_size),
                "",
                true,
            )
            .text_size(theme::text_body())
            .key_interceptor(Rc::new(move |event, _window, cx| {
                if event.keystroke.key != "enter" {
                    return false;
                }
                if let Some(root) = size_commit_root.upgrade() {
                    root.update(cx, |root, cx| root.commit_ui_font_size_input(cx));
                }
                true
            }))
        });
        let font_subscription = cx.observe(&font_cache, |this, _, cx| {
            this.sync_terminal_font_options(cx);
            cx.notify();
        });
        let terminal_cursor = settings_select(
            &root,
            "settings-terminal-cursor",
            terminal_cursor_value(settings.terminal_cursor_style),
            ["block", "underline", "bar"]
                .into_iter()
                .map(|value| {
                    let label = match value {
                        "block" => "ui.block",
                        "underline" => "ui.underline",
                        _ => "ui.bar",
                    };
                    SelectOption::new(value, crate::i18n::message(label))
                })
                .collect(),
            SettingsSelection::TerminalCursor,
            cx,
        );
        let terminal_scrollback = settings_select(
            &root,
            "settings-terminal-scrollback",
            settings.terminal_scrollback_lines.to_string(),
            terminal_scrollback_options(settings.terminal_scrollback_lines),
            SettingsSelection::TerminalScrollback,
            cx,
        );
        #[cfg(target_os = "macos")]
        let option_as_meta = settings_select(
            &root,
            "settings-option-as-meta",
            settings.option_as_meta.key(),
            OptionAsMeta::ALL
                .into_iter()
                .map(|value| {
                    SelectOption::new(value.key(), i18n::message(value.label_key()))
                        .description(i18n::message(value.description_key()))
                })
                .collect(),
            SettingsSelection::OptionAsMeta,
            cx,
        );
        let file_icons = settings_select(
            &root,
            "settings-file-icons",
            settings.file_icons.key(),
            file_icon_options(),
            SettingsSelection::FileIcons,
            cx,
        );
        let files_font = settings_select(
            &root,
            "settings-files-font",
            files_font_value(settings.files_font_family.as_ref()),
            files_font_options(settings.files_font_family.as_ref(), cx),
            SettingsSelection::FilesFont,
            cx,
        );
        let markdown_open_as = settings_select(
            &root,
            "settings-markdown-open-as",
            settings.markdown_open_as.key(),
            markdown_open_as_options(),
            SettingsSelection::MarkdownOpenAs,
            cx,
        );
        let language = settings_select(
            &root,
            "settings-language",
            settings.language.key(),
            i18n::Language::ALL
                .into_iter()
                .map(|language| SelectOption::new(language.key(), language.label_source()))
                .collect(),
            SettingsSelection::Language,
            cx,
        );
        let file_link_editor = settings_select(
            &root,
            "settings-file-link-editor",
            settings.file_link_editor.key(),
            crate::surfaces::files::file_link_editor_options(cx),
            SettingsSelection::FileLinkEditor,
            cx,
        );
        let quit_behavior = settings_select(
            &root,
            "settings-quit-behavior",
            settings.quit_behavior.key(),
            runner_app::lifecycle::QuitBehavior::ALL
                .into_iter()
                .map(|value| {
                    SelectOption::new(value.key(), i18n::message(value.label_key()))
                        .description(i18n::message(value.description_key()))
                })
                .collect(),
            SettingsSelection::QuitBehavior,
            cx,
        );
        let owner = cx.entity_id();
        let nav_scroll = ScrollHandle::new();
        let nav_scrollbar = cx.new(|_| Scrollbar::app(nav_scroll.clone(), owner));
        let content_scroll = ScrollHandle::new();
        let content_scrollbar = cx.new(|_| Scrollbar::app(content_scroll.clone(), owner));
        let light_theme_scroll = ScrollHandle::new();
        let dark_theme_scroll = ScrollHandle::new();
        let light_theme_focus: Vec<_> = (0..theme::LightTheme::ALL.len())
            .map(|_| cx.focus_handle().tab_stop(true).tab_index(0))
            .collect();
        let dark_theme_focus: Vec<_> = (0..theme::DarkTheme::ALL.len())
            .map(|_| cx.focus_handle().tab_stop(true).tab_index(0))
            .collect();
        let light_theme_pending_scroll = Rc::new(std::cell::Cell::new(None));
        let dark_theme_pending_scroll = Rc::new(std::cell::Cell::new(None));

        let search_subscription = cx.observe(&search, |this, input, cx| {
            let query = input.read(cx).text().to_owned();
            if this.settings_page.search_query != query {
                this.settings_page.search_query = query;
                cx.notify();
            }
        });
        let shortcut_search_subscription = cx.observe(&shortcut_search, |this, input, cx| {
            let query = input.read(cx).text().to_owned();
            if this.settings_page.shortcut_query != query {
                this.settings_page.shortcut_query = query;
                cx.notify();
            }
        });
        let ui_font_size_focus = ui_font_size_input.read(cx).focus_handle();
        let ui_font_size_blur_subscription =
            cx.on_focus_out(&ui_font_size_focus, window, |this, _, _, cx| {
                this.commit_ui_font_size_input(cx);
            });
        let working_dir_subscription = cx.observe(&default_working_dir, |this, input, cx| {
            let value = input.read(cx).text().trim().to_owned();
            if this.settings(cx).default_working_dir != value {
                this.update_app_settings(cx, false, |settings| {
                    settings.default_working_dir = value;
                    true
                });
                this.schedule_settings_save(cx);
            }
        });
        // Catch Cmd/Ctrl+F when Settings is open but focus fell outside `SETTINGS_CHROME`
        // (for example after an unmounted control or window blur), where context-scoped
        // keybindings do not match.
        let window_handle = window.window_handle();
        let find_root = root.downgrade();
        let find_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != window_handle
                || !keymap::is_settings_find_keystroke(&event.keystroke)
            {
                return;
            }
            let _ = find_root.update(cx, |this, cx| {
                if this.route == AppRoute::Settings
                    && !this.settings_page_contains_focused(window, cx)
                    && this.focus_settings_search(window, cx)
                {
                    cx.stop_propagation();
                }
            });
        });
        let mut subscriptions = vec![
            font_subscription,
            search_subscription,
            shortcut_search_subscription,
            ui_font_size_blur_subscription,
            working_dir_subscription,
            find_interceptor,
        ];
        for (index, handle) in light_theme_focus.iter().enumerate() {
            subscriptions.push(cx.on_focus(handle, window, move |this, window, cx| {
                if window.last_input_was_keyboard() {
                    this.scroll_theme_gallery_card_into_view(false, index, cx);
                }
            }));
        }
        for (index, handle) in dark_theme_focus.iter().enumerate() {
            subscriptions.push(cx.on_focus(handle, window, move |this, window, cx| {
                if window.last_input_was_keyboard() {
                    this.scroll_theme_gallery_card_into_view(true, index, cx);
                }
            }));
        }
        Self {
            remote: settings::remote::RemotePaneState::new(cx),
            sidebar: SidebarSettingsState::new(settings.sidebar.active_session_preset(), cx),
            pane: SettingsPane::General,
            focus: cx.focus_handle(),
            search_query: String::new(),
            search,
            shortcut_query: String::new(),
            shortcut_search,
            shortcut_recording: None,
            shortcut_conflict: None,
            shortcut_recording_focus: cx.focus_handle(),
            default_crew,
            default_working_dir,
            working_dir_browse_focus: cx.focus_handle(),
            terminal_font,
            terminal_cjk_font,
            ui_font_chinese_family,
            ui_font_chinese_face,
            ui_font_english_family,
            ui_font_english_face,
            ui_font_size_input,
            ui_font_size_synced: format!("{:.1}", settings.ui_font_size),
            appearance_confirm: ConfirmDialogState::default(),
            terminal_cursor,
            terminal_scrollback,
            #[cfg(target_os = "macos")]
            option_as_meta,
            file_icons,
            files_font,
            markdown_open_as,
            usage_threshold,
            usage_interval,
            language,
            file_link_editor,
            quit_behavior,
            agents: None,
            privacy: None,
            updates: None,
            about: None,
            archived: None,
            nav_scroll,
            nav_scrollbar,
            content_scroll,
            content_scrollbar,
            light_theme_scroll,
            dark_theme_scroll,
            light_theme_focus,
            dark_theme_focus,
            light_theme_pending_scroll,
            dark_theme_pending_scroll,
            command_install_activity: None,
            command_install_error: None,
            command_install_task: None,
            save_generation: 0,
            _subscriptions: subscriptions,
        }
    }

    fn has_open_popup(&self, cx: &gpui::App) -> bool {
        let select_open = |select: &Entity<StyledSelect>| select.read(cx).is_open();
        match self.pane {
            SettingsPane::General => {
                select_open(&self.language)
                    || select_open(&self.file_link_editor)
                    || select_open(&self.quit_behavior)
            }
            SettingsPane::Missions => select_open(&self.default_crew),
            SettingsPane::Sidebar => self.sidebar.status_menu_open,
            SettingsPane::Notifications => select_open(&self.usage_threshold),
            SettingsPane::Appearance => {
                select_open(&self.ui_font_chinese_family)
                    || select_open(&self.ui_font_chinese_face)
                    || select_open(&self.ui_font_english_family)
                    || select_open(&self.ui_font_english_face)
            }
            SettingsPane::Terminal => {
                select_open(&self.terminal_font)
                    || select_open(&self.terminal_cjk_font)
                    || select_open(&self.terminal_cursor)
                    || select_open(&self.terminal_scrollback)
                    || {
                        #[cfg(target_os = "macos")]
                        {
                            select_open(&self.option_as_meta)
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            false
                        }
                    }
            }
            SettingsPane::Files => {
                select_open(&self.file_icons)
                    || select_open(&self.files_font)
                    || select_open(&self.markdown_open_as)
            }
            SettingsPane::Usage => select_open(&self.usage_interval),
            SettingsPane::Agents => self
                .agents
                .as_ref()
                .is_some_and(|agents| agents.read(cx).has_open_menu(cx)),
            _ => false,
        }
    }
}

struct ShortcutConflict {
    id: &'static str,
    message: i18n::Text,
}

/// The content column: the platform's titlebar drag strip, if it draws one,
/// the padded scroll container with its centered column, and the scrollbar
/// in an overlay. The overlay's top inset keeps the thumb out from under the
/// traffic lights where the page draws its own strip, and its bottom inset
/// keeps it out of the window's bottom corner on every platform (#553). The
/// overlay has no id or handlers, so wheel and click pass through it to the
/// scroll container.
const SETTINGS_CONTENT_MAX_WIDTH: f32 = 760.;
// Fits 6 × 144 px theme cards + 5 × 8 px gaps + 24 px horizontal padding + 2 px outer border
// with a 2 px subpixel cushion across zoom steps so the 6-card Light gallery has zero overflow
// at desktop widths while the 7-card Dark gallery scrolls cleanly on a single row.
const APPEARANCE_CONTENT_MAX_WIDTH: f32 = 932.;

fn settings_content_column(
    titlebar_drag_area: Option<impl IntoElement>,
    content: Option<AnyElement>,
    scroll: &ScrollHandle,
    scrollbar: Entity<Scrollbar>,
    zoom: f32,
    horizontal_padding: Pixels,
    max_width_px: f32,
) -> impl IntoElement {
    div()
        .relative()
        .min_w(px(0.))
        .min_h(px(0.))
        .h_full()
        .flex_1()
        .children(titlebar_drag_area)
        .child(
            div()
                .id("settings-content-scroll")
                .size_full()
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .scrollbar_width(px(0.))
                .track_scroll(scroll)
                .px(horizontal_padding)
                .pb(rems(64. / 16.))
                .pt(rems(SETTINGS_CONTENT_TOP / 16.))
                .children(content.map(|content| {
                    div()
                        .mx_auto()
                        .w_full()
                        .max_w(rems(max_width_px / 16.))
                        .child(content)
                })),
        )
        .child(
            div()
                .absolute()
                .top(px(SETTINGS_DRAG_INSET * zoom))
                .bottom(px(TITLEBAR_DRAG_HEIGHT * zoom))
                .left_0()
                .right_0()
                .child(
                    div()
                        .debug_selector(|| "SETTINGS_CONTENT_SCROLLBAR_TRACK".into())
                        .relative()
                        .size_full()
                        .child(scrollbar),
                ),
        )
}

fn terminal_cjk_font_value(family: Option<&str>) -> String {
    family.unwrap_or_default().to_owned()
}

/// Every installed family, since a Chinese fallback need not be monospaced;
/// reserved `.` families are left out because CoreText resolves some of them to
/// unrelated faces inside a cascade list (#730).
fn terminal_cjk_font_options(family: Option<&str>, cx: &App) -> Vec<SelectOption> {
    use crate::terminal::fonts::{FontFamilyCache, BUNDLED_FONT};
    let mut options = vec![SelectOption::new("", crate::i18n::message("ui.default"))];
    if let Some(families) = FontFamilyCache::loaded(cx) {
        let mut installed = families
            .all
            .iter()
            .filter(|name| {
                name.as_str() != BUNDLED_FONT
                    && !name.starts_with('.')
                    && crate::app_settings::cjk_fallback_is_supported(name)
            })
            .map(|name| SelectOption::new(name, name.clone()))
            .collect::<Vec<_>>();
        installed.sort_by_key(|option| option.label.to_lowercase());
        if let Some(first) = installed.first_mut() {
            *first = first.clone().section(crate::i18n::message("ui.installed"));
        }
        options.extend(installed);
        if let Some(family) = family {
            if !families.all.iter().any(|name| name == family) {
                options.push(
                    SelectOption::new(family, family.to_owned())
                        .section(crate::i18n::message("ui.installed"))
                        .description(crate::i18n::message("ui.not_installed")),
                );
            }
        }
    } else if let Some(family) = family {
        options.push(SelectOption::new(family, family.to_owned()));
    }
    options
}

fn terminal_font_options(family: &TerminalFontFamily, cx: &App) -> Vec<SelectOption> {
    use crate::terminal::fonts::{FontFamilyCache, BUNDLED_FONT};
    let mut options = vec![SelectOption::new(BUNDLED_FONT, "JetBrains Mono")
        .section(crate::i18n::message("ui.bundled"))];
    if let Some(families) = FontFamilyCache::loaded(cx) {
        let mut installed = families
            .monospace
            .iter()
            .map(|name| SelectOption::new(name, name.clone()))
            .collect::<Vec<_>>();
        if let Some(first) = installed.first_mut() {
            *first = first.clone().section(crate::i18n::message("ui.installed"));
        }
        options.extend(installed);
        if !options.iter().any(|option| option.value == family.family()) {
            let mut saved = SelectOption::new(family.family(), family.family().to_owned())
                .section(crate::i18n::message("ui.installed"));
            if !families.all.iter().any(|name| name == family.family()) {
                saved = saved.description(crate::i18n::message("ui.not_installed"));
            }
            options.push(saved);
        }
    } else if family.family() != BUNDLED_FONT {
        options.push(SelectOption::new(
            family.family(),
            family.family().to_owned(),
        ));
    }
    options
}

fn settings_select(
    root: &Entity<NativeRoot>,
    id: &'static str,
    value: impl Into<String>,
    options: Vec<SelectOption>,
    selection: SettingsSelection,
    cx: &mut Context<NativeRoot>,
) -> Entity<StyledSelect> {
    let root = root.clone();
    let handler: SelectHandler = Rc::new(move |value, window, cx| {
        root.update(cx, |this, root_cx| {
            this.apply_settings_selection(selection, &value, window, root_cx)
        });
    });
    let value = value.into();
    let width = match selection {
        // Room for the sample icons beside the longest name, Catppuccin.
        SettingsSelection::FileIcons => Some(FILE_ICONS_SELECT_WIDTH),
        SettingsSelection::Language => Some(SETTINGS_SELECT_WIDTH),
        SettingsSelection::FileLinkEditor
        | SettingsSelection::DefaultCrew
        | SettingsSelection::TerminalFont
        | SettingsSelection::TerminalCjkFont
        | SettingsSelection::UiFontChineseFamily
        | SettingsSelection::UiFontChineseFace
        | SettingsSelection::UiFontEnglishFamily
        | SettingsSelection::UiFontEnglishFace
        | SettingsSelection::TerminalCursor
        | SettingsSelection::TerminalScrollback
        | SettingsSelection::QuitBehavior
        | SettingsSelection::FilesFont
        | SettingsSelection::MarkdownOpenAs
        | SettingsSelection::UsageThreshold => None,
        #[cfg(target_os = "macos")]
        SettingsSelection::OptionAsMeta => None,
    };
    cx.new(|select_cx| {
        let select = StyledSelect::new(
            id,
            select_cx.focus_handle(),
            value,
            options,
            handler,
            select_cx,
        );
        let select = if matches!(
            selection,
            SettingsSelection::TerminalFont
                | SettingsSelection::TerminalCjkFont
                | SettingsSelection::FilesFont
        ) {
            select
                .searchable(crate::i18n::message("ui.search_fonts"), select_cx)
                .width(px(220.))
        } else {
            select
        };
        let select = if matches!(selection, SettingsSelection::QuitBehavior) {
            select.min_menu_width(px(300.))
        } else {
            select
        };
        #[cfg(target_os = "macos")]
        let select = if matches!(selection, SettingsSelection::OptionAsMeta) {
            select.wrapped_menu(px(350.))
        } else {
            select
        };
        match width {
            Some(width) => select.width(width),
            None => select,
        }
    })
}

impl NativeRoot {
    pub(crate) fn reset_settings_scroll(&self, cx: &mut Context<Self>) {
        self.settings_page
            .content_scroll
            .set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    pub(crate) fn focus_settings_page(&self, window: &mut Window, cx: &mut App) {
        self.settings_page.focus.focus(window, cx);
    }

    pub(crate) fn settings_page_contains_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.settings_page.focus.contains_focused(window, cx)
    }

    pub(crate) fn shortcut_recording_active(&self) -> bool {
        self.settings_page.shortcut_recording.is_some()
    }

    fn refresh_settings_crews(&self, cx: &mut Context<Self>) {
        let core = self.core(cx).clone();
        let task = cx.background_spawn(async move {
            core.crew_list_all()
                .map(|crews| {
                    crews
                        .into_iter()
                        .map(|item| (item.crew.id, item.crew.name))
                        .collect::<Vec<_>>()
                })
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |this, cx| {
                if this.route != AppRoute::Settings
                    || this.settings_page.pane != SettingsPane::Missions
                {
                    return;
                }
                let Ok(crews) = result else { return };
                let mut options =
                    vec![SelectOption::new("", crate::i18n::message("ui.no_default"))];
                options.extend(
                    crews
                        .into_iter()
                        .map(|(id, name)| SelectOption::new(id, name)),
                );
                this.settings_page
                    .default_crew
                    .update(cx, |select, select_cx| {
                        select.set_options(options, select_cx)
                    });
            });
        })
        .detach();
    }

    fn schedule_settings_save(&mut self, cx: &mut Context<Self>) {
        self.settings_page.save_generation = self.settings_page.save_generation.wrapping_add(1);
        let generation = self.settings_page.save_generation;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SETTINGS_SAVE_DELAY_MS))
                .await;
            let _ = weak.update(cx, |this, root_cx| {
                if this.settings_page.save_generation == generation {
                    this.save_settings(root_cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn enter_settings_pane(
        &mut self,
        pane: SettingsPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(pane, SettingsPane::Skills | SettingsPane::Mcp) {
            self.enter_settings_pane(SettingsPane::Agents, window, cx);
            let tab = if pane == SettingsPane::Skills {
                settings::agents::AgentTab::Skills
            } else {
                settings::agents::AgentTab::Mcp
            };
            if let Some(agents) = self.settings_page.agents.clone() {
                agents.update(cx, |pane, cx| pane.open_tab(tab, cx));
            }
            return;
        }

        if self.settings_page.pane != pane {
            self.dismiss_remote_dialog();
        }
        if pane != SettingsPane::Shortcuts && self.settings_page.shortcut_recording.is_some() {
            self.finish_shortcut_recording(window, cx);
        }
        if self.route != AppRoute::Settings
            || (self.settings_page.pane == SettingsPane::Shortcuts)
                != (pane == SettingsPane::Shortcuts)
        {
            self.settings_page.shortcut_query.clear();
            self.settings_page
                .shortcut_search
                .update(cx, |input, input_cx| input.reset("", input_cx));
        }
        if self.route != AppRoute::Settings {
            self.app_store.update(cx, |store, _| {
                store.refresh_runner_command_status();
                store.refresh_runner_skill_status();
            });
            self.settings_return_route = self.route.clone();
            self.settings_return_remote_drawer_shell = self
                .remote_client
                .remote_mission_workspace()
                .filter(|_| self.remote_client.is_active())
                .and_then(|workspace| workspace.read(cx).active_remote_drawer_shell(window, cx));
            self.settings_page.search_query.clear();
            self.settings_page
                .search
                .update(cx, |input, input_cx| input.reset("", input_cx));
            self.usage.close();
            self.sidebar_switcher.close_without_focus();
            self.remote_client.ui.picker_open = false;
            if self.remote_client.ui.pair.take().is_some() {
                self.remote_client.ui.pair_generation += 1;
            }
            self.remote_client.sync_usage_popover(false, cx);
            self.update_popover.close_without_focus();
            let palette = self.command_palette.clone();
            window.defer(cx, move |_, cx| {
                palette.update(cx, |palette, palette_cx| {
                    palette.dismiss_without_focus(palette_cx)
                });
            });
            if let Some(sidebar) = self.remote_client.sidebar() {
                sidebar.update(cx, |sidebar, sidebar_cx| {
                    sidebar.clear_shortcut_pills(sidebar_cx);
                });
            }
            self.dismiss_sidebar_transients(cx);
            self.set_route(AppRoute::Settings, cx);
        }
        self.settings_page.pane = pane;
        match pane {
            SettingsPane::Account | SettingsPane::Remote => self.enter_remote_settings(cx),
            SettingsPane::Missions => self.refresh_settings_crews(cx),
            SettingsPane::Usage => {
                let _ = self
                    .core(cx)
                    .usage_refresh(runner_core::protocol::RefreshReason::Open);
                if let Ok(seconds) = self.core(cx).usage_interval() {
                    self.settings_page
                        .usage_interval
                        .update(cx, |select, cx| select.set_value(seconds.to_string(), cx));
                }
            }
            SettingsPane::Agents => {
                if self.settings_page.agents.is_none() {
                    let shell = cx.entity().downgrade();
                    let app_store = self.app_store.clone();
                    self.settings_page.agents = Some(cx.new(|pane_cx| {
                        settings::agents::AgentsPane::new(shell, app_store, window, pane_cx)
                    }));
                }
                if let Some(agents) = self.settings_page.agents.clone() {
                    agents.update(cx, |pane, pane_cx| {
                        pane.show_list(pane_cx);
                        pane.refresh(pane_cx);
                    });
                }
                let _ = self.core(cx).runtime_check_updates(false);
            }
            SettingsPane::Skills | SettingsPane::Mcp => {}
            SettingsPane::Privacy => {
                if self.settings_page.privacy.is_none() {
                    let app_store = self.app_store.clone();
                    self.settings_page.privacy =
                        Some(cx.new(|pane_cx| {
                            settings::privacy::PrivacyPane::new(app_store, pane_cx)
                        }));
                }
                if let Some(privacy) = self.settings_page.privacy.clone() {
                    privacy.update(cx, |pane, pane_cx| pane.refresh(pane_cx));
                }
            }
            SettingsPane::Updates => {
                if self.settings_page.updates.is_none() {
                    let app_store = self.app_store.clone();
                    let updater = runner_app::updater::global_updater(cx);
                    let log_dir = self.log_dir.clone();
                    let root = cx.weak_entity();
                    self.settings_page.updates = Some(cx.new(|pane_cx| {
                        settings::updates::UpdatesPane::new(
                            app_store, updater, log_dir, root, pane_cx,
                        )
                    }));
                }
                if let Some(updates) = self.settings_page.updates.clone() {
                    updates.update(cx, |pane, pane_cx| pane.refresh(pane_cx));
                }
            }
            SettingsPane::About => {
                if self.settings_page.about.is_none() {
                    let log_dir = self.log_dir.clone();
                    self.settings_page.about =
                        Some(cx.new(move |_| settings::about::AboutPane::new(log_dir)));
                }
            }
            SettingsPane::Archived => {
                if self.settings_page.archived.is_none() {
                    let shell = cx.entity().downgrade();
                    let app_store = self.app_store.clone();
                    self.settings_page.archived = Some(cx.new(|pane_cx| {
                        settings::archived::ArchivedPane::new(shell, app_store, pane_cx)
                    }));
                }
                if let Some(archived) = self.settings_page.archived.clone() {
                    archived.update(cx, |pane, pane_cx| pane.refresh(pane_cx));
                }
            }
            SettingsPane::General => {
                self.sync_file_link_editor_select(cx);
            }
            SettingsPane::Sidebar => {
                self.settings_page.sidebar.close_status_menu();
                self.settings_page.sidebar.clear_drag();
                let current = self.settings(cx).sidebar.active_session_preset();
                if current.is_phase_1a() {
                    self.settings_page.sidebar.editing = current;
                }
            }
            SettingsPane::Appearance => {
                let settings = self.settings(cx);
                let light_index = theme::LightTheme::ALL
                    .iter()
                    .position(|choice| *choice == settings.light_app_theme);
                let dark_index = theme::DarkTheme::ALL
                    .iter()
                    .position(|choice| *choice == settings.dark_app_theme);
                self.settings_page
                    .light_theme_pending_scroll
                    .set(light_index);
                self.settings_page.dark_theme_pending_scroll.set(dark_index);
            }
            SettingsPane::Terminal
            | SettingsPane::Shortcuts
            | SettingsPane::SidePanel
            | SettingsPane::Files
            | SettingsPane::Notifications => {}
        }
        window.focus(&self.settings_page.focus, cx);
        cx.notify();
    }

    pub(crate) fn enter_settings_route(
        &mut self,
        pane: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.enter_settings_pane(SettingsPane::from_route(pane), window, cx);
    }

    fn apply_settings_selection(
        &mut self,
        selection: SettingsSelection,
        value: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let catalog = crate::terminal::fonts::FontFamilyCache::loaded(cx)
            .and_then(|families| families.ui_catalog.as_ref());
        let (chinese_face, english_face) = {
            let settings = self.settings(cx);
            (
                matching_face_postscript(catalog, value, settings.ui_font_chinese_face.as_deref()),
                matching_face_postscript(catalog, value, settings.ui_font_english_face.as_deref()),
            )
        };
        let changed = self.update_app_settings(cx, true, |settings| match selection {
            SettingsSelection::Language => i18n::Language::ALL
                .into_iter()
                .find(|language| language.key() == value)
                .is_some_and(|language| update_if_changed(&mut settings.language, language)),
            SettingsSelection::FileLinkEditor => crate::app_settings::FileLinkEditor::parse(value)
                .is_some_and(|editor| update_if_changed(&mut settings.file_link_editor, editor)),
            SettingsSelection::DefaultCrew => {
                update_if_changed(&mut settings.default_crew_id, value.to_owned())
            }
            SettingsSelection::TerminalFont => update_if_changed(
                &mut settings.terminal_font_family,
                TerminalFontFamily::new(value),
            ),
            SettingsSelection::TerminalCjkFont => update_if_changed(
                &mut settings.terminal_cjk_font_family,
                (!value.is_empty()).then(|| value.to_owned()),
            ),
            SettingsSelection::UiFontChineseFamily => {
                update_if_changed(&mut settings.ui_font_chinese_family, Some(value.to_owned()))
                    | update_if_changed(&mut settings.ui_font_chinese_face, chinese_face.clone())
            }
            SettingsSelection::UiFontChineseFace => update_if_changed(
                &mut settings.ui_font_chinese_face,
                (!value.is_empty()).then(|| value.to_owned()),
            ),
            SettingsSelection::UiFontEnglishFamily => {
                update_if_changed(&mut settings.ui_font_english_family, Some(value.to_owned()))
                    | update_if_changed(&mut settings.ui_font_english_face, english_face.clone())
            }
            SettingsSelection::UiFontEnglishFace => update_if_changed(
                &mut settings.ui_font_english_face,
                (!value.is_empty()).then(|| value.to_owned()),
            ),
            SettingsSelection::TerminalCursor => parse_terminal_cursor(value)
                .is_some_and(|value| update_if_changed(&mut settings.terminal_cursor_style, value)),
            SettingsSelection::TerminalScrollback => value
                .parse::<usize>()
                .ok()
                .filter(|lines| normalize_terminal_scrollback(*lines) == *lines)
                .is_some_and(|lines| {
                    update_if_changed(&mut settings.terminal_scrollback_lines, lines)
                }),
            #[cfg(target_os = "macos")]
            SettingsSelection::OptionAsMeta => OptionAsMeta::ALL
                .into_iter()
                .find(|pick| pick.key() == value)
                .is_some_and(|value| update_if_changed(&mut settings.option_as_meta, value)),
            SettingsSelection::QuitBehavior => runner_app::lifecycle::QuitBehavior::ALL
                .into_iter()
                .find(|pick| pick.key() == value)
                .is_some_and(|value| update_if_changed(&mut settings.quit_behavior, value)),
            SettingsSelection::FileIcons => crate::file_icons::IconSet::from_key(value)
                .is_some_and(|value| update_if_changed(&mut settings.file_icons, value)),
            SettingsSelection::FilesFont => update_if_changed(
                &mut settings.files_font_family,
                (!value.is_empty()).then(|| TerminalFontFamily::new(value)),
            ),
            SettingsSelection::UsageThreshold => value
                .parse::<u8>()
                .ok()
                .filter(|n| [50, 60, 70, 80, 90].contains(n))
                .is_some_and(|n| update_if_changed(&mut settings.notifications.usage.threshold, n)),
            SettingsSelection::MarkdownOpenAs => crate::app_settings::MarkdownOpenAs::parse(value)
                .is_some_and(|value| update_if_changed(&mut settings.markdown_open_as, value)),
        });
        if !changed {
            if matches!(selection, SettingsSelection::Language) {
                self.app_store.update(cx, |store, cx| store.sync_locale(cx));
            }
            return;
        }
        if matches!(
            selection,
            SettingsSelection::UiFontChineseFamily
                | SettingsSelection::UiFontChineseFace
                | SettingsSelection::UiFontEnglishFamily
                | SettingsSelection::UiFontEnglishFace
        ) {
            // Select callbacks run while the select entity is leased. Rebuilding
            // those selects here would re-enter them; the app-store observer
            // synchronizes all windows after this callback returns.
            cx.refresh_windows();
        }
        cx.notify();
    }

    fn sync_terminal_font_options(&self, cx: &mut Context<Self>) {
        let settings = self.settings(cx);
        let family = settings.terminal_font_family.clone();
        let options = terminal_font_options(&family, cx);
        let cjk_family = settings.terminal_cjk_font_family.clone();
        let cjk_options = terminal_cjk_font_options(cjk_family.as_deref(), cx);
        self.settings_page.terminal_font.update(cx, |select, cx| {
            select.set_value(family.family(), cx);
            select.set_options(options, cx);
        });
        self.settings_page
            .terminal_cjk_font
            .update(cx, |select, cx| {
                select.set_value(terminal_cjk_font_value(cjk_family.as_deref()), cx);
                select.set_options(cjk_options, cx);
            });
        self.sync_ui_font_options(cx);
        self.sync_files_font_options(cx);
    }

    fn sync_ui_font_options(&self, cx: &mut Context<Self>) {
        let settings = self.settings(cx);
        let catalog = crate::terminal::fonts::FontFamilyCache::loaded(cx)
            .and_then(|families| families.ui_catalog.as_ref());
        let ui_chinese_family = settings.ui_font_chinese_family.clone();
        let ui_chinese_face = settings.ui_font_chinese_face.clone();
        let ui_english_family = settings.ui_font_english_family.clone();
        let ui_english_face = settings.ui_font_english_face.clone();
        let ui_chinese_family_value = ui_chinese_family
            .as_deref()
            .unwrap_or(DEFAULT_CHINESE_FAMILY)
            .to_owned();
        let ui_english_family_value = ui_english_family
            .as_deref()
            .unwrap_or(DEFAULT_ENGLISH_FAMILY)
            .to_owned();
        let ui_chinese_family_options =
            chinese_family_options(ui_chinese_family.as_deref(), catalog);
        let ui_chinese_face_options = chinese_face_options(
            ui_chinese_face.as_deref(),
            &ui_chinese_family_value,
            catalog,
        );
        let ui_chinese_face_value = face_selector_value(
            ui_chinese_face.as_deref(),
            &ui_chinese_family_value,
            catalog,
        );
        let ui_english_face_value = face_selector_value(
            ui_english_face.as_deref(),
            &ui_english_family_value,
            catalog,
        );
        let ui_english_family_options =
            english_family_options(ui_english_family.as_deref(), catalog);
        let ui_english_face_options = english_face_options(
            ui_english_face.as_deref(),
            &ui_english_family_value,
            catalog,
        );
        self.settings_page
            .ui_font_chinese_family
            .update(cx, |select, cx| {
                select.set_value(ui_chinese_family_value.clone(), cx);
                select.set_options(ui_chinese_family_options, cx);
            });
        self.settings_page
            .ui_font_chinese_face
            .update(cx, |select, cx| {
                select.set_value(ui_chinese_face_value, cx);
                select.set_options(ui_chinese_face_options, cx);
            });
        self.settings_page
            .ui_font_english_family
            .update(cx, |select, cx| {
                select.set_value(ui_english_family_value.clone(), cx);
                select.set_options(ui_english_family_options, cx);
            });
        self.settings_page
            .ui_font_english_face
            .update(cx, |select, cx| {
                select.set_value(ui_english_face_value, cx);
                select.set_options(ui_english_face_options, cx);
            });
    }

    /// Sync interface-font controls changed by another window. Leave the size
    /// field alone while it has focus so an in-progress edit is not clobbered.
    pub(crate) fn sync_ui_font_controls(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.sync_ui_font_options(cx);
        let input = self.settings_page.ui_font_size_input.clone();
        let focused = input.read(cx).focus_handle().is_focused(window);
        if !focused {
            self.sync_ui_font_size_input(cx);
        }
    }

    fn sync_files_font_options(&self, cx: &mut Context<Self>) {
        let files = self.settings(cx).files_font_family.clone();
        let options = files_font_options(files.as_ref(), cx);
        self.settings_page.files_font.update(cx, |select, cx| {
            select.set_value(files_font_value(files.as_ref()), cx);
            select.set_options(options, cx);
        });
    }

    pub(crate) fn sync_file_link_editor_select(&self, cx: &mut Context<Self>) {
        let value = self.settings(cx).file_link_editor.key();
        let options = crate::surfaces::files::file_link_editor_options(cx);
        self.settings_page
            .file_link_editor
            .update(cx, |select, cx| {
                select.set_options(options, cx);
                if select.value() != value {
                    select.set_value(value, cx);
                }
            });
    }

    pub(super) fn set_file_link_open_in(
        &mut self,
        open_in: crate::app_settings::FileLinkOpenIn,
        cx: &mut Context<Self>,
    ) {
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.file_link_open_in, open_in)
        }) {
            cx.notify();
        }
    }

    /// Settings → Side panel's selects follow a change made in another
    /// window, as the General selects do.
    pub(crate) fn sync_side_panel_selects(&self, cx: &mut Context<Self>) {
        let settings = self.settings(cx);
        let (icons, markdown) = (settings.file_icons.key(), settings.markdown_open_as.key());
        let font = files_font_value(settings.files_font_family.as_ref());
        self.settings_page
            .file_icons
            .update(cx, |select, cx| select.set_value(icons, cx));
        self.settings_page
            .markdown_open_as
            .update(cx, |select, cx| select.set_value(markdown, cx));
        if self.settings_page.files_font.read(cx).value() != font {
            self.sync_files_font_options(cx);
        }
    }

    pub(crate) fn sync_terminal_scrollback_select(&self, cx: &mut Context<Self>) {
        let lines = self.settings(cx).terminal_scrollback_lines;
        self.settings_page
            .terminal_scrollback
            .update(cx, |select, cx| {
                select.set_options(terminal_scrollback_options(lines), cx);
                if select.value() != lines.to_string() {
                    select.set_value(lines.to_string(), cx);
                }
            });
    }

    pub(crate) fn set_theme_intent(&mut self, intent: ThemeIntent, cx: &mut Context<Self>) {
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.app_theme, intent)
        }) {
            cx.notify();
        }
    }

    pub(crate) fn set_light_theme(&mut self, theme: LightTheme, cx: &mut Context<Self>) {
        let changed = self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.light_app_theme, theme)
        });
        if self.route == AppRoute::Settings && self.settings_page.pane == SettingsPane::Appearance {
            if let Some(index) = theme::LightTheme::ALL
                .iter()
                .position(|choice| *choice == theme)
            {
                self.scroll_theme_gallery_card_into_view(false, index, cx);
            }
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn set_dark_theme(&mut self, theme: DarkTheme, cx: &mut Context<Self>) {
        let changed = self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.dark_app_theme, theme)
        });
        if self.route == AppRoute::Settings && self.settings_page.pane == SettingsPane::Appearance {
            if let Some(index) = theme::DarkTheme::ALL
                .iter()
                .position(|choice| *choice == theme)
            {
                self.scroll_theme_gallery_card_into_view(true, index, cx);
            }
        }
        if changed {
            cx.notify();
        }
    }

    pub(super) fn scroll_theme_gallery_card_into_view(
        &self,
        dark: bool,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let (scroll, pending, count) = if dark {
            (
                &self.settings_page.dark_theme_scroll,
                &self.settings_page.dark_theme_pending_scroll,
                theme::DarkTheme::ALL.len(),
            )
        } else {
            (
                &self.settings_page.light_theme_scroll,
                &self.settings_page.light_theme_pending_scroll,
                theme::LightTheme::ALL.len(),
            )
        };
        if scroll.bounds().size.width <= px(0.) {
            pending.set(Some(index));
            return;
        }
        let zoom = self.settings(cx).app_zoom;
        if appearance::scroll_theme_card_into_view(scroll, index, count, zoom) {
            cx.notify();
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn set_ui_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        self.apply_ui_font_size(size, cx);
        self.sync_ui_font_size_input(cx);
    }

    fn apply_ui_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let size = normalize_size(size);
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.ui_font_size, size)
        }) {
            cx.refresh_windows();
            cx.notify();
        }
    }

    /// Apply the number typed into the size field. The field's text is read and
    /// normalized after its key/focus handler returns, so Enter never mutates
    /// the field while it is still leased.
    pub(super) fn commit_ui_font_size_input(&mut self, cx: &mut Context<Self>) {
        let root = cx.entity();
        cx.defer(move |cx| {
            root.update(cx, |this, cx| {
                let input = this.settings_page.ui_font_size_input.clone();
                let text = input.read(cx).text().trim().to_owned();
                if text != this.settings_page.ui_font_size_synced {
                    if let Ok(size) = text.parse::<f32>() {
                        this.apply_ui_font_size(size, cx);
                    }
                }
                this.sync_ui_font_size_input(cx);
            });
        });
    }

    fn sync_ui_font_size_input(&mut self, cx: &mut Context<Self>) {
        let text = format!("{:.1}", self.settings(cx).ui_font_size);
        self.settings_page.ui_font_size_synced = text.clone();
        self.settings_page
            .ui_font_size_input
            .update(cx, |input, cx| {
                if input.text() != text {
                    input.reset(text, cx);
                }
            });
    }

    #[cfg(target_os = "macos")]
    pub(super) fn set_ui_font_smoothing(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.ui_font_smoothing, enabled)
        }) {
            cx.refresh_windows();
            cx.notify();
        }
    }

    pub(super) fn reset_ui_fonts(&mut self, cx: &mut Context<Self>) {
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.ui_font_chinese_family, None)
                | update_if_changed(&mut settings.ui_font_chinese_face, None)
                | update_if_changed(&mut settings.ui_font_english_family, None)
                | update_if_changed(&mut settings.ui_font_english_face, None)
                | update_if_changed(&mut settings.ui_font_size, crate::ui_fonts::DEFAULT_SIZE)
                | update_if_changed(&mut settings.ui_font_smoothing, true)
        }) {
            self.sync_terminal_font_options(cx);
            self.sync_ui_font_size_input(cx);
            cx.refresh_windows();
            cx.notify();
        }
    }

    pub(crate) fn set_terminal_font_size(&mut self, size: u16, cx: &mut Context<Self>) {
        let size = size.clamp(TERMINAL_FONT_SIZE_MIN, TERMINAL_FONT_SIZE_MAX);
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.terminal_font_size, size)
        }) {
            cx.notify();
        }
    }

    fn set_terminal_line_height(&mut self, line_height: f32, cx: &mut Context<Self>) {
        let line_height = normalize_terminal_line_height(
            line_height.clamp(TERMINAL_LINE_HEIGHT_MIN, TERMINAL_LINE_HEIGHT_MAX),
        );
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.terminal_line_height, line_height)
        }) {
            cx.notify();
        }
    }

    fn set_terminal_cursor_blink(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.terminal_cursor_blink, enabled)
        }) {
            cx.notify();
        }
    }

    fn set_terminal_copy_on_select(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.terminal_copy_on_select, enabled)
        }) {
            cx.notify();
        }
    }

    fn set_resume_on_launch(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.resume_on_launch, enabled)
        }) {
            cx.notify();
        }
    }

    pub(crate) fn set_runner_skill_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.runner_skill_enabled, enabled)
        }) {
            return;
        }
        self.app_store.update(cx, |store, store_cx| {
            store.schedule_skill_defaults_reconcile(store_cx);
        });
        cx.notify();
    }

    pub(crate) fn install_runner_command(&mut self, cx: &mut Context<Self>) {
        self.run_runner_command_action(CommandInstallActivity::Install, cx);
    }

    pub(crate) fn uninstall_runner_command(&mut self, cx: &mut Context<Self>) {
        self.run_runner_command_action(CommandInstallActivity::Uninstall, cx);
    }

    fn run_runner_command_action(
        &mut self,
        activity: CommandInstallActivity,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() && self.route != AppRoute::Settings {
            return;
        }
        if self.settings_page.command_install_activity.is_some() {
            return;
        }
        let (action_ctx, fallback_target) = {
            let store = self.app_store.read(cx);
            if store.home_dir.is_none() || store.command_install_integration().is_none() {
                return;
            }
            let target = if activity == CommandInstallActivity::Uninstall {
                store
                    .runner_command_status()
                    .and_then(|status| status.path.clone())
            } else {
                store.command_action_target().cloned()
            }
            .unwrap_or_else(|| {
                runner_core::protocol::agent_skill::sidecar_path(&store.app_data_dir)
            });
            (store.command_action_context(), target)
        };
        self.update_app_settings(cx, true, crate::app_store::mark_command_install_initialized);
        self.settings_page.command_install_activity = Some(activity);
        self.settings_page.command_install_error = None;
        let action = match activity {
            CommandInstallActivity::Install => crate::app_store::UserCommandAction::Install,
            CommandInstallActivity::Uninstall => crate::app_store::UserCommandAction::Uninstall,
        };
        let task = cx.background_spawn(async move {
            crate::app_store::run_user_command_action_serialized(&action_ctx, action)
        });
        self.settings_page.command_install_task = Some(cx.spawn(async move |weak, cx| {
            let outcome = task.await;
            let _ = weak.update(cx, |this, cx| {
                this.settings_page.command_install_activity = None;
                this.settings_page.command_install_task = None;
                if let Some((result, snapshot)) = outcome {
                    this.app_store.update(cx, |store, store_cx| {
                        if store.apply_command_default(snapshot, store_cx) {
                            store_cx.notify();
                        }
                    });
                    match result {
                        Ok(CommandActionOutcome::Cancelled) => {}
                        Ok(_) => this.settings_page.command_install_error = None,
                        Err(error) => {
                            this.settings_page.command_install_error =
                                Some((activity, fallback_target, error.to_string()));
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn apply_terminal_settings(&self, cx: &mut Context<Self>) {
        self.sync_terminal_font_options(cx);
        self.apply_terminal_palette(cx);
        for chat in self.attached.values() {
            app_settings::configure_terminal(&chat.terminal, self.settings(cx));
        }
        self.remote_client.configure_remote_terminals(cx);
    }

    fn browse_settings_working_dir(&mut self, cx: &mut Context<Self>) {
        let input = self.settings_page.default_working_dir.clone();
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::i18n::text("ui.pick_a_working_directory").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = selected.await.ok().and_then(|result| result.ok()).flatten();
            let _ = weak.update(cx, |this, cx| {
                if this.settings_page.default_working_dir != input {
                    return;
                }
                if let Some(path) = result.and_then(|paths| paths.into_iter().next()) {
                    input.update(cx, |input, input_cx| {
                        input.reset(path.to_string_lossy().into_owned(), input_cx)
                    });
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_claude_accounts(&self, cx: &mut Context<Self>) {
        if let Some(agents) = &self.settings_page.agents {
            agents.update(cx, |agents, cx| {
                agents.open_runtime(runner_core::protocol::Runtime::ClaudeCode, cx)
            });
        }
    }

    pub(crate) fn refresh_agents_tasks(
        &self,
        tasks: &[runner_core::protocol::RuntimeUpdateTask],
        cx: &mut Context<Self>,
    ) {
        if let Some(agents) = &self.settings_page.agents {
            agents.update(cx, |agents, cx| {
                agents.tasks = tasks.to_vec();
                cx.notify();
            });
        }
    }

    pub(crate) fn refresh_agents_pane_with(
        &self,
        status: Result<runner_core::protocol::RuntimeStatusResponse, String>,
        catalog: Result<Vec<runner_core::protocol::runtime::RuntimeCatalogEntry>, String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(agents) = self.settings_page.agents.clone() {
            agents.update(cx, |pane, pane_cx| {
                pane.refresh_with(status, catalog, pane_cx);
            });
        }
    }

    /// Keeps the Update guard's running-session count live while the
    /// Agents pane is on screen.
    pub(crate) fn refresh_agents_live_sessions(&self, cx: &mut Context<Self>) {
        if self.route != AppRoute::Settings || self.settings_page.pane != SettingsPane::Agents {
            return;
        }
        if let Some(agents) = self.settings_page.agents.clone() {
            agents.update(cx, |pane, pane_cx| pane.refresh_live_sessions(pane_cx));
        }
    }

    pub(crate) fn settings_confirm_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.route != AppRoute::Settings {
            return None;
        }
        if self.remote_overlay_open() {
            return Some(self.remote_confirm_overlay(cx));
        }
        if self.settings_page.pane == SettingsPane::Agents {
            return self
                .settings_page
                .agents
                .as_ref()
                .map(|agents| agents.read(cx).accounts_overlay(cx));
        }
        if self.settings_page.pane == SettingsPane::Appearance
            && self.settings_page.appearance_confirm.is_open()
        {
            let confirm_root = cx.entity();
            let cancel_root = confirm_root.clone();
            return Some(
                ConfirmDialog::new(
                    crate::i18n::text("appearance.reset_interface_fonts_title"),
                    crate::i18n::text("appearance.reset_interface_fonts_body"),
                    crate::i18n::text("appearance.reset_interface_fonts"),
                    crate::i18n::text("appearance.restoring"),
                    false,
                    Rc::new(move |_, cx| {
                        confirm_root.update(cx, |this, cx| {
                            this.settings_page.appearance_confirm.submit();
                            this.reset_ui_fonts(cx);
                            this.settings_page.appearance_confirm.finish();
                            cx.notify();
                        });
                    }),
                    Rc::new(move |_, cx| {
                        cancel_root.update(cx, |this, cx| {
                            this.settings_page.appearance_confirm.cancel();
                            cx.notify();
                        });
                    }),
                )
                .icon("rotate-ccw.svg")
                .variant(ButtonVariant::Primary)
                .into_any_element(),
            );
        }
        self.settings_page
            .archived
            .as_ref()
            .map(|archived| archived.read(cx).confirm_overlay().into_any_element())
    }

    fn settings_is_composing(&self, cx: &gpui::App) -> bool {
        self.settings_page.search.read(cx).is_composing()
            || self.settings_page.shortcut_search.read(cx).is_composing()
            || self
                .settings_page
                .default_working_dir
                .read(cx)
                .is_composing()
            || self
                .settings_page
                .agents
                .as_ref()
                .is_some_and(|agents| agents.read(cx).is_composing(cx))
    }

    fn settings_escape_blocked(&self, cx: &gpui::App) -> bool {
        self.quit_dialog.is_some()
            || self.agent_update.is_some()
            || self.usage.open
            || self.update_popover.open
            || self.remote_client.ui.picker_open
            || self.remote_client.ui.pair.is_some()
            || self.remote_overlay_open()
            || self.settings_is_composing(cx)
            || (self.settings_page.pane == SettingsPane::Agents
                && self
                    .settings_page
                    .agents
                    .as_ref()
                    .is_some_and(|agents| agents.read(cx).detail_or_confirmation_open(cx)))
            || (self.settings_page.pane == SettingsPane::Archived
                && self
                    .settings_page
                    .archived
                    .as_ref()
                    .is_some_and(|archived| archived.read(cx).confirm_open()))
            || (self.settings_page.pane == SettingsPane::Appearance
                && self.settings_page.appearance_confirm.is_open())
    }

    fn settings_search_blocked(&self, cx: &gpui::App) -> bool {
        self.shortcut_recording_active()
            || self.settings_escape_blocked(cx)
            || self.agent_tasks.list_open()
            || (self.settings_page.pane == SettingsPane::Archived
                && self
                    .settings_page
                    .archived
                    .as_ref()
                    .is_some_and(|archived| archived.read(cx).is_composing(cx)))
            || self.settings_page.has_open_popup(cx)
    }

    fn settings_search_target(&self, cx: &gpui::App) -> (Entity<TextField>, bool) {
        match self.settings_page.pane {
            SettingsPane::Shortcuts => (self.settings_page.shortcut_search.clone(), true),
            SettingsPane::Archived => self
                .settings_page
                .archived
                .as_ref()
                .map(|pane| (pane.read(cx).search_field(), true))
                .unwrap_or_else(|| (self.settings_page.search.clone(), false)),
            SettingsPane::Agents => self
                .settings_page
                .agents
                .as_ref()
                .and_then(|pane| pane.read(cx).visible_search_field(cx))
                .map(|field| (field, true))
                .unwrap_or_else(|| (self.settings_page.search.clone(), false)),
            _ => (self.settings_page.search.clone(), false),
        }
    }

    pub(crate) fn focus_settings_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.route != AppRoute::Settings || self.settings_search_blocked(cx) {
            return false;
        }
        let (field, in_content_pane) = self.settings_search_target(cx);
        field.update(cx, |field, field_cx| {
            field.select_all(field_cx);
            field.focus_handle().focus(window, field_cx);
        });
        if in_content_pane {
            self.reset_settings_scroll(cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn handle_settings_escape(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route != AppRoute::Settings || event.keystroke.key != "escape" {
            return;
        }
        if self.settings_page.pane == SettingsPane::Sidebar
            && self.settings_page.sidebar.close_status_menu()
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let modifiers = event.keystroke.modifiers;
        if modifiers.platform
            || modifiers.control
            || modifiers.alt
            || modifiers.function
            || modifiers.shift
        {
            return;
        }
        if self.shortcut_recording_active() {
            cx.stop_propagation();
            self.finish_shortcut_recording(window, cx);
            return;
        }
        if self.settings_escape_blocked(cx) {
            return;
        }
        cx.stop_propagation();
        self.leave_settings(window, cx);
    }

    #[cfg(test)]
    pub(crate) fn agents_pane_for_test(&self) -> Option<Entity<settings::agents::AgentsPane>> {
        self.settings_page.agents.clone()
    }
}

fn update_if_changed<T: PartialEq>(target: &mut T, value: T) -> bool {
    if *target == value {
        return false;
    }
    *target = value;
    true
}

#[cfg(test)]
mod tests;

#[cfg(all(test, debug_assertions))]
mod localization_tests;
