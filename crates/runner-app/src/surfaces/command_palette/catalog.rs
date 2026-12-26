use std::collections::{HashMap, HashSet};
use std::path::Path;

use runner_core::protocol::command::{RunnerCommandState, RunnerCommandStatus};
use runner_core::protocol::crew::CrewListItem;
use runner_core::protocol::mission::MissionSummary;
use runner_core::protocol::model::{Role, Runtime, SessionStatus};
use runner_core::protocol::project::ProjectRow;
use runner_core::protocol::session::DirectSessionEntry;

use crate::app_settings::{normalize_zoom, AppSettings};
use crate::keymap::{self, KeymapScope};
use crate::surfaces::settings::page::NAV_GROUPS;
use crate::theme::{DarkTheme, LightTheme, ThemeVariant};
use crate::*;

pub(crate) const MAX_DISPLAYED_RECENTS: usize = 5;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum PaletteScope {
    #[default]
    Root,
    Search,
    SwitchComputer,
    SwitchTheme,
    Settings,
}

impl PaletteScope {
    pub(crate) fn placeholder_key(self) -> &'static str {
        match self {
            Self::Root => "palette.placeholder.root",
            Self::Search => "palette.placeholder.search",
            Self::SwitchComputer => "palette.placeholder.switch_computer",
            Self::SwitchTheme => "palette.placeholder.switch_theme",
            Self::Settings => "palette.placeholder.settings",
        }
    }

    pub(crate) fn pill(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Root => None,
            Self::Search => Some(("search.svg", "palette.pill.search")),
            Self::SwitchComputer => Some(("monitor.svg", "palette.pill.switch_computer")),
            Self::SwitchTheme => Some(("palette.svg", "palette.pill.switch_theme")),
            Self::Settings => Some(("settings.svg", "palette.pill.settings")),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ActiveScopes {
    pub(crate) chat_split: bool,
    pub(crate) mission: bool,
    pub(crate) terminal: bool,
}

impl ActiveScopes {
    pub(crate) fn from_contexts(contexts: &[gpui::KeyContext]) -> Self {
        let has = |name: &str| contexts.iter().any(|context| context.contains(name));
        Self {
            chat_split: has("ChatSplit"),
            mission: has("Mission"),
            terminal: has("Terminal") || has("TerminalFind"),
        }
    }

    pub(crate) fn matches(self, scope: KeymapScope) -> bool {
        match scope {
            KeymapScope::Global => true,
            KeymapScope::ChatSplit => self.chat_split,
            KeymapScope::Mission => self.mission,
            KeymapScope::Terminal => self.terminal,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum PaletteGroup {
    Recents,
    // Root groups
    SplitTab,
    MissionScope,
    TerminalScope,
    Computer,
    Commands,
    // Switch computer groups
    Computers,
    SwitchComputerSettings,
    // Search groups
    Missions,
    Chats,
    Terminals,
    Roles,
    Crews,
    // Switch theme groups
    DarkThemes,
    LightThemes,
    // Settings groups (exact NAV_GROUPS order)
    SettingsApp,
    SettingsPanes,
    SettingsIntegrations,
    SettingsRemote,
    SettingsSystem,
}

impl PaletteGroup {
    pub(crate) fn heading(self) -> String {
        match self {
            Self::Recents => crate::i18n::text("heading.recents").to_owned(),
            Self::SplitTab => crate::i18n::text("palette.heading.split_tab").to_owned(),
            Self::MissionScope => crate::i18n::text("palette.heading.mission").to_owned(),
            Self::TerminalScope => crate::i18n::text("palette.heading.terminal").to_owned(),
            Self::Computer => crate::i18n::text("palette.heading.computer").to_owned(),
            Self::Commands => crate::i18n::text("palette.heading.commands").to_owned(),
            Self::Computers => crate::i18n::text("palette.heading.computers").to_owned(),
            Self::SwitchComputerSettings => {
                crate::i18n::text("palette.heading.settings").to_owned()
            }
            Self::Missions => crate::i18n::text("heading.missions").to_owned(),
            Self::Chats => crate::i18n::text("heading.chats").to_owned(),
            Self::Terminals => crate::i18n::text("heading.terminals").to_owned(),
            Self::Roles => crate::i18n::text("palette.heading.roles").to_owned(),
            Self::Crews => crate::i18n::text("palette.heading.crews").to_owned(),
            Self::DarkThemes => crate::i18n::text("palette.heading.dark_themes").to_owned(),
            Self::LightThemes => crate::i18n::text("palette.heading.light_themes").to_owned(),
            Self::SettingsApp => crate::i18n::text("ui.app").to_uppercase(),
            Self::SettingsPanes => crate::i18n::text("ui.panes").to_uppercase(),
            Self::SettingsIntegrations => crate::i18n::text("ui.integrations").to_uppercase(),
            Self::SettingsRemote => crate::i18n::text("ui.remote").to_uppercase(),
            Self::SettingsSystem => crate::i18n::text("ui.system").to_uppercase(),
        }
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Recents => "recents",
            Self::SplitTab => "split-tab",
            Self::MissionScope => "mission-scope",
            Self::TerminalScope => "terminal-scope",
            Self::Computer => "computer",
            Self::Commands => "commands",
            Self::Computers => "computers",
            Self::SwitchComputerSettings => "settings",
            Self::Missions => "missions",
            Self::Chats => "chats",
            Self::Terminals => "terminals",
            Self::Roles => "roles",
            Self::Crews => "crews",
            Self::DarkThemes => "dark-themes",
            Self::LightThemes => "light-themes",
            Self::SettingsApp => "settings-app",
            Self::SettingsPanes => "settings-panes",
            Self::SettingsIntegrations => "settings-integrations",
            Self::SettingsRemote => "settings-remote",
            Self::SettingsSystem => "settings-system",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PaletteLeading {
    Icon(ChatIcon),
    AccentIcon(&'static str),
    ThemeSwatch(ThemeVariant),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum KeymapCommand {
    NewTab,
    NewTerminal,
    NewMission,
    NewWindow,
    CloseTab,
    OpenSettings,
    PinTab,
    SplitPaneRight,
    SplitPaneDown,
    ToggleMaximizePane,
    StopFocusedSession,
    ResumeFocusedSession,
    ToggleSessionInfo,
    ToggleRightSidebar,
    ShowFiles,
    ShowChanges,
    ShowSessions,
    SearchFiles,
    ToggleSidebar,
    SwitchSidebarView,
    NavigatePreviousPage,
    NavigateNextPage,
    FocusPreviousPane,
    FocusNextPane,
    ToggleTerminalDrawer,
    MissionTabPrevious,
    MissionTabNext,
    FindInTerminal,
    ReturnToThisComputer,
    ReconnectComputer,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

impl KeymapCommand {
    pub(crate) fn boxed_action(self) -> Box<dyn gpui::Action> {
        match self {
            Self::NewTab => Box::new(NewTab),
            Self::NewTerminal => Box::new(NewTerminal),
            Self::NewMission => Box::new(NewMission),
            Self::NewWindow => Box::new(NewWindow),
            Self::CloseTab => Box::new(CloseTab),
            Self::OpenSettings => Box::new(OpenSettings),
            Self::PinTab => Box::new(PinTab),
            Self::SplitPaneRight => Box::new(SplitPaneRight),
            Self::SplitPaneDown => Box::new(SplitPaneDown),
            Self::ToggleMaximizePane => Box::new(ToggleMaximizePane),
            Self::StopFocusedSession => Box::new(StopFocusedSession),
            Self::ResumeFocusedSession => Box::new(ResumeFocusedSession),
            Self::ToggleSessionInfo => Box::new(ToggleSessionInfo),
            Self::ToggleRightSidebar => Box::new(ToggleRightSidebar),
            Self::ShowFiles => Box::new(ShowFiles),
            Self::ShowChanges => Box::new(ShowChanges),
            Self::ShowSessions => Box::new(ShowSessions),
            Self::SearchFiles => Box::new(SearchFiles),
            Self::ToggleSidebar => Box::new(ToggleSidebar),
            Self::SwitchSidebarView => Box::new(SwitchSidebarView),
            Self::NavigatePreviousPage => Box::new(NavigatePreviousPage),
            Self::NavigateNextPage => Box::new(NavigateNextPage),
            Self::FocusPreviousPane => Box::new(FocusPreviousPane),
            Self::FocusNextPane => Box::new(FocusNextPane),
            Self::ToggleTerminalDrawer => Box::new(ToggleTerminalDrawer),
            Self::MissionTabPrevious => Box::new(MissionTabPrevious),
            Self::MissionTabNext => Box::new(MissionTabNext),
            Self::FindInTerminal => Box::new(FindInTerminal),
            Self::ReturnToThisComputer => Box::new(ReturnToThisComputer),
            Self::ReconnectComputer => Box::new(ReconnectComputer),
            Self::ZoomIn => Box::new(ZoomIn),
            Self::ZoomOut => Box::new(ZoomOut),
            Self::ZoomReset => Box::new(ZoomReset),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PaletteDestination {
    OpenScope(PaletteScope),
    KeymapAction(KeymapCommand),
    NewProject,
    SelectAllHosts,
    SelectComputer(String),
    OpenThisComputerSettings(SettingsPane),
    IncreaseTerminalFontSize,
    DecreaseTerminalFontSize,
    ResetTerminalFontSize,
    ToggleLightDarkMode,
    SwitchToDarkMode,
    SwitchToLightMode,
    UseSystemMode,
    #[cfg(target_os = "macos")]
    ToggleWindowMaterial,
    CheckForUpdates,
    ShowUpdate,
    InstallRunnerCommand,
    UninstallRunnerCommand,
    Mission(String),
    Chat(String),
    Role(String),
    Crew(String),
    ApplyDarkTheme(DarkTheme),
    ApplyLightTheme(LightTheme),
    SettingsPage(SettingsPane),
}

impl PaletteDestination {
    pub(crate) fn theme_variant(&self) -> Option<ThemeVariant> {
        match self {
            Self::ApplyDarkTheme(theme) => Some(theme.variant()),
            Self::ApplyLightTheme(theme) => Some(theme.variant()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct PaletteRowExtras {
    pub(crate) active_hint: Option<String>,
    pub(crate) is_locked: bool,
    pub(crate) has_attention: bool,
    pub(crate) dimmed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaletteItem {
    pub(crate) group: PaletteGroup,
    pub(crate) leading: PaletteLeading,
    pub(crate) live: bool,
    pub(crate) id: String,
    pub(crate) recent_key: String,
    pub(crate) label: String,
    pub(crate) context: Option<String>,
    pub(crate) shortcut: Option<String>,
    pub(crate) is_pill: bool,
    pub(crate) is_checked: bool,
    pub(crate) extras: PaletteRowExtras,
    pub(crate) destination: PaletteDestination,
    pub(crate) search_text: String,
    pub(crate) order: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VisibleGroup {
    pub(crate) group: PaletteGroup,
    pub(crate) items: Vec<PaletteItem>,
}

impl VisibleGroup {
    pub(crate) fn has_all_hosts_divider(&self) -> bool {
        self.group == PaletteGroup::Computers
            && self.items.len() > 1
            && self.items[0].destination == PaletteDestination::SelectAllHosts
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct VisiblePalette {
    pub(crate) groups: Vec<VisibleGroup>,
}

impl VisiblePalette {
    pub(crate) fn len(&self) -> usize {
        self.groups.iter().map(|group| group.items.len()).sum()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn get(&self, index: usize) -> Option<&PaletteItem> {
        let mut offset = index;
        for group in &self.groups {
            if offset < group.items.len() {
                return Some(&group.items[offset]);
            }
            offset -= group.items.len();
        }
        None
    }

    pub(crate) fn position(&self, predicate: impl Fn(&PaletteItem) -> bool) -> Option<usize> {
        let mut index = 0;
        for group in &self.groups {
            for item in &group.items {
                if predicate(item) {
                    return Some(index);
                }
                index += 1;
            }
        }
        None
    }

    pub(crate) fn scroll_child_index(&self, row_index: usize) -> usize {
        let mut child_index = 0;
        let mut remaining = row_index;
        for group in &self.groups {
            // Each non-empty group emits one heading element before its rows.
            child_index += 1;
            let has_divider = group.has_all_hosts_divider();
            if remaining < group.items.len() {
                return child_index + remaining + usize::from(has_divider && remaining > 0);
            }
            child_index += group.items.len() + usize::from(has_divider);
            remaining -= group.items.len();
        }
        child_index
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum MatchTier {
    TitleWordPrefix = 0,
    TitleContains = 1,
    OtherText = 2,
}

fn match_tier(title: &str, normalized_query: &str, words: &[&str]) -> MatchTier {
    let title_lower = title.to_lowercase();
    let title_words: Vec<&str> = title_lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    if title_lower.starts_with(normalized_query)
        || words
            .iter()
            .all(|word| title_words.iter().any(|tw| tw.starts_with(word)))
    {
        MatchTier::TitleWordPrefix
    } else if title_lower.contains(normalized_query)
        || words.iter().all(|word| title_lower.contains(word))
    {
        MatchTier::TitleContains
    } else {
        MatchTier::OtherText
    }
}

pub(crate) fn build_visible_palette(
    items: &[PaletteItem],
    query: &str,
    recents: &[String],
) -> VisiblePalette {
    let normalized = query.trim().to_lowercase();
    let words: Vec<&str> = normalized.split_whitespace().collect();

    if words.is_empty() {
        let mut groups = Vec::new();
        let mut recent_keys = HashSet::new();
        if !recents.is_empty() {
            let mut recent_items = Vec::new();
            for key in recents {
                if let Some(item) = items.iter().find(|item| item.recent_key == *key) {
                    if recent_keys.insert(item.recent_key.clone()) {
                        recent_items.push(item.clone());
                        if recent_items.len() >= MAX_DISPLAYED_RECENTS {
                            break;
                        }
                    }
                }
            }
            if !recent_items.is_empty() {
                groups.push(VisibleGroup {
                    group: PaletteGroup::Recents,
                    items: recent_items,
                });
            }
        }

        let mut by_group: Vec<(PaletteGroup, Vec<PaletteItem>)> = Vec::new();
        for item in items {
            if recent_keys.contains(&item.recent_key) {
                continue;
            }
            if let Some((_, list)) = by_group.iter_mut().find(|(group, _)| *group == item.group) {
                list.push(item.clone());
            } else {
                by_group.push((item.group, vec![item.clone()]));
            }
        }
        by_group.sort_by_key(|(group, _)| *group);
        for (group, mut group_items) in by_group {
            group_items.sort_by_key(|item| item.order);
            groups.push(VisibleGroup {
                group,
                items: group_items,
            });
        }
        return VisiblePalette { groups };
    }

    let mut by_group: Vec<(PaletteGroup, Vec<(MatchTier, PaletteItem)>)> = Vec::new();
    for item in items {
        let label_lower = item.label.to_lowercase();
        if !words
            .iter()
            .all(|word| label_lower.contains(word) || item.search_text.contains(word))
        {
            continue;
        }
        let tier = match_tier(&item.label, &normalized, &words);
        if let Some((_, list)) = by_group.iter_mut().find(|(group, _)| *group == item.group) {
            list.push((tier, item.clone()));
        } else {
            by_group.push((item.group, vec![(tier, item.clone())]));
        }
    }

    for (_, list) in &mut by_group {
        list.sort_by_key(|(tier, item)| (*tier, item.order));
    }
    by_group.sort_by_key(|(group, list)| {
        let best_tier = list
            .first()
            .map(|(tier, _)| *tier)
            .unwrap_or(MatchTier::OtherText);
        (best_tier, *group)
    });

    VisiblePalette {
        groups: by_group
            .into_iter()
            .map(|(group, list)| VisibleGroup {
                group,
                items: list.into_iter().map(|(_, item)| item).collect(),
            })
            .collect(),
    }
}

pub(crate) fn theme_variant_label(variant: ThemeVariant) -> &'static str {
    match variant {
        ThemeVariant::Carbon => DarkTheme::Runner.label(),
        ThemeVariant::CatppuccinMocha => DarkTheme::CatppuccinMocha.label(),
        ThemeVariant::RosePineMoon => DarkTheme::RosePineMoon.label(),
        ThemeVariant::TokyoNight => DarkTheme::TokyoNight.label(),
        ThemeVariant::GruvboxDark => DarkTheme::GruvboxDark.label(),
        ThemeVariant::SolarizedDark => DarkTheme::SolarizedDark.label(),
        ThemeVariant::RunnerLight => LightTheme::RunnerLight.label(),
        ThemeVariant::CatppuccinLatte => LightTheme::CatppuccinLatte.label(),
        ThemeVariant::RosePineDawn => LightTheme::RosePineDawn.label(),
        ThemeVariant::TokyoNightDay => LightTheme::TokyoNightDay.label(),
        ThemeVariant::GruvboxLight => LightTheme::GruvboxLight.label(),
        ThemeVariant::SolarizedLight => LightTheme::SolarizedLight.label(),
    }
}

pub(crate) fn chat_label(handle: Option<&str>, display_name: &str, title: Option<&str>) -> String {
    title.map(str::to_owned).unwrap_or_else(|| {
        handle
            .map(|handle| format!("@{handle}"))
            .unwrap_or_else(|| display_name.to_owned())
    })
}

pub(crate) fn chat_search_text(
    handle: Option<&str>,
    display_name: &str,
    title: Option<&str>,
    cwd: Option<&str>,
    project: Option<&str>,
) -> String {
    format!(
        "{} {} {} {}",
        handle.unwrap_or(display_name),
        title.unwrap_or_default(),
        cwd.unwrap_or_default(),
        project.unwrap_or_default()
    )
    .to_lowercase()
}

pub(crate) fn session_palette_group(runtime: &str) -> PaletteGroup {
    if Runtime::parse(runtime).is_some_and(Runtime::is_shell) {
        PaletteGroup::Terminals
    } else {
        PaletteGroup::Chats
    }
}

fn folder_tail(cwd: Option<&str>) -> Option<String> {
    let cwd = cwd?.trim();
    if cwd.is_empty() {
        return None;
    }
    Path::new(cwd)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .or_else(|| Some(cwd.to_owned()))
}

pub(crate) fn place_recent_key(destination: &PaletteDestination) -> Option<String> {
    match destination {
        PaletteDestination::Mission(id) => Some(format!("mission:{id}")),
        PaletteDestination::Chat(id) => Some(format!("chat:{id}")),
        PaletteDestination::Role(handle) => Some(format!("role:{handle}")),
        PaletteDestination::Crew(id) => Some(format!("crew:{id}")),
        _ => None,
    }
}

pub(crate) fn local_search_items(
    missions: &[MissionSummary],
    chats: &[DirectSessionEntry],
    roles: &[Role],
    crews: &[CrewListItem],
    projects: &[ProjectRow],
) -> Vec<PaletteItem> {
    let project_names: HashMap<&str, &str> = projects
        .iter()
        .map(|project| (project.id.as_str(), project.name.as_str()))
        .collect();
    let mut items = Vec::with_capacity(missions.len() + chats.len() + roles.len() + crews.len());

    items.extend(missions.iter().enumerate().map(|(order, summary)| {
        let context = summary
            .crew_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        let project = summary
            .mission
            .project_id
            .as_deref()
            .and_then(|id| project_names.get(id).copied());
        let search_text = format!(
            "{} {} {}",
            summary.mission.title,
            context.as_deref().unwrap_or_default(),
            project.unwrap_or_default()
        )
        .to_lowercase();
        let destination = PaletteDestination::Mission(summary.mission.id.clone());
        PaletteItem {
            group: PaletteGroup::Missions,
            leading: PaletteLeading::Icon(ChatIcon::generic("flag.svg")),
            live: false,
            id: summary.mission.id.clone(),
            recent_key: place_recent_key(&destination).unwrap_or_default(),
            label: summary.mission.title.clone(),
            context,
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination,
            search_text,
            order,
        }
    }));

    items.extend(chats.iter().enumerate().map(|(order, chat)| {
        let identity = ChatIdentity::direct(chat);
        let group = session_palette_group(&identity.runtime);
        let project = chat
            .project_id
            .as_deref()
            .and_then(|id| project_names.get(id).copied());
        let context = project
            .map(str::to_owned)
            .or_else(|| folder_tail(chat.cwd.as_deref()));
        let title = chat.preferred_title(None);
        let label = chat_label(chat.handle.as_deref(), &chat.display_name, title.as_deref());
        let search_text = format!(
            "{label} {}",
            chat_search_text(
                chat.handle.as_deref(),
                &chat.display_name,
                title.as_deref(),
                chat.cwd.as_deref(),
                project,
            )
        )
        .to_lowercase();
        let destination = PaletteDestination::Chat(chat.session_id.clone());
        PaletteItem {
            group,
            leading: PaletteLeading::Icon(identity.icon()),
            live: chat.status == SessionStatus::Running,
            id: chat.session_id.clone(),
            recent_key: place_recent_key(&destination).unwrap_or_default(),
            label,
            context,
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination,
            search_text,
            order,
        }
    }));

    items.extend(roles.iter().enumerate().map(|(order, role)| {
        let context = (!role.display_name.is_empty()
            && !role.display_name.eq_ignore_ascii_case(&role.handle))
        .then(|| role.display_name.clone());
        let label = format!("@{}", role.handle);
        let destination = PaletteDestination::Role(role.handle.clone());
        PaletteItem {
            group: PaletteGroup::Roles,
            leading: PaletteLeading::Icon(ChatIcon::generic("user.svg")),
            live: false,
            id: role.id.clone(),
            recent_key: place_recent_key(&destination).unwrap_or_default(),
            search_text: format!("{label} {} {}", role.handle, role.display_name).to_lowercase(),
            label,
            context,
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination,
            order,
        }
    }));

    items.extend(crews.iter().enumerate().map(|(order, crew)| {
        let destination = PaletteDestination::Crew(crew.crew.id.clone());
        PaletteItem {
            group: PaletteGroup::Crews,
            leading: PaletteLeading::Icon(ChatIcon::generic("users.svg")),
            live: false,
            id: crew.crew.id.clone(),
            recent_key: place_recent_key(&destination).unwrap_or_default(),
            label: crew.crew.name.clone(),
            context: None,
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination,
            search_text: crew.crew.name.to_lowercase(),
            order,
        }
    }));

    items
}

pub(crate) fn remote_search_items(overview: &runner_core::companion::Overview) -> Vec<PaletteItem> {
    let project_names: HashMap<&str, &str> = overview
        .projects
        .iter()
        .map(|project| (project.id.as_str(), project.name.as_str()))
        .collect();
    let mut session_projects: HashMap<&str, &str> = HashMap::new();
    for tab in &overview.tabs {
        if let Some(project) = tab
            .project
            .as_deref()
            .and_then(|id| project_names.get(id).copied())
        {
            collect_pane_sessions(&tab.panes, project, &mut session_projects);
        }
    }

    let mut items = Vec::new();
    items.extend(
        overview
            .missions
            .iter()
            .enumerate()
            .map(|(order, mission)| {
                let context = (!mission.crew.is_empty()).then(|| mission.crew.clone());
                let project = mission
                    .project
                    .as_deref()
                    .and_then(|id| project_names.get(id).copied());
                let search_text = format!(
                    "{} {} {}",
                    mission.title,
                    mission.crew,
                    project.unwrap_or_default()
                )
                .to_lowercase();
                let destination = PaletteDestination::Mission(mission.id.clone());
                PaletteItem {
                    group: PaletteGroup::Missions,
                    leading: PaletteLeading::Icon(ChatIcon::generic("flag.svg")),
                    live: mission.state == runner_core::companion::MissionState::Running,
                    id: mission.id.clone(),
                    recent_key: place_recent_key(&destination).unwrap_or_default(),
                    label: mission.title.clone(),
                    context,
                    shortcut: None,
                    is_pill: false,
                    is_checked: false,
                    extras: Default::default(),
                    destination,
                    search_text,
                    order,
                }
            }),
    );

    let members: HashSet<&str> = overview
        .missions
        .iter()
        .flat_map(|mission| mission.members.iter().map(|member| member.session.as_str()))
        .collect();
    items.extend(
        overview
            .sessions
            .iter()
            .filter(|(id, _)| !members.contains(id.as_str()))
            .enumerate()
            .map(|(order, (id, session))| {
                let identity = ChatIdentity::remote(session);
                let label = if session.title.is_empty() {
                    crate::surfaces::roles::logic::runtime_display_name(&identity.runtime)
                } else {
                    session.title.clone()
                };
                let project = session_projects.get(id.as_str()).copied();
                let context = project
                    .map(str::to_owned)
                    .or_else(|| folder_tail(session.cwd.as_deref()));
                let search_text = format!(
                    "{} {} {}",
                    label,
                    session.cwd.as_deref().unwrap_or_default(),
                    project.unwrap_or_default()
                )
                .to_lowercase();
                let destination = PaletteDestination::Chat(id.clone());
                PaletteItem {
                    group: session_palette_group(&identity.runtime),
                    leading: PaletteLeading::Icon(identity.icon()),
                    live: !matches!(
                        session.status.status.effective(),
                        runner_core::companion::Status::Stopped
                            | runner_core::companion::Status::Error
                    ),
                    id: id.clone(),
                    recent_key: place_recent_key(&destination).unwrap_or_default(),
                    label,
                    context,
                    shortcut: None,
                    is_pill: false,
                    is_checked: false,
                    extras: Default::default(),
                    destination,
                    search_text,
                    order,
                }
            }),
    );
    items
}

fn collect_pane_sessions<'a>(
    pane: &'a runner_core::companion::Pane,
    project: &'a str,
    out: &mut HashMap<&'a str, &'a str>,
) {
    match pane {
        runner_core::companion::Pane::Leaf { session } => {
            if let Some(session_id) = session.as_deref() {
                out.insert(session_id, project);
            }
        }
        runner_core::companion::Pane::Split { a, b, .. } => {
            collect_pane_sessions(a, project, out);
            collect_pane_sessions(b, project, out);
        }
        runner_core::companion::Pane::Unknown(_) => {}
    }
}

pub(crate) struct RootCatalogContext<'a> {
    pub(crate) settings: &'a AppSettings,
    pub(crate) active_scopes: ActiveScopes,
    pub(crate) active_variant: ThemeVariant,
    pub(crate) command_status: Option<&'a RunnerCommandStatus>,
    pub(crate) update_visible: bool,
    pub(crate) update_version: Option<String>,
    pub(crate) remote_client: Option<&'a crate::surfaces::front_page::FrontPageClient>,
    pub(crate) right_sidebar: crate::surfaces::side_panel::RightSidebarAvailability,
    pub(crate) pin_state: Option<bool>,
    pub(crate) shown_computer: String,
    pub(crate) this_computer: String,
    pub(crate) this_computer_glyph: &'static str,
    pub(crate) reconnect_computer: Option<String>,
}

fn shortcut_label(id: &str, settings: &AppSettings) -> Option<String> {
    keymap::effective_binding(id, &settings.keymap_overrides)
        .map(|combo| keymap::format_combo(&combo))
}

fn bilingual_search(
    title_key: &'static str,
    context: Option<&str>,
    extra_aliases: &str,
) -> (String, String) {
    let title = crate::i18n::text(title_key).to_owned();
    let en_title = crate::i18n::text_for(i18n::Locale::English, title_key);
    let search_text = format!(
        "{title} {en_title} {} {extra_aliases}",
        context.unwrap_or_default()
    )
    .to_lowercase();
    (title, search_text)
}

fn keymap_item(
    id: &'static str,
    group: PaletteGroup,
    icon: &'static str,
    command: KeymapCommand,
    context: Option<String>,
    extra_aliases: &str,
    settings: &AppSettings,
) -> Option<PaletteItem> {
    let entry = keymap::entry(id)?;
    let title = entry.title().to_owned();
    let en_title = i18n::text_for(i18n::Locale::English, entry.title_key);
    let en_desc = i18n::text_for(i18n::Locale::English, entry.description_key);
    let search_text = format!(
        "{title} {} {en_title} {en_desc} {} {extra_aliases}",
        entry.description(),
        context.as_deref().unwrap_or_default()
    )
    .to_lowercase();
    Some(PaletteItem {
        group,
        leading: PaletteLeading::Icon(ChatIcon::generic(icon)),
        live: false,
        id: id.to_owned(),
        recent_key: id.to_owned(),
        label: title,
        context,
        shortcut: shortcut_label(id, settings),
        is_pill: false,
        is_checked: false,
        extras: Default::default(),
        destination: PaletteDestination::KeymapAction(command),
        search_text,
        order: 0,
    })
}

pub(crate) fn root_command_items(ctx: &RootCatalogContext<'_>) -> Vec<PaletteItem> {
    let settings = ctx.settings;
    let is_remote = ctx.remote_client.is_some();
    let remote_supports =
        |caps: &[&str]| ctx.remote_client.is_none_or(|client| client.supports(caps));
    let mut items = Vec::with_capacity(41);

    // Scope-gated commands (6) — shown only when captured focus matches KeymapScope.
    if ctx.active_scopes.matches(KeymapScope::ChatSplit) {
        if let Some(item) = keymap_item(
            "pane-previous",
            PaletteGroup::SplitTab,
            "arrow-left.svg",
            KeymapCommand::FocusPreviousPane,
            None,
            "split tab previous chat pane",
            settings,
        ) {
            items.push(item);
        }
        if let Some(item) = keymap_item(
            "pane-next",
            PaletteGroup::SplitTab,
            "arrow-right.svg",
            KeymapCommand::FocusNextPane,
            None,
            "split tab next chat pane",
            settings,
        ) {
            items.push(item);
        }
    }

    if ctx.active_scopes.matches(KeymapScope::Mission) {
        if let Some(item) = keymap_item(
            "toggle-terminal-drawer",
            PaletteGroup::MissionScope,
            "panel-bottom-open.svg",
            KeymapCommand::ToggleTerminalDrawer,
            None,
            "mission terminal drawer",
            settings,
        ) {
            items.push(item);
        }
        if let Some(item) = keymap_item(
            "mission-tab-previous",
            PaletteGroup::MissionScope,
            "arrow-left.svg",
            KeymapCommand::MissionTabPrevious,
            None,
            "mission tab previous",
            settings,
        ) {
            items.push(item);
        }
        if let Some(item) = keymap_item(
            "mission-tab-next",
            PaletteGroup::MissionScope,
            "arrow-right.svg",
            KeymapCommand::MissionTabNext,
            None,
            "mission tab next",
            settings,
        ) {
            items.push(item);
        }
    }

    if ctx.right_sidebar.show_sessions {
        if let Some(item) = keymap_item(
            "show-sessions",
            PaletteGroup::MissionScope,
            "users.svg",
            KeymapCommand::ShowSessions,
            None,
            "right sidebar sessions roster mission",
            settings,
        ) {
            items.push(item);
        }
    }

    if ctx.active_scopes.matches(KeymapScope::Terminal) {
        if let Some(item) = keymap_item(
            "find-in-terminal",
            PaletteGroup::TerminalScope,
            "search.svg",
            KeymapCommand::FindInTerminal,
            None,
            "find in terminal search output",
            settings,
        ) {
            items.push(item);
        }
    }

    // Remote-window scoped COMPUTER group
    if is_remote {
        let this_context = (!ctx.this_computer.is_empty()).then(|| ctx.this_computer.clone());
        if let Some(item) = keymap_item(
            "return-to-this-computer",
            PaletteGroup::Computer,
            ctx.this_computer_glyph,
            KeymapCommand::ReturnToThisComputer,
            this_context,
            "return local this computer host remote",
            settings,
        ) {
            items.push(item);
        }
        if let Some(computer) = &ctx.reconnect_computer {
            let context = crate::i18n::tf(
                "palette.context.computer_unreachable",
                &[("computer", computer.clone())],
            );
            if let Some(item) = keymap_item(
                "reconnect-computer",
                PaletteGroup::Computer,
                "refresh-cw.svg",
                KeymapCommand::ReconnectComputer,
                Some(context),
                "reconnect retry computer host remote",
                settings,
            ) {
                items.push(item);
            }
        }
    }

    // Pill commands (4, or 3 in remote windows without Settings)
    {
        let context = crate::i18n::text("palette.context.places_only").to_owned();
        let (label, search_text) = bilingual_search(
            "palette.command.search",
            Some(&context),
            "places only chats missions terminals roles crews find",
        );
        let shortcut = shortcut_label("command-palette", settings);
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("search.svg")),
            live: false,
            id: "search".into(),
            recent_key: "search".into(),
            label,
            context: Some(context),
            shortcut,
            is_pill: true,
            is_checked: false,
            extras: Default::default(),
            destination: PaletteDestination::OpenScope(PaletteScope::Search),
            search_text,
            order: 0,
        });
    }
    {
        let context = (!ctx.shown_computer.is_empty()).then(|| ctx.shown_computer.clone());
        let extra = format!(
            "{} {} remote access host computer switch",
            crate::i18n::text("keymap.switch-computer.title"),
            i18n::text_for(i18n::Locale::English, "keymap.switch-computer.title"),
        );
        let (label, search_text) = bilingual_search(
            "palette.command.switch_computer",
            context.as_deref(),
            &extra,
        );
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("monitor.svg")),
            live: false,
            id: "switch-computer".into(),
            recent_key: "switch-computer".into(),
            label,
            context,
            shortcut: shortcut_label("switch-computer", settings),
            is_pill: true,
            is_checked: false,
            extras: Default::default(),
            destination: PaletteDestination::OpenScope(PaletteScope::SwitchComputer),
            search_text,
            order: 0,
        });
    }
    {
        let current_theme = theme_variant_label(ctx.active_variant);
        let context = crate::i18n::tf(
            "palette.context.themes_count",
            &[
                ("theme", current_theme.to_owned()),
                ("count", ThemeVariant::ALL.len().to_string()),
            ],
        );
        let (label, search_text) = bilingual_search(
            "palette.command.switch_theme",
            Some(&context),
            "color palette dark light appearance themes",
        );
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("palette.svg")),
            live: false,
            id: "switch-theme".into(),
            recent_key: "switch-theme".into(),
            label,
            context: Some(context),
            shortcut: None,
            is_pill: true,
            is_checked: false,
            extras: Default::default(),
            destination: PaletteDestination::OpenScope(PaletteScope::SwitchTheme),
            search_text,
            order: 0,
        });
    }
    if !is_remote {
        let page_count: usize = NAV_GROUPS.iter().map(|(_, panes)| panes.len()).sum();
        let context = crate::i18n::tf(
            "palette.context.settings_pages",
            &[("count", page_count.to_string())],
        );
        let (label, search_text) = bilingual_search(
            "palette.command.settings",
            Some(&context),
            "preferences configuration pages",
        );
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("settings.svg")),
            live: false,
            id: "settings".into(),
            recent_key: "settings".into(),
            label,
            context: Some(context),
            shortcut: None,
            is_pill: true,
            is_checked: false,
            extras: Default::default(),
            destination: PaletteDestination::OpenScope(PaletteScope::Settings),
            search_text,
            order: 0,
        });
    }

    // Appearance (5, or 4 on Windows/Linux)
    {
        let mode_label = crate::i18n::text(if ctx.active_variant.is_light() {
            "ui.light"
        } else {
            "ui.dark"
        })
        .to_owned();
        let (label, search_text) = bilingual_search(
            "palette.command.toggle_light_dark_mode",
            Some(&mode_label),
            "appearance theme light dark mode",
        );
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("sun-moon.svg")),
            live: false,
            id: "toggle-light-dark-mode".into(),
            recent_key: "toggle-light-dark-mode".into(),
            label,
            context: Some(mode_label),
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination: PaletteDestination::ToggleLightDarkMode,
            search_text,
            order: 0,
        });
    }
    {
        let (label, search_text) = bilingual_search(
            "palette.command.switch_to_dark_mode",
            None,
            "appearance dark theme",
        );
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("moon.svg")),
            live: false,
            id: "switch-to-dark-mode".into(),
            recent_key: "switch-to-dark-mode".into(),
            label,
            context: None,
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination: PaletteDestination::SwitchToDarkMode,
            search_text,
            order: 0,
        });
    }
    {
        let (label, search_text) = bilingual_search(
            "palette.command.switch_to_light_mode",
            None,
            "appearance light theme",
        );
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("sun.svg")),
            live: false,
            id: "switch-to-light-mode".into(),
            recent_key: "switch-to-light-mode".into(),
            label,
            context: None,
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination: PaletteDestination::SwitchToLightMode,
            search_text,
            order: 0,
        });
    }
    {
        let (label, search_text) = bilingual_search(
            "palette.command.use_system_mode",
            None,
            "appearance auto system theme",
        );
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("monitor.svg")),
            live: false,
            id: "use-system-mode".into(),
            recent_key: "use-system-mode".into(),
            label,
            context: None,
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination: PaletteDestination::UseSystemMode,
            search_text,
            order: 0,
        });
    }
    #[cfg(target_os = "macos")]
    {
        let material = crate::i18n::text(match settings.window_material {
            runner_app::appearance::WindowMaterial::Glass => "ui.glass",
            runner_app::appearance::WindowMaterial::Solid => "ui.solid",
        })
        .to_owned();
        let (label, search_text) = bilingual_search(
            "palette.command.toggle_window_material",
            Some(&material),
            "appearance glass solid vibrancy",
        );
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("layers.svg")),
            live: false,
            id: "toggle-window-material".into(),
            recent_key: "toggle-window-material".into(),
            label,
            context: Some(material),
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination: PaletteDestination::ToggleWindowMaterial,
            search_text,
            order: 0,
        });
    }

    // Terminal font size (3)
    let font_size_ctx = format!("{} px", settings.terminal_font_size);
    for (id, title_key, icon, destination, extra) in [
        (
            "increase-terminal-font-size",
            "palette.command.increase_terminal_font_size",
            "type.svg",
            PaletteDestination::IncreaseTerminalFontSize,
            "terminal text bigger larger zoom",
        ),
        (
            "decrease-terminal-font-size",
            "palette.command.decrease_terminal_font_size",
            "type.svg",
            PaletteDestination::DecreaseTerminalFontSize,
            "terminal text smaller zoom",
        ),
        (
            "reset-terminal-font-size",
            "palette.command.reset_terminal_font_size",
            "rotate-ccw.svg",
            PaletteDestination::ResetTerminalFontSize,
            "terminal text default 13",
        ),
    ] {
        let (label, search_text) = bilingual_search(title_key, Some(&font_size_ctx), extra);
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic(icon)),
            live: false,
            id: id.into(),
            recent_key: id.into(),
            label,
            context: Some(font_size_ctx.clone()),
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: Default::default(),
            destination,
            search_text,
            order: 0,
        });
    }

    // Zoom (3, Global keymap)
    let zoom_ctx = format!(
        "{}%",
        (normalize_zoom(settings.app_zoom) * 100.).round() as u16
    );
    for (id, icon, command) in [
        ("zoom-in", "zoom-in.svg", KeymapCommand::ZoomIn),
        ("zoom-out", "zoom-out.svg", KeymapCommand::ZoomOut),
        ("zoom-reset", "rotate-ccw.svg", KeymapCommand::ZoomReset),
    ] {
        if let Some(item) = keymap_item(
            id,
            PaletteGroup::Commands,
            icon,
            command,
            Some(zoom_ctx.clone()),
            "app scale zoom",
            settings,
        ) {
            items.push(item);
        }
    }

    // Workspace & Create (6, Global keymap)
    if remote_supports(&["catalog", "startChat"]) {
        let extra = format!(
            "new chat {} {}",
            i18n::text("ui.new_tab"),
            i18n::text_for(i18n::Locale::English, "ui.new_tab")
        );
        if let Some(item) = keymap_item(
            "new-chat",
            PaletteGroup::Commands,
            "message-square-plus.svg",
            KeymapCommand::NewTab,
            None,
            &extra,
            settings,
        ) {
            items.push(item);
        }
    }
    if remote_supports(&["startShell", "layout"]) {
        let extra = format!(
            "{} {}",
            i18n::text("ui.new_terminal_shell_drawer"),
            i18n::text_for(i18n::Locale::English, "ui.new_terminal_shell_drawer")
        );
        if let Some(item) = keymap_item(
            "new-terminal",
            PaletteGroup::Commands,
            "square-terminal.svg",
            KeymapCommand::NewTerminal,
            None,
            &extra,
            settings,
        ) {
            items.push(item);
        }
    }
    if remote_supports(&["catalog", "startMission"]) {
        if let Some(item) = keymap_item(
            "new-mission",
            PaletteGroup::Commands,
            "flag.svg",
            KeymapCommand::NewMission,
            None,
            "crew mission start",
            settings,
        ) {
            items.push(item);
        }
    }
    if remote_supports(&["createProject", "optionalProjectPath"])
        || remote_supports(&["folders", "createProject"])
    {
        let (label, search_text) = bilingual_search(
            "projects.new_project",
            None,
            "add create folder project sidebar",
        );
        items.push(PaletteItem {
            group: PaletteGroup::Commands,
            leading: PaletteLeading::Icon(ChatIcon::generic("folder-plus.svg")),
            live: false,
            id: "new-project".into(),
            recent_key: "new-project".into(),
            label,
            context: None,
            shortcut: None,
            is_pill: false,
            is_checked: false,
            extras: PaletteRowExtras::default(),
            destination: PaletteDestination::NewProject,
            search_text,
            order: 0,
        });
    }
    if let Some(item) = keymap_item(
        "new-window",
        PaletteGroup::Commands,
        "app-window.svg",
        KeymapCommand::NewWindow,
        None,
        "window",
        settings,
    ) {
        items.push(item);
    }
    if let Some(item) = keymap_item(
        "close-pane",
        PaletteGroup::Commands,
        "close.svg",
        KeymapCommand::CloseTab,
        None,
        "close pane tab",
        settings,
    ) {
        items.push(item);
    }
    if !is_remote {
        if let Some(item) = keymap_item(
            "open-settings",
            PaletteGroup::Commands,
            "settings.svg",
            KeymapCommand::OpenSettings,
            None,
            "preferences settings",
            settings,
        ) {
            items.push(item);
        }
    }

    // Panes & Sessions (6, Global keymap)
    for (id, icon, command, extra) in [
        (
            "split-pane-right",
            "columns-2.svg",
            KeymapCommand::SplitPaneRight,
            "split right side by side pane",
        ),
        (
            "split-pane-down",
            "rows-2.svg",
            KeymapCommand::SplitPaneDown,
            "split down stacked pane",
        ),
        (
            "toggle-maximize-pane",
            "maximize-2.svg",
            KeymapCommand::ToggleMaximizePane,
            "maximize restore pane",
        ),
        (
            "stop-session",
            "circle-stop.svg",
            KeymapCommand::StopFocusedSession,
            "stop focused chat session",
        ),
        (
            "resume-session",
            "circle-play.svg",
            KeymapCommand::ResumeFocusedSession,
            "resume focused chat session",
        ),
        (
            "toggle-session-info",
            "info.svg",
            KeymapCommand::ToggleSessionInfo,
            "session mission info popover",
        ),
    ] {
        if let Some(item) = keymap_item(
            id,
            PaletteGroup::Commands,
            icon,
            command,
            None,
            extra,
            settings,
        ) {
            items.push(item);
        }
    }

    // Navigation & View
    if let Some(pinned) = ctx.pin_state {
        if remote_supports(&["pin"]) {
            let title_key = if pinned {
                "palette.command.unpin_tab"
            } else {
                "keymap.pin-tab.title"
            };
            let icon = if pinned { "pin-off.svg" } else { "pin.svg" };
            let extra = format!(
                "{} {} {} {} pin unpin tab mission left sidebar",
                crate::i18n::text("keymap.pin-tab.title"),
                i18n::text_for(i18n::Locale::English, "keymap.pin-tab.title"),
                crate::i18n::text("palette.command.unpin_tab"),
                i18n::text_for(i18n::Locale::English, "palette.command.unpin_tab"),
            );
            let (label, search_text) = bilingual_search(title_key, None, &extra);
            items.push(PaletteItem {
                group: PaletteGroup::Commands,
                leading: PaletteLeading::Icon(ChatIcon::generic(icon)),
                live: false,
                id: "pin-tab".into(),
                recent_key: "pin-tab".into(),
                label,
                context: None,
                shortcut: shortcut_label("pin-tab", settings),
                is_pill: false,
                is_checked: false,
                extras: Default::default(),
                destination: PaletteDestination::KeymapAction(KeymapCommand::PinTab),
                search_text,
                order: 0,
            });
        }
    }
    if ctx.right_sidebar.toggle {
        if let Some(mut item) = keymap_item(
            "toggle-right-sidebar",
            PaletteGroup::Commands,
            "panel-right-open.svg",
            KeymapCommand::ToggleRightSidebar,
            None,
            "right sidebar collapse open panel files pane",
            settings,
        ) {
            if ctx.right_sidebar.toggle_is_files_pane {
                let label = crate::i18n::text("ui.toggle_files_pane").to_owned();
                let en_label = i18n::text_for(i18n::Locale::English, "ui.toggle_files_pane");
                item.search_text =
                    format!("{} {label} {en_label}", item.search_text).to_lowercase();
                item.label = label;
                item.shortcut = None;
            }
            items.push(item);
        }
    }
    if ctx.right_sidebar.show_files {
        if let Some(item) = keymap_item(
            "show-files",
            PaletteGroup::Commands,
            "files.svg",
            KeymapCommand::ShowFiles,
            None,
            "right sidebar files tree explorer",
            settings,
        ) {
            items.push(item);
        }
    }
    if ctx.right_sidebar.show_changes {
        if let Some(item) = keymap_item(
            "show-changes",
            PaletteGroup::Commands,
            "git-compare.svg",
            KeymapCommand::ShowChanges,
            None,
            "right sidebar changes git diff",
            settings,
        ) {
            items.push(item);
        }
    }
    if !is_remote && ctx.right_sidebar.search_files {
        if let Some(item) = keymap_item(
            "search-files",
            PaletteGroup::Commands,
            "folder-search.svg",
            KeymapCommand::SearchFiles,
            None,
            "find files right sidebar",
            settings,
        ) {
            items.push(item);
        }
    }
    if let Some(item) = keymap_item(
        "toggle-sidebar",
        PaletteGroup::Commands,
        "panel-left-open.svg",
        KeymapCommand::ToggleSidebar,
        None,
        "collapse expand sidebar",
        settings,
    ) {
        items.push(item);
    }
    if let Some(item) = keymap_item(
        "switch-sidebar-view",
        PaletteGroup::Commands,
        "list-filter.svg",
        KeymapCommand::SwitchSidebarView,
        None,
        "projects active sidebar view",
        settings,
    ) {
        items.push(item);
    }
    if !is_remote {
        if let Some(item) = keymap_item(
            "page-previous",
            PaletteGroup::Commands,
            "chevron-left.svg",
            KeymapCommand::NavigatePreviousPage,
            None,
            "back previous page",
            settings,
        ) {
            items.push(item);
        }
        if let Some(item) = keymap_item(
            "page-next",
            PaletteGroup::Commands,
            "chevron-right.svg",
            KeymapCommand::NavigateNextPage,
            None,
            "forward next page",
            settings,
        ) {
            items.push(item);
        }
    }

    // App & CLI (4, local only)
    if !is_remote {
        {
            let (label, search_text) = bilingual_search(
                "ui.check_for_updates_action",
                None,
                "check for updates upgrade version",
            );
            items.push(PaletteItem {
                group: PaletteGroup::Commands,
                leading: PaletteLeading::Icon(ChatIcon::generic("refresh-cw.svg")),
                live: false,
                id: "check-for-updates".into(),
                recent_key: "check-for-updates".into(),
                label,
                context: None,
                shortcut: None,
                is_pill: false,
                is_checked: false,
                extras: Default::default(),
                destination: PaletteDestination::CheckForUpdates,
                search_text,
                order: 0,
            });
        }

        if ctx.update_visible {
            let (label, search_text) = bilingual_search(
                "ui.show_runner_update",
                ctx.update_version.as_deref(),
                "update upgrade download install restart",
            );
            items.push(PaletteItem {
                group: PaletteGroup::Commands,
                leading: PaletteLeading::Icon(ChatIcon::generic("circle-arrow-down.svg")),
                live: false,
                id: "show-update".into(),
                recent_key: "show-update".into(),
                label,
                context: ctx.update_version.clone(),
                shortcut: None,
                is_pill: false,
                is_checked: false,
                extras: Default::default(),
                destination: PaletteDestination::ShowUpdate,
                search_text,
                order: 0,
            });
        }

        match ctx.command_status.map(|status| &status.state) {
            Some(RunnerCommandState::Installed | RunnerCommandState::Shadowed) => {
                let extra = format!(
                    "{} {}",
                    i18n::text("ui.uninstall_runner_command_cli_path"),
                    i18n::text_for(
                        i18n::Locale::English,
                        "ui.uninstall_runner_command_cli_path"
                    )
                );
                let (label, search_text) =
                    bilingual_search("ui.uninstall_runner_command", None, &extra);
                items.push(PaletteItem {
                    group: PaletteGroup::Commands,
                    leading: PaletteLeading::Icon(ChatIcon::generic("terminal.svg")),
                    live: false,
                    id: "uninstall-runner-command".into(),
                    recent_key: "uninstall-runner-command".into(),
                    label,
                    context: None,
                    shortcut: None,
                    is_pill: false,
                    is_checked: false,
                    extras: Default::default(),
                    destination: PaletteDestination::UninstallRunnerCommand,
                    search_text,
                    order: 0,
                });
            }
            Some(RunnerCommandState::NotInstalled) => {
                let extra = format!(
                    "{} {}",
                    i18n::text("ui.install_runner_command_cli_path"),
                    i18n::text_for(i18n::Locale::English, "ui.install_runner_command_cli_path")
                );
                let (label, search_text) =
                    bilingual_search("ui.install_runner_command", None, &extra);
                items.push(PaletteItem {
                    group: PaletteGroup::Commands,
                    leading: PaletteLeading::Icon(ChatIcon::generic("terminal.svg")),
                    live: false,
                    id: "install-runner-command".into(),
                    recent_key: "install-runner-command".into(),
                    label,
                    context: None,
                    shortcut: None,
                    is_pill: false,
                    is_checked: false,
                    extras: Default::default(),
                    destination: PaletteDestination::InstallRunnerCommand,
                    search_text,
                    order: 0,
                });
            }
            _ => {}
        }
    }

    for (order, item) in items.iter_mut().enumerate() {
        item.order = order;
    }
    items
}

pub(crate) fn switch_computer_items(
    signed_in: bool,
    all_hosts: Option<&crate::surfaces::remote_client::SwitchAllHostsEntry>,
    entries: &[crate::surfaces::remote_client::SwitchComputerEntry],
) -> Vec<PaletteItem> {
    let hint = crate::i18n::text(if cfg!(target_os = "macos") {
        "palette.hint.new_window_mac"
    } else {
        "palette.hint.new_window_win"
    })
    .to_owned();
    let mut items = Vec::with_capacity(entries.len() + usize::from(all_hosts.is_some()) + 1);
    let mut order = 0usize;
    if let Some(all_hosts) = all_hosts {
        let context = crate::i18n::tf(
            "client.all_hosts_subtitle",
            &[("count", all_hosts.online_count.to_string())],
        );
        let (label, search_text) = bilingual_search(
            "ui.all_hosts",
            Some(&context),
            "all hosts multi-host sidebar computers",
        );
        let leading = if all_hosts.active {
            PaletteLeading::AccentIcon("layers.svg")
        } else {
            PaletteLeading::Icon(ChatIcon::generic("layers.svg"))
        };
        items.push(PaletteItem {
            group: PaletteGroup::Computers,
            leading,
            live: false,
            id: "all-hosts".into(),
            recent_key: "switch-computer".into(),
            label,
            context: Some(context),
            shortcut: None,
            is_pill: false,
            is_checked: all_hosts.active,
            extras: Default::default(),
            destination: PaletteDestination::SelectAllHosts,
            search_text,
            order,
        });
        order += 1;
    }
    for entry in entries {
        let leading = if entry.current {
            PaletteLeading::AccentIcon(entry.glyph)
        } else {
            PaletteLeading::Icon(ChatIcon::generic(entry.glyph))
        };
        let context = if entry.viewing {
            crate::i18n::tf(
                "palette.context.computer_viewing",
                &[("detail", entry.detail.clone())],
            )
        } else {
            entry.detail.clone()
        };
        let search_text = format!(
            "{} {} {} {}",
            entry.computer.name,
            context,
            entry.computer.info.hostname,
            if entry.computer.is_self {
                "this computer local"
            } else {
                ""
            }
        )
        .to_lowercase();
        items.push(PaletteItem {
            group: PaletteGroup::Computers,
            leading,
            live: false,
            id: format!("computer-{}", entry.computer.id),
            recent_key: "switch-computer".into(),
            label: entry.computer.name.clone(),
            context: Some(context),
            shortcut: None,
            is_pill: false,
            is_checked: entry.current,
            extras: PaletteRowExtras {
                active_hint: (!entry.offline).then(|| hint.clone()),
                is_locked: entry.unpaired,
                has_attention: entry.attention,
                dimmed: entry.offline,
            },
            destination: PaletteDestination::SelectComputer(entry.computer.id.clone()),
            search_text,
            order,
        });
        order += 1;
    }
    let _ = signed_in;
    let (label, search_text) = bilingual_search(
        "client.remote_access_settings",
        None,
        "remote access settings lan relay pair",
    );
    items.push(PaletteItem {
        group: PaletteGroup::SwitchComputerSettings,
        leading: PaletteLeading::Icon(ChatIcon::generic("sliders-horizontal.svg")),
        live: false,
        id: "remote-access-settings".into(),
        recent_key: "settings".into(),
        label,
        context: None,
        shortcut: None,
        is_pill: false,
        is_checked: false,
        extras: Default::default(),
        destination: PaletteDestination::OpenThisComputerSettings(SettingsPane::Remote),
        search_text,
        order: 0,
    });
    items
}

pub(crate) fn switch_theme_items(
    settings: &AppSettings,
    persisted_variant: ThemeVariant,
    preview_variant: Option<ThemeVariant>,
) -> Vec<PaletteItem> {
    let mut items = Vec::with_capacity(DarkTheme::ALL.len() + LightTheme::ALL.len());
    let mut order = 0usize;

    for dark in DarkTheme::ALL {
        let variant = dark.variant();
        let is_active = variant == persisted_variant;
        let is_previewing = preview_variant == Some(variant) && !is_active;
        let is_saved_other = persisted_variant.is_light() && dark == settings.dark_app_theme;
        let context = if is_previewing {
            Some(crate::i18n::text("palette.theme.previewing").to_owned())
        } else if is_active {
            Some(crate::i18n::text("palette.theme.active").to_owned())
        } else if is_saved_other {
            Some(crate::i18n::text("palette.theme.saved_dark").to_owned())
        } else {
            None
        };
        let status_search = if is_active {
            format!(
                "{} {}",
                crate::i18n::text("palette.theme.active"),
                i18n::text_for(i18n::Locale::English, "palette.theme.active")
            )
        } else if is_saved_other {
            format!(
                "{} {}",
                crate::i18n::text("palette.theme.saved_dark"),
                i18n::text_for(i18n::Locale::English, "palette.theme.saved_dark")
            )
        } else {
            String::new()
        };
        let label = dark.label().to_owned();
        let search_text = format!(
            "{label} {} dark theme {} {status_search}",
            dark.key(),
            crate::i18n::text("palette.heading.dark_themes")
        )
        .to_lowercase();
        items.push(PaletteItem {
            group: PaletteGroup::DarkThemes,
            leading: PaletteLeading::ThemeSwatch(variant),
            live: false,
            id: format!("theme-{}", dark.key()),
            recent_key: format!("theme-{}", dark.key()),
            label,
            context,
            shortcut: None,
            is_pill: false,
            is_checked: is_active,
            extras: Default::default(),
            destination: PaletteDestination::ApplyDarkTheme(dark),
            search_text,
            order,
        });
        order += 1;
    }

    for light in LightTheme::ALL {
        let variant = light.variant();
        let is_active = variant == persisted_variant;
        let is_previewing = preview_variant == Some(variant) && !is_active;
        let is_saved_other = !persisted_variant.is_light() && light == settings.light_app_theme;
        let context = if is_previewing {
            Some(crate::i18n::text("palette.theme.previewing").to_owned())
        } else if is_active {
            Some(crate::i18n::text("palette.theme.active").to_owned())
        } else if is_saved_other {
            Some(crate::i18n::text("palette.theme.saved_light").to_owned())
        } else {
            None
        };
        let status_search = if is_active {
            format!(
                "{} {}",
                crate::i18n::text("palette.theme.active"),
                i18n::text_for(i18n::Locale::English, "palette.theme.active")
            )
        } else if is_saved_other {
            format!(
                "{} {}",
                crate::i18n::text("palette.theme.saved_light"),
                i18n::text_for(i18n::Locale::English, "palette.theme.saved_light")
            )
        } else {
            String::new()
        };
        let label = light.label().to_owned();
        let search_text = format!(
            "{label} {} light theme {} {status_search}",
            light.key(),
            crate::i18n::text("palette.heading.light_themes")
        )
        .to_lowercase();
        items.push(PaletteItem {
            group: PaletteGroup::LightThemes,
            leading: PaletteLeading::ThemeSwatch(variant),
            live: false,
            id: format!("theme-{}", light.key()),
            recent_key: format!("theme-{}", light.key()),
            label,
            context,
            shortcut: None,
            is_pill: false,
            is_checked: is_active,
            extras: Default::default(),
            destination: PaletteDestination::ApplyLightTheme(light),
            search_text,
            order,
        });
        order += 1;
    }

    items
}

fn settings_group_for_key(group_key: &str) -> PaletteGroup {
    match group_key {
        "ui.app" => PaletteGroup::SettingsApp,
        "ui.panes" => PaletteGroup::SettingsPanes,
        "ui.integrations" => PaletteGroup::SettingsIntegrations,
        "ui.remote" => PaletteGroup::SettingsRemote,
        _ => PaletteGroup::SettingsSystem,
    }
}

fn settings_context_key(pane: SettingsPane) -> &'static str {
    match pane {
        SettingsPane::General => "palette.settings.general",
        SettingsPane::Appearance => "palette.settings.appearance",
        SettingsPane::Sidebar => "palette.settings.sidebar",
        SettingsPane::Notifications => "palette.settings.notifications",
        SettingsPane::Terminal => "palette.settings.terminal",
        SettingsPane::Shortcuts => "palette.settings.shortcuts",
        SettingsPane::Archived => "palette.settings.archived",
        SettingsPane::Files => "palette.settings.files",
        SettingsPane::Agents | SettingsPane::Skills | SettingsPane::Mcp => {
            "palette.settings.agents"
        }
        SettingsPane::Usage => "palette.settings.usage",
        SettingsPane::Account => "palette.settings.account",
        SettingsPane::Remote => "palette.settings.remote",
        SettingsPane::Privacy => "palette.settings.privacy",
        SettingsPane::Updates => "palette.settings.updates",
        SettingsPane::About => "palette.settings.about",
    }
}

pub(crate) fn settings_items(ready_update_version: Option<&str>) -> Vec<PaletteItem> {
    let mut items = Vec::with_capacity(15);
    let mut order = 0usize;
    for (group_key, panes) in NAV_GROUPS {
        let group = settings_group_for_key(group_key);
        let group_localized = crate::i18n::text(group_key);
        let group_english = crate::i18n::text_for(i18n::Locale::English, group_key);
        for &pane in *panes {
            let label = pane.label().to_owned();
            let en_label = pane.label_for(i18n::Locale::English);
            let ctx_key = settings_context_key(pane);
            let context = if pane == SettingsPane::Updates {
                ready_update_version.map_or_else(
                    || crate::i18n::text(ctx_key).to_owned(),
                    |version| {
                        crate::i18n::tf(
                            "palette.settings.updates_ready",
                            &[("version", version.to_owned())],
                        )
                    },
                )
            } else {
                crate::i18n::text(ctx_key).to_owned()
            };
            let en_context = crate::i18n::text_for(i18n::Locale::English, ctx_key);
            let mut search_parts = vec![
                label.clone(),
                en_label.to_owned(),
                context.clone(),
                en_context.to_owned(),
                group_localized.to_owned(),
                group_english.to_owned(),
                pane.key().to_owned(),
            ];
            for term_key in pane.search_term_keys() {
                search_parts.push(crate::i18n::text(term_key).to_owned());
                search_parts
                    .push(crate::i18n::text_for(i18n::Locale::English, term_key).to_owned());
            }
            items.push(PaletteItem {
                group,
                leading: PaletteLeading::Icon(ChatIcon::generic(pane.icon())),
                live: false,
                id: format!("settings-{}", pane.key()),
                recent_key: format!("settings-{}", pane.key()),
                label,
                context: Some(context),
                shortcut: None,
                is_pill: false,
                is_checked: false,
                extras: Default::default(),
                destination: PaletteDestination::SettingsPage(pane),
                search_text: search_parts.join(" ").to_lowercase(),
                order,
            });
            order += 1;
        }
    }
    items
}
