use std::collections::BTreeMap;

use gpui::{App, KeyBinding, Keystroke};
use serde::{Deserialize, Deserializer, Serialize};

#[cfg(windows)]
use crate::CopyKeepSelection;
#[cfg(target_os = "macos")]
use crate::{Hide, HideOthers, Minimize, Quit, QuitAndStopSessions};

use crate::{CloseFileTab, FindInFile, NextFileTab, PreviousFileTab};
use crate::{
    CloseTab, CloseWindow, CommandPalette, ConfirmStartChat, Copy, FindInSettings, FindInTerminal,
    FocusNextPane, FocusPreviousPane, MissionTabNext, MissionTabPrevious, NavigateNextPage,
    NavigatePreviousPage, NewMission, NewTab, NewTerminal, NewWindow, OpenCommands, OpenSettings,
    Paste, PinTab, ReconnectComputer, ResumeFocusedSession, ReturnToThisComputer, SearchFiles,
    SelectTab1, SelectTab2, SelectTab3, SelectTab4, SelectTab5, SelectTab6, SelectTab7, SelectTab8,
    SelectTab9, ShowChanges, ShowFiles, ShowSessions, SplitPaneDown, SplitPaneRight,
    StopFocusedSession, SwitchComputer, SwitchSidebarView, ToggleFullscreen, ToggleMaximizePane,
    ToggleRightSidebar, ToggleSessionInfo, ToggleSidebar, ToggleTerminalDrawer, ZoomIn, ZoomOut,
    ZoomReset,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum KeymapScope {
    Global,
    ChatSplit,
    Mission,
    Terminal,
}

impl KeymapScope {
    fn overlaps(self, other: Self) -> bool {
        self == other || self == Self::Global || other == Self::Global
    }

    fn context(self) -> Option<&'static str> {
        match self {
            Self::Global => None,
            Self::ChatSplit => Some("ChatSplit"),
            Self::Mission => Some("Mission"),
            Self::Terminal => Some("Terminal"),
        }
    }
}

/// Whether Runner's shortcuts or a focused terminal get bare Ctrl chords.
/// Only Windows and Linux offer the choice; macOS shortcuts use ⌘.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum TerminalCtrlKeys {
    TerminalFirst,
    #[default]
    #[serde(other)]
    RunnerFirst,
}

#[cfg(any(windows, target_os = "linux"))]
impl TerminalCtrlKeys {
    pub(crate) const ALL: [Self; 2] = [Self::RunnerFirst, Self::TerminalFirst];

    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::RunnerFirst => "keymap.terminal-ctrl-keys.runner-first",
            Self::TerminalFirst => "keymap.terminal-ctrl-keys.terminal-first",
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeyCombo {
    pub(crate) meta: bool,
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
    pub(crate) code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) label: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) shift_optional: bool,
}

const fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct KeymapEntry {
    pub(crate) id: &'static str,
    pub(crate) title_key: &'static str,
    pub(crate) description_key: &'static str,
    pub(crate) scope: KeymapScope,
    pub(crate) default: Option<KeyCombo>,
    pub(crate) fixed: bool,
}

impl KeymapEntry {
    pub(crate) fn title(&self) -> &'static str {
        runner_app::i18n::text(self.title_key)
    }
    pub(crate) fn description(&self) -> &'static str {
        runner_app::i18n::text(self.description_key).trim()
    }
}

fn key_combo(
    code: &str,
    meta: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    label: Option<&str>,
    shift_optional: bool,
) -> KeyCombo {
    KeyCombo {
        meta,
        ctrl,
        alt,
        shift,
        code: code.to_owned(),
        label: label.map(str::to_owned),
        shift_optional,
    }
}

pub(crate) fn platform_default(macos: &str) -> String {
    #[cfg(any(windows, target_os = "linux"))]
    {
        windows_default(macos)
    }
    #[cfg(target_os = "macos")]
    {
        macos.to_owned()
    }
}

#[cfg(any(windows, target_os = "linux", test))]
fn windows_default(macos: &str) -> String {
    match macos {
        "ctrl-cmd-f" => "f11".into(),
        // Ctrl+F still reaches the shell.
        "cmd-f" => "ctrl-shift-f".into(),
        "cmd-w" => "ctrl-shift-w".into(),
        "cmd-t" => "ctrl-shift-t".into(),
        // Ctrl+D, Ctrl+K, Ctrl+I (Tab) and Ctrl+S are terminal editing keys.
        "cmd-d" => "ctrl-shift-d".into(),
        "shift-cmd-d" => "alt-shift-d".into(),
        "cmd-i" => "ctrl-shift-i".into(),
        "cmd-k" => "ctrl-shift-k".into(),
        "cmd-s" => "ctrl-b".into(),
        "shift-cmd-w" => "alt-f4".into(),
        _ => macos.replace("cmd-", "ctrl-"),
    }
}

pub(crate) const fn host_os() -> gpui::OperatingSystem {
    #[cfg(target_os = "macos")]
    {
        gpui::OperatingSystem::Mac
    }
    #[cfg(windows)]
    {
        gpui::OperatingSystem::Windows
    }
    #[cfg(target_os = "linux")]
    {
        gpui::OperatingSystem::Linux
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        gpui::OperatingSystem::Unknown
    }
}

pub(crate) fn load_binding<A: gpui::Action>(
    keystrokes: &str,
    action: A,
    context: Option<&str>,
    cx: &App,
) -> KeyBinding {
    let context_predicate = context.map(|context| {
        gpui::KeyBindingContextPredicate::parse(context)
            .unwrap()
            .into()
    });
    KeyBinding::load(
        keystrokes,
        Box::new(action),
        context_predicate,
        false,
        None,
        cx,
    )
    .expect("valid keybinding")
}

fn default_combo(macos: &str, label: Option<&str>, shift_optional: bool) -> KeyCombo {
    let keystroke = Keystroke::parse_with_os(&platform_default(macos), host_os())
        .expect("valid default binding");
    let (code, implied_shift) = code_from_gpui_key(&keystroke.key).expect("valid default key");
    key_combo(
        &code,
        keystroke.modifiers.platform,
        keystroke.modifiers.control,
        keystroke.modifiers.alt,
        keystroke.modifiers.shift || implied_shift,
        label,
        shift_optional,
    )
}

pub(crate) fn fixed_shortcut(binding: &str) -> String {
    format_combo(&default_combo(binding, None, false))
}

pub(crate) fn shortcut_hint(id: &str, overrides: &KeymapOverrides) -> Option<String> {
    effective_binding(id, overrides).map(|combo| format_combo(&combo))
}

pub(crate) fn entries() -> &'static [KeymapEntry] {
    static KEYMAP: std::sync::OnceLock<Vec<KeymapEntry>> = std::sync::OnceLock::new();
    KEYMAP.get_or_init(|| {
        vec![
            KeymapEntry {
                id: "new-window",
                title_key: "keymap.new-window.title",
                description_key: "keymap.new-window.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-n", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "new-chat",
                title_key: "keymap.new-chat.title",
                description_key: "keymap.new-chat.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-n", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "new-terminal",
                title_key: "keymap.new-terminal.title",
                description_key: "keymap.new-terminal.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-t", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "new-mission",
                title_key: "keymap.new-mission.title",
                description_key: "keymap.new-mission.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-m", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "command-palette",
                title_key: "keymap.command-palette.title",
                description_key: "keymap.command-palette.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-k", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "commands",
                title_key: "keymap.commands.title",
                description_key: "keymap.commands.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-p", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "toggle-session-info",
                title_key: "keymap.toggle-session-info.title",
                description_key: "keymap.toggle-session-info.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-i", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "toggle-sidebar",
                title_key: "keymap.toggle-sidebar.title",
                description_key: "keymap.toggle-sidebar.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-s", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "switch-sidebar-view",
                title_key: "keymap.switch-sidebar-view.title",
                description_key: "keymap.switch-sidebar-view.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-.", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "toggle-terminal-drawer",
                title_key: "keymap.toggle-terminal-drawer.title",
                description_key: "keymap.toggle-terminal-drawer.description",
                scope: KeymapScope::Mission,
                default: Some(default_combo("alt-f12", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "find-in-terminal",
                title_key: "keymap.find-in-terminal.title",
                description_key: "keymap.find-in-terminal.description",
                scope: KeymapScope::Terminal,
                default: Some(default_combo("cmd-f", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "open-settings",
                title_key: "keymap.open-settings.title",
                description_key: "keymap.open-settings.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-,", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "page-previous",
                title_key: "keymap.page-previous.title",
                description_key: "keymap.page-previous.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-[", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "page-next",
                title_key: "keymap.page-next.title",
                description_key: "keymap.page-next.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-]", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "zoom-in",
                title_key: "keymap.zoom-in.title",
                description_key: "keymap.zoom-in.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-=", Some("+"), true)),
                fixed: false,
            },
            KeymapEntry {
                id: "zoom-out",
                title_key: "keymap.zoom-out.title",
                description_key: "keymap.zoom-out.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd--", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "zoom-reset",
                title_key: "keymap.zoom-reset.title",
                description_key: "keymap.zoom-reset.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-0", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "select-tab-1",
                title_key: "keymap.select-tab-1.title",
                description_key: "keymap.select-tab-1.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-1", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "select-tab-2",
                title_key: "keymap.select-tab-2.title",
                description_key: "keymap.select-tab-2.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-2", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "select-tab-3",
                title_key: "keymap.select-tab-3.title",
                description_key: "keymap.select-tab-3.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-3", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "select-tab-4",
                title_key: "keymap.select-tab-4.title",
                description_key: "keymap.select-tab-4.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-4", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "select-tab-5",
                title_key: "keymap.select-tab-5.title",
                description_key: "keymap.select-tab-5.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-5", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "select-tab-6",
                title_key: "keymap.select-tab-6.title",
                description_key: "keymap.select-tab-6.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-6", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "select-tab-7",
                title_key: "keymap.select-tab-7.title",
                description_key: "keymap.select-tab-7.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-7", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "select-tab-8",
                title_key: "keymap.select-tab-8.title",
                description_key: "keymap.select-tab-8.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-8", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "select-tab-9",
                title_key: "keymap.select-tab-9.title",
                description_key: "keymap.select-tab-9.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-9", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "pin-tab",
                title_key: "keymap.pin-tab.title",
                description_key: "keymap.pin-tab.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("alt-cmd-p", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "pane-previous",
                title_key: "keymap.pane-previous.title",
                description_key: "keymap.pane-previous.description",
                scope: KeymapScope::ChatSplit,
                default: Some(default_combo("cmd-[", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "pane-next",
                title_key: "keymap.pane-next.title",
                description_key: "keymap.pane-next.description",
                scope: KeymapScope::ChatSplit,
                default: Some(default_combo("cmd-]", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "split-pane-right",
                title_key: "keymap.split-pane-right.title",
                description_key: "keymap.split-pane-right.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-d", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "split-pane-down",
                title_key: "keymap.split-pane-down.title",
                description_key: "keymap.split-pane-down.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-d", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "toggle-maximize-pane",
                title_key: "keymap.toggle-maximize-pane.title",
                description_key: "keymap.toggle-maximize-pane.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-enter", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "close-pane",
                title_key: "keymap.close-pane.title",
                description_key: "keymap.close-pane.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-w", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "system-close-window",
                title_key: "keymap.system-close-window.title",
                description_key: "keymap.system-close-window.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-w", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "stop-session",
                title_key: "keymap.stop-session.title",
                description_key: "keymap.stop-session.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-x", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "resume-session",
                title_key: "keymap.resume-session.title",
                description_key: "keymap.resume-session.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-r", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "toggle-right-sidebar",
                title_key: "keymap.toggle-right-sidebar.title",
                description_key: "keymap.toggle-right-sidebar.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-/", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "show-files",
                title_key: "keymap.show-files.title",
                description_key: "keymap.show-files.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-e", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "show-changes",
                title_key: "keymap.show-changes.title",
                description_key: "keymap.show-changes.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-g", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "show-sessions",
                title_key: "keymap.show-sessions.title",
                description_key: "keymap.show-sessions.description",
                scope: KeymapScope::Mission,
                default: Some(default_combo("shift-cmd-s", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "search-files",
                title_key: "keymap.search-files.title",
                description_key: "keymap.search-files.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-o", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "mission-tab-previous",
                title_key: "keymap.mission-tab-previous.title",
                description_key: "keymap.mission-tab-previous.description",
                scope: KeymapScope::Mission,
                default: Some(default_combo("cmd-[", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "mission-tab-next",
                title_key: "keymap.mission-tab-next.title",
                description_key: "keymap.mission-tab-next.description",
                scope: KeymapScope::Mission,
                default: Some(default_combo("cmd-]", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "switch-computer",
                title_key: "keymap.switch-computer.title",
                description_key: if cfg!(any(windows, target_os = "linux")) {
                    "keymap.switch-computer.description-win"
                } else {
                    "keymap.switch-computer.description"
                },
                scope: KeymapScope::Global,
                default: Some(default_combo("shift-cmd-h", None, false)),
                fixed: false,
            },
            KeymapEntry {
                id: "return-to-this-computer",
                title_key: "keymap.return-to-this-computer.title",
                description_key: "keymap.return-to-this-computer.description",
                scope: KeymapScope::Global,
                default: None,
                fixed: false,
            },
            KeymapEntry {
                id: "reconnect-computer",
                title_key: "keymap.reconnect-computer.title",
                description_key: "keymap.reconnect-computer.description",
                scope: KeymapScope::Global,
                default: None,
                fixed: false,
            },
        ]
    })
}

pub(crate) fn entry(id: &str) -> Option<&'static KeymapEntry> {
    entries().iter().find(|entry| entry.id == id)
}

pub(crate) fn is_tab_selection_entry(entry: &KeymapEntry) -> bool {
    entry.id.starts_with("select-tab-")
}

pub(crate) fn tab_selection_entries() -> impl Iterator<Item = &'static KeymapEntry> {
    entries()
        .iter()
        .filter(|entry| is_tab_selection_entry(entry))
}

fn reserved_entries() -> &'static [KeymapEntry] {
    static RESERVED: std::sync::OnceLock<Vec<KeymapEntry>> = std::sync::OnceLock::new();
    RESERVED.get_or_init(|| {
        vec![
            #[cfg(target_os = "macos")]
            KeymapEntry {
                id: "system-quit",
                title_key: "keymap.system-quit.title",
                description_key: "keymap.system-quit.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-q", None, false)),
                fixed: true,
            },
            #[cfg(target_os = "macos")]
            KeymapEntry {
                id: "system-quit-stop",
                title_key: "keymap.system-quit-stop.title",
                description_key: "keymap.system-quit-stop.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("alt-cmd-q", None, false)),
                fixed: true,
            },
            #[cfg(target_os = "macos")]
            KeymapEntry {
                id: "system-hide",
                title_key: "keymap.system-hide.title",
                description_key: "keymap.system-hide.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-h", None, false)),
                fixed: true,
            },
            #[cfg(target_os = "macos")]
            KeymapEntry {
                id: "system-hide-others",
                title_key: "keymap.system-hide-others.title",
                description_key: "keymap.system-hide-others.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("alt-cmd-h", None, false)),
                fixed: true,
            },
            // Ctrl+M is Return in a terminal, so only macOS binds Minimize.
            #[cfg(target_os = "macos")]
            KeymapEntry {
                id: "system-minimize",
                title_key: "keymap.system-minimize.title",
                description_key: "keymap.system-minimize.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-m", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "system-toggle-fullscreen",
                title_key: "keymap.system-toggle-fullscreen.title",
                description_key: "keymap.system-toggle-fullscreen.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("ctrl-cmd-f", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "copy",
                title_key: "keymap.copy.title",
                description_key: if cfg!(any(windows, target_os = "linux")) {
                    "keymap.copy.description-ctrl"
                } else {
                    "keymap.copy.description"
                },
                scope: KeymapScope::Terminal,
                default: Some(default_combo("cmd-c", None, false)),
                fixed: true,
            },
            KeymapEntry {
                id: "system-paste",
                title_key: "keymap.system-paste.title",
                description_key: "keymap.system-paste.description",
                scope: KeymapScope::Global,
                default: Some(default_combo("cmd-v", None, false)),
                fixed: true,
            },
        ]
    })
}

/// System-owned keys the shortcuts page lists without letting them change.
pub(crate) fn display_only_entries() -> impl Iterator<Item = &'static KeymapEntry> {
    ["copy", "system-paste", "system-toggle-fullscreen"]
        .into_iter()
        .filter_map(|id| reserved_entries().iter().find(|entry| entry.id == id))
}

pub(crate) type KeymapOverrides = BTreeMap<String, Option<KeyCombo>>;

pub(crate) fn deserialize_overrides<'de, D>(deserializer: D) -> Result<KeymapOverrides, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let values = value
        .as_object()
        .map(|values| {
            values
                .iter()
                .map(|(id, value)| (id.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default();
    Ok(normalize_override_values(values))
}

fn normalize_override_values(values: BTreeMap<String, serde_json::Value>) -> KeymapOverrides {
    values
        .into_iter()
        .filter_map(|(id, value)| {
            entry(&id)?;
            if value.is_null() {
                return Some((id, None));
            }
            let combo = serde_json::from_value(value).ok()?;
            combo_has_bindable_code(&combo).then_some((id, Some(combo)))
        })
        .collect()
}

pub(crate) fn normalize_overrides(overrides: &mut KeymapOverrides) {
    overrides.retain(|id, combo| {
        entry(id).is_some() && combo.as_ref().is_none_or(combo_has_bindable_code)
    });
}

pub(crate) fn effective_binding(id: &str, overrides: &KeymapOverrides) -> Option<KeyCombo> {
    let entry = entry(id)?;
    if is_tab_selection_entry(entry) {
        return (!tab_selection_unbound(overrides))
            .then(|| entry.default.clone())
            .flatten();
    }
    match overrides.get(id) {
        Some(None) => None,
        Some(Some(combo)) if !entry.fixed => Some(combo.clone()),
        _ => entry
            .default
            .as_ref()
            .filter(|default| !default_yields_to_override(entry, default, overrides))
            .cloned(),
    }
}

/// A default shortcut yields to an explicit saved override in an overlapping
/// scope so newly added or moved defaults never hijack a user's saved binding.
fn default_yields_to_override(
    target: &KeymapEntry,
    default: &KeyCombo,
    overrides: &KeymapOverrides,
) -> bool {
    if target.fixed {
        return false;
    }
    entries().iter().any(|other| {
        other.id != target.id
            && !other.fixed
            && other.scope.overlaps(target.scope)
            && overrides
                .get(other.id)
                .and_then(|binding| binding.as_ref())
                .is_some_and(|binding| combos_collide(binding, default))
    })
}

/// The nine tab keys are turned off and on together, so a single digit
/// unbound before they became fixed is ignored like any other per-digit
/// override.
pub(crate) fn tab_selection_unbound(overrides: &KeymapOverrides) -> bool {
    tab_selection_entries().all(|entry| overrides.get(entry.id) == Some(&None))
}

pub(crate) fn is_overridden(id: &str, overrides: &KeymapOverrides) -> bool {
    let Some(entry) = entry(id) else {
        return false;
    };
    if is_tab_selection_entry(entry) {
        return tab_selection_unbound(overrides);
    }
    match overrides.get(id) {
        None => false,
        Some(None) => entry.default.is_some(),
        Some(Some(_)) => !entry.fixed,
    }
}

fn combos_collide(left: &KeyCombo, right: &KeyCombo) -> bool {
    left.code == right.code
        && left.meta == right.meta
        && left.ctrl == right.ctrl
        && left.alt == right.alt
        && (left.shift_optional || right.shift_optional || left.shift == right.shift)
}

pub(crate) fn find_conflict(
    candidate: &KeyCombo,
    for_id: &str,
    overrides: &KeymapOverrides,
) -> Option<&'static KeymapEntry> {
    let target = entry(for_id)?;
    entries()
        .iter()
        .find(|other| {
            // A fixed key stays reserved while it is turned off, so turning
            // it off never frees it for another shortcut.
            let binding = if other.fixed {
                other.default.clone()
            } else {
                effective_binding(other.id, overrides)
            };
            other.id != for_id
                && other.scope.overlaps(target.scope)
                && binding.is_some_and(|binding| combos_collide(&binding, candidate))
        })
        .or_else(|| {
            reserved_entries().iter().find(|other| {
                other
                    .default
                    .as_ref()
                    .is_some_and(|default| combos_collide(default, candidate))
            })
        })
}

pub(crate) fn clear_override(
    id: &str,
    overrides: &mut KeymapOverrides,
) -> Result<bool, &'static KeymapEntry> {
    if !overrides.contains_key(id) {
        return Ok(false);
    }
    let Some(entry) = entry(id) else {
        return Ok(false);
    };
    if let Some(default) = entry.default.as_ref() {
        if let Some(conflict) = find_conflict(default, id, overrides) {
            return Err(conflict);
        }
    }
    overrides.remove(id);
    Ok(true)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct KeyEventLike {
    pub(crate) meta: bool,
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
    pub(crate) code: String,
    pub(crate) key: String,
}

#[cfg(test)]
fn combo_matches_event(combo: &KeyCombo, event: &KeyEventLike) -> bool {
    event.code == combo.code
        && event.meta == combo.meta
        && event.ctrl == combo.ctrl
        && event.alt == combo.alt
        && (combo.shift_optional || event.shift == combo.shift)
}

pub(crate) fn combo_from_event(event: &KeyEventLike) -> Option<KeyCombo> {
    if event.code.is_empty()
        || event.code.starts_with("Meta")
        || event.code.starts_with("Control")
        || event.code.starts_with("Alt")
        || event.code.starts_with("Shift")
    {
        return None;
    }
    let has_real_modifier = event.meta || event.ctrl || event.alt;
    let function_key = event
        .code
        .strip_prefix('F')
        .is_some_and(|digits| (1..=2).contains(&digits.len()) && digits.parse::<u8>().is_ok());
    if !has_real_modifier && !function_key {
        return None;
    }
    let printable =
        (event.key.chars().count() == 1 && event.key != " ").then(|| event.key.to_uppercase());
    let default = default_key_label(&event.code);
    Some(KeyCombo {
        meta: event.meta,
        ctrl: event.ctrl,
        alt: event.alt,
        shift: event.shift,
        code: event.code.clone(),
        label: printable.filter(|label| label != &default),
        shift_optional: false,
    })
}

pub(crate) fn combo_from_keystroke(keystroke: &Keystroke) -> Option<KeyCombo> {
    let (code, implied_shift) = code_from_gpui_key(&keystroke.key)?;
    combo_from_event(&KeyEventLike {
        meta: keystroke.modifiers.platform,
        ctrl: keystroke.modifiers.control,
        alt: keystroke.modifiers.alt,
        shift: keystroke.modifiers.shift || implied_shift,
        code,
        key: keystroke.key.clone(),
    })
}

fn code_from_gpui_key(key: &str) -> Option<(String, bool)> {
    if key.len() == 1 {
        let character = key.chars().next()?;
        if character.is_ascii_alphabetic() {
            return Some((format!("Key{}", character.to_ascii_uppercase()), false));
        }
        if character.is_ascii_digit() {
            return Some((format!("Digit{character}"), false));
        }
        let (code, shifted) = match character {
            ',' => ("Comma", false),
            '<' => ("Comma", true),
            '.' => ("Period", false),
            '>' => ("Period", true),
            '/' => ("Slash", false),
            '?' => ("Slash", true),
            '\\' => ("Backslash", false),
            '|' => ("Backslash", true),
            ';' => ("Semicolon", false),
            ':' => ("Semicolon", true),
            '\'' => ("Quote", false),
            '"' => ("Quote", true),
            '`' => ("Backquote", false),
            '~' => ("Backquote", true),
            '-' => ("Minus", false),
            '_' => ("Minus", true),
            '=' => ("Equal", false),
            '+' => ("Equal", true),
            '[' => ("BracketLeft", false),
            '{' => ("BracketLeft", true),
            ']' => ("BracketRight", false),
            '}' => ("BracketRight", true),
            '!' => ("Digit1", true),
            '@' => ("Digit2", true),
            '#' => ("Digit3", true),
            '$' => ("Digit4", true),
            '%' => ("Digit5", true),
            '^' => ("Digit6", true),
            '&' => ("Digit7", true),
            '*' => ("Digit8", true),
            '(' => ("Digit9", true),
            ')' => ("Digit0", true),
            _ => return None,
        };
        return Some((code.to_owned(), shifted));
    }
    let code = match key.to_ascii_lowercase().as_str() {
        "enter" => "Enter",
        "tab" => "Tab",
        "space" => "Space",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        key if key.strip_prefix('f').is_some_and(|digits| {
            digits
                .parse::<u8>()
                .is_ok_and(|number| (1..=24).contains(&number))
        }) =>
        {
            return Some((key.to_ascii_uppercase(), false));
        }
        _ => return None,
    };
    Some((code.to_owned(), false))
}

fn default_key_label(code: &str) -> String {
    match code {
        "Comma" => ",".into(),
        "Period" => ".".into(),
        "Slash" => "/".into(),
        "Backslash" => "\\".into(),
        "Semicolon" => ";".into(),
        "Quote" => "'".into(),
        "Backquote" => "`".into(),
        "Minus" => "-".into(),
        "Equal" => "=".into(),
        "BracketLeft" => "[".into(),
        "BracketRight" => "]".into(),
        "Enter" => "↩".into(),
        "Tab" => "⇥".into(),
        "Space" => "Space".into(),
        "Backspace" => "⌫".into(),
        "Delete" => "⌦".into(),
        "ArrowLeft" => "←".into(),
        "ArrowRight" => "→".into(),
        "ArrowUp" => "↑".into(),
        "ArrowDown" => "↓".into(),
        "Home" => "↖".into(),
        "End" => "↘".into(),
        "PageUp" => "⇞".into(),
        "PageDown" => "⇟".into(),
        code if code.starts_with("Key") && code.len() == 4 => code[3..].into(),
        code if code.starts_with("Digit") && code.len() == 6 => code[5..].into(),
        code => code.into(),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn format_combo(combo: &KeyCombo) -> String {
    format!(
        "{}{}{}{}{}",
        if combo.ctrl { "⌃" } else { "" },
        if combo.alt { "⌥" } else { "" },
        if combo.shift && !combo.shift_optional {
            "⇧"
        } else {
            ""
        },
        if combo.meta { "⌘" } else { "" },
        combo
            .label
            .clone()
            .unwrap_or_else(|| default_key_label(&combo.code))
    )
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn format_combo(combo: &KeyCombo) -> String {
    format!(
        "{}{}{}{}{}",
        if combo.ctrl { "Ctrl+" } else { "" },
        if combo.alt { "Alt+" } else { "" },
        if combo.shift && !combo.shift_optional {
            "Shift+"
        } else {
            ""
        },
        if combo.meta {
            if cfg!(target_os = "linux") {
                "Super+"
            } else {
                "Win+"
            }
        } else {
            ""
        },
        combo
            .label
            .clone()
            .unwrap_or_else(|| match combo.code.as_str() {
                "Enter" | "Tab" | "Backspace" | "Delete" | "Home" | "End" => combo.code.clone(),
                "ArrowLeft" => "Left".into(),
                "ArrowRight" => "Right".into(),
                "ArrowUp" => "Up".into(),
                "ArrowDown" => "Down".into(),
                "PageUp" => "PageUp".into(),
                "PageDown" => "PageDown".into(),
                _ => default_key_label(&combo.code),
            })
    )
}

fn gpui_key(code: &str) -> Option<&'static str> {
    Some(match code {
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "Backslash" => "\\",
        "Semicolon" => ";",
        "Quote" => "'",
        "Backquote" => "`",
        "Minus" => "-",
        "Equal" => "=",
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Enter" => "enter",
        "Tab" => "tab",
        "Space" => "space",
        "Backspace" => "backspace",
        "Delete" => "delete",
        "ArrowLeft" => "left",
        "ArrowRight" => "right",
        "ArrowUp" => "up",
        "ArrowDown" => "down",
        "Home" => "home",
        "End" => "end",
        "PageUp" => "pageup",
        "PageDown" => "pagedown",
        _ => return None,
    })
}

fn combo_has_bindable_code(combo: &KeyCombo) -> bool {
    let code = combo.code.as_str();
    code.strip_prefix("Key")
        .is_some_and(|key| key.len() == 1 && key.as_bytes()[0].is_ascii_uppercase())
        || code
            .strip_prefix("Digit")
            .is_some_and(|digit| digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit())
        || code.strip_prefix('F').is_some_and(|digits| {
            digits
                .parse::<u8>()
                .is_ok_and(|number| (1..=24).contains(&number))
        })
        || gpui_key(code).is_some()
}

fn shifted_printable_key(code: &str) -> Option<&'static str> {
    Some(match code {
        "Comma" => "<",
        "Period" => ">",
        "Slash" => "?",
        "Backslash" => "|",
        "Semicolon" => ":",
        "Quote" => "\"",
        "Backquote" => "~",
        "Minus" => "_",
        "Equal" => "+",
        "BracketLeft" => "{",
        "BracketRight" => "}",
        "Digit1" => "!",
        "Digit2" => "@",
        "Digit3" => "#",
        "Digit4" => "$",
        "Digit5" => "%",
        "Digit6" => "^",
        "Digit7" => "&",
        "Digit8" => "*",
        "Digit9" => "(",
        "Digit0" => ")",
        _ => return None,
    })
}

pub(crate) fn binding_strings(combo: &KeyCombo) -> Vec<String> {
    let key = if combo
        .code
        .strip_prefix("Key")
        .is_some_and(|key| key.len() == 1 && key.as_bytes()[0].is_ascii_uppercase())
    {
        combo.code[3..].to_ascii_lowercase()
    } else if combo.code.starts_with("Digit") && combo.code.len() == 6 {
        combo.code[5..].to_owned()
    } else if combo.code.strip_prefix('F').is_some_and(|digits| {
        digits
            .parse::<u8>()
            .is_ok_and(|number| (1..=24).contains(&number))
    }) {
        combo.code.to_ascii_lowercase()
    } else {
        let Some(key) = gpui_key(&combo.code) else {
            return Vec::new();
        };
        key.to_owned()
    };
    let build = |shift: bool| {
        let shifted_key = shift.then(|| shifted_printable_key(&combo.code)).flatten();
        let mut value = String::new();
        if combo.ctrl {
            value.push_str("ctrl-");
        }
        if combo.alt {
            value.push_str("alt-");
        }
        if shift && shifted_key.is_none() {
            value.push_str("shift-");
        }
        if combo.meta {
            value.push_str("cmd-");
        }
        value.push_str(shifted_key.unwrap_or(&key));
        value
    };
    if combo.shift_optional {
        vec![build(false), build(true)]
    } else {
        vec![build(combo.shift)]
    }
}

/// Terminal first leaves a chord of Ctrl plus one key to a focused terminal;
/// zoom keeps working there in both modes.
pub(crate) fn frees_for_terminal(entry: &KeymapEntry, combo: &KeyCombo) -> bool {
    combo.ctrl
        && !combo.shift
        && !combo.alt
        && !combo.meta
        && !matches!(entry.id, "zoom-in" | "zoom-out" | "zoom-reset")
}

fn installed_context(
    entry: &KeymapEntry,
    combo: &KeyCombo,
    terminal_ctrl_keys: TerminalCtrlKeys,
) -> Option<String> {
    let context = binding_context(entry, combo);
    if terminal_ctrl_keys == TerminalCtrlKeys::RunnerFirst || !frees_for_terminal(entry, combo) {
        return context.map(str::to_owned);
    }
    Some(match context {
        Some(context) => format!("({context}) && !Terminal"),
        None => "!Terminal".to_owned(),
    })
}

fn binding_context(entry: &KeymapEntry, combo: &KeyCombo) -> Option<&'static str> {
    // On Windows and Linux, Ctrl keys inside terminals follow the Ctrl keys
    // in terminals setting rather than staying out of terminals here.
    let modified = combo.meta || (cfg!(any(windows, target_os = "linux")) && combo.ctrl);
    match entry.id {
        // The launcher's search is focused on every Start page.
        "new-chat" | "command-palette" | "commands" | "toggle-sidebar" if modified => {
            Some("!(TextInput && !LauncherSearch) && !Settings")
        }
        "page-previous" | "page-next" if modified => Some("!TextInput && !Settings"),
        "new-chat" | "command-palette" | "commands" | "page-previous" | "page-next" => {
            Some("!TextInput && !Settings && !Terminal")
        }
        "switch-sidebar-view" if combo.meta || combo.ctrl => {
            Some("!(TextInput && !SidebarTeamFilter && !LauncherSearch) && !Settings")
        }
        "toggle-sidebar" | "switch-sidebar-view" | "toggle-session-info" => {
            Some("!TextInput && !Settings")
        }
        "pin-tab" => Some("!TextInput && !Settings && !CommandPalette"),
        // ⇧⌘G stays Previous match while a find bar has focus.
        "show-changes" => Some("!TerminalFind && !FileFind && !Settings && !CommandPalette"),
        "toggle-right-sidebar" => Some("RightSidebar && !Settings && !CommandPalette"),
        "show-files" | "switch-computer" | "return-to-this-computer" | "reconnect-computer" => {
            Some("!Settings && !CommandPalette")
        }
        "show-sessions" => Some("Mission && !CommandPalette"),
        // The open find bar sits beside the terminal, outside its context.
        "find-in-terminal" => Some("Terminal || TerminalFind"),
        _ => entry.scope.context(),
    }
}

/// The file viewer's keys, while focus is in a side panel's Files view:
/// ⌘W there closes the file tab, and with none open falls through to the
/// pane. A binding without a context counts as matching the deepest one, so
/// these go after the pane's ⌘W to win the tie, and ⌘W gets a second binding
/// for the view's text fields.
pub(crate) fn install_file_viewer_bindings(cx: &mut App) {
    let context = Some("FileViewer");
    cx.bind_keys([
        load_binding(&platform_default("cmd-w"), CloseFileTab, context, cx),
        load_binding(
            &platform_default("cmd-w"),
            CloseFileTab,
            Some("FileViewer > TextInput"),
            cx,
        ),
        KeyBinding::new("ctrl-tab", NextFileTab, context),
        KeyBinding::new("ctrl-shift-tab", PreviousFileTab, context),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-f", FindInFile, context),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", Copy, context),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-a", crate::SelectAll, context),
        #[cfg(any(windows, target_os = "linux"))]
        KeyBinding::new("ctrl-f", FindInFile, context),
        #[cfg(any(windows, target_os = "linux"))]
        KeyBinding::new("ctrl-c", Copy, context),
        #[cfg(any(windows, target_os = "linux"))]
        KeyBinding::new("ctrl-a", crate::SelectAll, context),
    ]);
}

/// Zoom in and out, as bound or rebound, step the file viewer's text while it
/// has focus instead of the app (Jason, 2026-11-05); from the tree the Files
/// view hands them on to the app's zoom. Zoom reset stays the app's everywhere
/// (Jason, 2026-11-07). Installed after app zoom's bindings, since the later of
/// two equally deep bindings wins.
pub(crate) fn install_file_zoom_bindings(cx: &mut App, overrides: &KeymapOverrides) {
    let combos = |id| {
        effective_binding(id, overrides)
            .map(|combo| binding_strings(&combo))
            .unwrap_or_default()
    };
    // The find field is a text input inside the viewer.
    for context in [Some("FileViewer"), Some("FileViewer > TextInput")] {
        for binding in combos("zoom-in") {
            cx.bind_keys([load_binding(&binding, crate::ZoomFileIn, context, cx)]);
        }
        for binding in combos("zoom-out") {
            cx.bind_keys([load_binding(&binding, crate::ZoomFileOut, context, cx)]);
        }
    }
}

pub(crate) fn install_bindings(
    cx: &mut App,
    overrides: &KeymapOverrides,
    terminal_ctrl_keys: TerminalCtrlKeys,
    shortcuts_suspended: bool,
) {
    cx.clear_key_bindings();
    cx.bind_keys([
        load_binding(&platform_default("cmd-c"), Copy, Some("Terminal"), cx),
        #[cfg(windows)]
        load_binding("ctrl-insert", CopyKeepSelection, Some("Terminal"), cx),
        #[cfg(target_os = "macos")]
        load_binding(&platform_default("cmd-c"), Copy, Some("MissionFeed"), cx),
        #[cfg(any(windows, target_os = "linux"))]
        KeyBinding::new("ctrl-c", Copy, Some("MissionFeed")),
        load_binding(&platform_default("cmd-v"), Paste, Some("Terminal"), cx),
        load_binding(
            &platform_default("cmd-v"),
            Paste,
            Some("MissionComposer > TextInput"),
            cx,
        ),
    ]);
    if shortcuts_suspended {
        install_modal_bindings(cx);
        return;
    }
    cx.bind_keys([
        #[cfg(target_os = "macos")]
        load_binding(&platform_default("cmd-q"), Quit, None, cx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("alt-cmd-q", QuitAndStopSessions, None),
        #[cfg(target_os = "macos")]
        load_binding(&platform_default("cmd-h"), Hide, None, cx),
        #[cfg(target_os = "macos")]
        load_binding(&platform_default("cmd-alt-h"), HideOthers, None, cx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-m", Minimize, None),
        load_binding(&platform_default("ctrl-cmd-f"), ToggleFullscreen, None, cx),
    ]);
    if let Some(combo) = effective_binding("close-pane", overrides) {
        for binding in binding_strings(&combo) {
            cx.bind_keys([load_binding(&binding, CloseTab, None, cx)]);
        }
    }
    install_file_viewer_bindings(cx);
    if let Some(combo) = effective_binding("system-close-window", overrides) {
        for binding in binding_strings(&combo) {
            cx.bind_keys([load_binding(&binding, CloseWindow, None, cx)]);
        }
    }
    if effective_binding("new-window", overrides).is_some() {
        cx.bind_keys([load_binding(
            &platform_default("shift-cmd-n"),
            NewWindow,
            None,
            cx,
        )]);
    }
    for entry in entries()
        .iter()
        .filter(|entry| !entry.fixed || is_tab_selection_entry(entry))
    {
        let Some(combo) = effective_binding(entry.id, overrides) else {
            continue;
        };
        let context = installed_context(entry, &combo, terminal_ctrl_keys);
        let context = context.as_deref();
        for binding in binding_strings(&combo) {
            let key_binding = match entry.id {
                "new-chat" => load_binding(&binding, NewTab, context, cx),
                "new-terminal" => load_binding(&binding, NewTerminal, context, cx),
                "new-mission" => load_binding(&binding, NewMission, context, cx),
                "command-palette" => load_binding(&binding, CommandPalette, context, cx),
                "commands" => load_binding(&binding, OpenCommands, context, cx),
                "search-files" => load_binding(&binding, SearchFiles, context, cx),
                "toggle-session-info" => load_binding(&binding, ToggleSessionInfo, context, cx),
                "toggle-sidebar" => load_binding(&binding, ToggleSidebar, context, cx),
                "switch-sidebar-view" => load_binding(&binding, SwitchSidebarView, context, cx),
                "toggle-terminal-drawer" => {
                    load_binding(&binding, ToggleTerminalDrawer, context, cx)
                }
                "find-in-terminal" => load_binding(&binding, FindInTerminal, context, cx),
                "open-settings" => load_binding(&binding, OpenSettings, context, cx),
                "page-previous" => load_binding(&binding, NavigatePreviousPage, context, cx),
                "page-next" => load_binding(&binding, NavigateNextPage, context, cx),
                "zoom-in" => load_binding(&binding, ZoomIn, context, cx),
                "zoom-out" => load_binding(&binding, ZoomOut, context, cx),
                "zoom-reset" => load_binding(&binding, ZoomReset, context, cx),
                "select-tab-1" => load_binding(&binding, SelectTab1, context, cx),
                "select-tab-2" => load_binding(&binding, SelectTab2, context, cx),
                "select-tab-3" => load_binding(&binding, SelectTab3, context, cx),
                "select-tab-4" => load_binding(&binding, SelectTab4, context, cx),
                "select-tab-5" => load_binding(&binding, SelectTab5, context, cx),
                "select-tab-6" => load_binding(&binding, SelectTab6, context, cx),
                "select-tab-7" => load_binding(&binding, SelectTab7, context, cx),
                "select-tab-8" => load_binding(&binding, SelectTab8, context, cx),
                "select-tab-9" => load_binding(&binding, SelectTab9, context, cx),
                "pin-tab" => load_binding(&binding, PinTab, context, cx),
                "pane-previous" => load_binding(&binding, FocusPreviousPane, context, cx),
                "pane-next" => load_binding(&binding, FocusNextPane, context, cx),
                "split-pane-right" => load_binding(&binding, SplitPaneRight, context, cx),
                "split-pane-down" => load_binding(&binding, SplitPaneDown, context, cx),
                "toggle-maximize-pane" => load_binding(&binding, ToggleMaximizePane, context, cx),
                "stop-session" => load_binding(&binding, StopFocusedSession, context, cx),
                "resume-session" => load_binding(&binding, ResumeFocusedSession, context, cx),
                "toggle-right-sidebar" => load_binding(&binding, ToggleRightSidebar, context, cx),
                "show-files" => load_binding(&binding, ShowFiles, context, cx),
                "show-changes" => load_binding(&binding, ShowChanges, context, cx),
                "show-sessions" => load_binding(&binding, ShowSessions, context, cx),
                "mission-tab-previous" => load_binding(&binding, MissionTabPrevious, context, cx),
                "mission-tab-next" => load_binding(&binding, MissionTabNext, context, cx),
                "switch-computer" => load_binding(&binding, SwitchComputer, context, cx),
                "return-to-this-computer" => {
                    load_binding(&binding, ReturnToThisComputer, context, cx)
                }
                "reconnect-computer" => load_binding(&binding, ReconnectComputer, context, cx),
                _ => continue,
            };
            cx.bind_keys([key_binding]);
        }
    }
    // After app zoom's own bindings, which a later binding outranks.
    install_file_zoom_bindings(cx, overrides);
    install_settings_bindings(cx);
    install_modal_bindings(cx);
}

fn install_settings_bindings(cx: &mut App) {
    // Double negation checks the whole context stack at the focused control's depth;
    // loading after user bindings wins ties inside Settings, and staying out of
    // `install_modal_bindings` keeps shortcut recording free to capture Cmd/Ctrl+F.
    let context = Some("!(!Settings)");
    cx.bind_keys([
        #[cfg(target_os = "macos")]
        load_binding("cmd-f", FindInSettings, context, cx),
        #[cfg(any(windows, target_os = "linux"))]
        load_binding("ctrl-f", FindInSettings, context, cx),
    ]);
}

pub(crate) fn is_settings_find_keystroke(keystroke: &Keystroke) -> bool {
    let modifiers = keystroke.modifiers;
    let key = keystroke.key.eq_ignore_ascii_case("f");
    #[cfg(target_os = "macos")]
    let matches_mods = modifiers.platform
        && !modifiers.control
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.function;
    #[cfg(not(target_os = "macos"))]
    let matches_mods = modifiers.control
        && !modifiers.platform
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.function;
    key && matches_mods
}

pub(crate) fn is_zoom_keystroke(keystroke: &Keystroke, overrides: &KeymapOverrides) -> bool {
    let Some(combo) = combo_from_keystroke(keystroke) else {
        return false;
    };
    ["zoom-in", "zoom-out", "zoom-reset"]
        .into_iter()
        .filter_map(|id| effective_binding(id, overrides))
        .any(|binding| combos_collide(&combo, &binding))
}

fn install_modal_bindings(cx: &mut App) {
    // Double negation checks the whole context stack at the focused control's depth; loading last wins ties with user bindings.
    cx.bind_keys([load_binding(
        &platform_default("cmd-enter"),
        ConfirmStartChat,
        Some("!(!StartChat)"),
        cx,
    )]);
}

#[cfg(test)]
mod tests;
