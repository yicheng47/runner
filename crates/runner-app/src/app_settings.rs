use runner_core::protocol::model::Runtime;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use gpui::{font, Font, FontFallbacks};
use runner_terminal::palette::TerminalPalette;
use serde::{Deserialize, Serialize};

use crate::keymap::{self, KeymapOverrides};
use crate::theme::{DarkTheme, LightTheme, ThemeIntent, ThemeVariant};

pub const SIDEBAR_MIN: f32 = 220.;
pub const SIDEBAR_MAX: f32 = 480.;
pub const SIDEBAR_DEFAULT: f32 = 240.;
pub const ZOOM_STEPS: [f32; 15] = [
    0.6, 0.7, 0.8, 0.9, 1., 1.1, 1.2, 1.3, 1.4, 1.5, 1.6, 1.7, 1.8, 1.9, 2.,
];
pub const TERMINAL_FONT_SIZE_MIN: u16 = 8;
pub const TERMINAL_FONT_SIZE_MAX: u16 = 32;
pub const TERMINAL_FONT_SIZE_DEFAULT: u16 = 13;
pub const TERMINAL_LINE_HEIGHT_MIN: f32 = 1.0;
pub const TERMINAL_LINE_HEIGHT_MAX: f32 = 1.6;
pub const TERMINAL_LINE_HEIGHT_DEFAULT: f32 = 1.4;
pub const TERMINAL_SCROLLBACK_PRESETS: [usize; 5] = [1_000, 5_000, 10_000, 25_000, 50_000];
pub const TERMINAL_SCROLLBACK_DEFAULT: usize = 10_000;
pub const CHAT_PANEL_MIN: f32 = 200.;
pub const CHAT_PANEL_MAX: f32 = 480.;
pub const CHAT_PANEL_DEFAULT: f32 = 300.;
pub const MISSION_RAIL_MIN: f32 = 200.;
pub const MISSION_RAIL_MAX: f32 = 480.;
pub const MISSION_RAIL_DEFAULT: f32 = 300.;
pub const FILE_VIEWER_MIN: f32 = 200.;
pub const FILE_VIEWER_MAX: f32 = 1200.;
pub const FILE_VIEWER_DEFAULT: f32 = 460.;
pub const FILE_TREE_MIN: f32 = 160.;
pub const FILE_TREE_MAX: f32 = 480.;
pub const FILE_TREE_DEFAULT: f32 = 240.;
pub const PALETTE_RECENTS_LIMIT: usize = 20;

/// The terminal palette for the resolved app variant.
pub fn terminal_palette(_settings: &AppSettings, variant: ThemeVariant) -> TerminalPalette {
    variant.terminal_palette()
}

pub fn configure_terminal(
    terminal: &runner_terminal::terminal::TerminalMirror,
    settings: &AppSettings,
) {
    use runner_terminal::CursorShape;
    let cursor = match settings.terminal_cursor_style {
        TerminalCursorStyle::Block => CursorShape::Block,
        TerminalCursorStyle::Underline => CursorShape::Underline,
        TerminalCursorStyle::Bar => CursorShape::Beam,
    };
    terminal.configure(
        settings.terminal_scrollback_lines,
        cursor,
        settings.terminal_cursor_blink,
    );
}

/// The UI typeface is pinned to the bundled Inter (`assets/fonts/Inter-*.ttf`);
/// a legacy `appFontFamily` key in `ui-settings.json` is ignored on load.
pub fn app_font() -> Font {
    let mut font = font(crate::terminal::fonts::BUNDLED_UI_FONT);
    font.fallbacks = Some(FontFallbacks::from_fonts(
        runner_app::platform_fonts::APP_FONT_FALLBACKS
            .iter()
            .map(|family| (*family).to_owned())
            .collect(),
    ));
    font
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct TerminalFontFamily(String);

impl Default for TerminalFontFamily {
    fn default() -> Self {
        Self(crate::terminal::fonts::BUNDLED_FONT.to_owned())
    }
}

impl<'de> Deserialize<'de> for TerminalFontFamily {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let family = String::deserialize(deserializer)?;
        Ok(Self::new(match family.as_str() {
            "JetBrains Mono" | "Meslo Nerd Font" => crate::terminal::fonts::BUNDLED_FONT,
            "Menlo" => runner_app::theme::SYSTEM_MONOSPACE_FONT,
            _ => &family,
        }))
    }
}

pub const TERMINAL_FALLBACK_FONTS_MAX: usize = 8;

/// Trims family names, drops blanks, keeps the first occurrence of each family,
/// and caps the ordered list at [`TERMINAL_FALLBACK_FONTS_MAX`]. Normalization
/// runs before the cap so dropped blanks or duplicates never push valid entries
/// out of range.
pub fn normalize_terminal_fallback_font_families(
    families: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let mut normalized = Vec::new();
    for family in families {
        let trimmed = family.trim();
        if trimmed.is_empty() || normalized.iter().any(|existing| existing == trimmed) {
            continue;
        }
        normalized.push(trimmed.to_owned());
        if normalized.len() == TERMINAL_FALLBACK_FONTS_MAX {
            break;
        }
    }
    normalized
}

fn deserialize_null_default_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

/// Reserved `.` families, macOS PingFang families (#730), and bundled
/// in-memory-only families (`JetBrainsMono Nerd Font Mono`, plus `Inter` on
/// macOS and Windows where `add_fonts` adds it to `all_font_names()` without
/// making it resolvable in platform fallback cascades, #1154) are excluded
/// consistently from both the fallback picker and the resolver.
pub(crate) fn terminal_fallback_is_supported(family: &str) -> bool {
    !family.starts_with('.')
        && family != crate::terminal::fonts::BUNDLED_FONT
        && (!cfg!(target_os = "macos") || !family.starts_with("PingFang"))
        && (!cfg!(any(target_os = "macos", windows))
            || family != crate::terminal::fonts::BUNDLED_UI_FONT)
}

impl TerminalFontFamily {
    pub fn new(family: impl Into<String>) -> Self {
        Self(family.into())
    }

    pub fn family(&self) -> &str {
        &self.0
    }

    pub fn font(&self, cx: &gpui::App) -> Font {
        let available = crate::terminal::fonts::FontFamilyCache::loaded(cx)
            .is_some_and(|families| families.all.contains(&self.0));
        self.resolved_font(available)
    }

    /// The terminal's ordinary text font chain: primary font first (or bundled
    /// JetBrains Mono when unavailable), then installed supported user fallback
    /// families in configured order, then the existing platform fallbacks.
    /// Does not insert bundled JetBrains Mono as an automatic fallback step for
    /// custom primary fonts; missing Nerd Font / Powerline icons use
    /// [`Self::terminal_icon_font`] instead.
    pub fn terminal_text_font(&self, fallbacks: &[String], cx: &gpui::App) -> Font {
        let families = crate::terminal::fonts::FontFamilyCache::loaded(cx);
        let available = families.is_some_and(|families| families.all.contains(&self.0));
        let installed: Vec<&str> = match families {
            Some(loaded) => fallbacks
                .iter()
                .map(String::as_str)
                .filter(|family| loaded.all.iter().any(|name| name == family))
                .collect(),
            None => Vec::new(),
        };
        self.resolved_terminal_text_font(&installed, available)
    }

    /// The terminal's icon fallback chain for missing Nerd Font and Powerline
    /// icons when a custom installed primary font is active. Returns `None`
    /// when the resolved primary is already the bundled face.
    pub fn terminal_icon_font(&self, fallbacks: &[String], cx: &gpui::App) -> Option<Font> {
        let families = crate::terminal::fonts::FontFamilyCache::loaded(cx);
        let available = families.is_some_and(|families| families.all.contains(&self.0));
        let installed: Vec<&str> = match families {
            Some(loaded) => fallbacks
                .iter()
                .map(String::as_str)
                .filter(|family| loaded.all.iter().any(|name| name == family))
                .collect(),
            None => Vec::new(),
        };
        self.resolved_terminal_icon_font(&installed, available)
    }

    fn normalized_terminal_fallbacks<'a>(
        &self,
        fallbacks: &[&'a str],
        available: bool,
    ) -> Vec<&'a str> {
        let primary = if available {
            self.0.as_str()
        } else {
            crate::terminal::fonts::BUNDLED_FONT
        };
        let mut normalized = Vec::new();
        for family in fallbacks {
            let trimmed = family.trim();
            if trimmed.is_empty()
                || trimmed == primary
                || !terminal_fallback_is_supported(trimmed)
                || normalized.contains(&trimmed)
            {
                continue;
            }
            normalized.push(trimmed);
            if normalized.len() == TERMINAL_FALLBACK_FONTS_MAX {
                break;
            }
        }
        normalized
    }

    fn resolved_terminal_text_font(&self, fallbacks: &[&str], available: bool) -> Font {
        let primary = if available {
            self.0.as_str()
        } else {
            crate::terminal::fonts::BUNDLED_FONT
        };
        let user_fallbacks = self.normalized_terminal_fallbacks(fallbacks, available);
        let mut chain: Vec<String> = user_fallbacks
            .iter()
            .map(|family| (*family).to_owned())
            .collect();
        chain.extend(
            runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                .iter()
                .filter(|platform| **platform != primary && !user_fallbacks.contains(*platform))
                .map(|family| (*family).to_owned()),
        );
        let mut font = font(primary.to_owned());
        font.fallbacks = Some(FontFallbacks::from_fonts(chain));
        font
    }

    fn resolved_terminal_icon_font(&self, fallbacks: &[&str], available: bool) -> Option<Font> {
        if !available || self.0 == crate::terminal::fonts::BUNDLED_FONT {
            return None;
        }
        let user_fallbacks = self.normalized_terminal_fallbacks(fallbacks, available);
        let mut chain = vec![crate::terminal::fonts::BUNDLED_FONT.to_owned()];
        chain.extend(user_fallbacks.iter().map(|family| (*family).to_owned()));
        chain.extend(
            runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                .iter()
                .filter(|platform| **platform != self.0 && !user_fallbacks.contains(*platform))
                .map(|family| (*family).to_owned()),
        );
        let mut font = font(self.0.clone());
        font.fallbacks = Some(FontFallbacks::from_fonts(chain));
        Some(font)
    }

    fn resolved_font(&self, available: bool) -> Font {
        let mut font = font(if available {
            self.0.clone()
        } else {
            crate::terminal::fonts::BUNDLED_FONT.to_owned()
        });
        font.fallbacks = Some(FontFallbacks::from_fonts(
            std::iter::once(crate::terminal::fonts::BUNDLED_FONT)
                .chain(
                    runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                        .iter()
                        .copied(),
                )
                .map(str::to_owned)
                .collect(),
        ));
        font
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TerminalCursorStyle {
    #[default]
    Block,
    Underline,
    Bar,
}

/// How a Markdown file opens in the viewer; the `</>` button switches a tab
/// between the two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarkdownOpenAs {
    Source,
    #[default]
    #[serde(other)]
    Rendered,
}

impl MarkdownOpenAs {
    pub const ALL: [Self; 2] = [Self::Rendered, Self::Source];

    pub fn key(self) -> &'static str {
        match self {
            Self::Rendered => "rendered",
            Self::Source => "source",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == value)
    }
}

/// How changed files render in Changes and Files' in-place diff; remembered in
/// `ui-settings.json` and shared between both surfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiffViewMode {
    Split,
    #[default]
    #[serde(other)]
    Unified,
}

/// Where ⌘-click (Ctrl-click on Windows and Linux) on a file path in a terminal
/// opens files the preview can show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileLinkOpenIn {
    Editor,
    #[default]
    #[serde(other)]
    Preview,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileLinkEditor {
    #[default]
    DefaultApp,
    Zed,
    #[serde(rename = "vscode")]
    VsCode,
    Cursor,
}

impl FileLinkEditor {
    pub const ALL: [Self; 4] = [Self::DefaultApp, Self::Zed, Self::VsCode, Self::Cursor];
    pub const MENU_ORDER: [Self; 4] = [Self::Zed, Self::VsCode, Self::Cursor, Self::DefaultApp];

    pub fn key(self) -> &'static str {
        match self {
            Self::DefaultApp => "default-app",
            Self::Zed => "zed",
            Self::VsCode => "vscode",
            Self::Cursor => "cursor",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|editor| editor.key() == value)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DefaultApp => crate::i18n::text("ui.default_app"),
            Self::Zed => "Zed",
            Self::VsCode => "VS Code",
            Self::Cursor => "Cursor",
        }
    }

    /// The command-line launcher the editor ships, when it opens through one.
    pub fn cli(self) -> Option<&'static str> {
        match self {
            Self::Zed => Some("zed"),
            Self::VsCode => Some("code"),
            Self::Cursor => Some("cursor"),
            Self::DefaultApp => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationSettings {
    pub chats: ChatNotifications,
    pub missions: MissionNotifications,
    pub usage: UsageNotifications,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatNotifications {
    pub input: bool,
    pub finished: bool,
    pub failed: bool,
}

impl Default for ChatNotifications {
    fn default() -> Self {
        Self {
            input: true,
            finished: true,
            failed: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MissionNotifications {
    pub question: bool,
    pub input: bool,
    pub idle: bool,
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UsageNotifications {
    pub near_limit: bool,
    pub threshold: u8,
    pub alerted: Vec<UsageAlertPeriod>,
}
impl Default for UsageNotifications {
    fn default() -> Self {
        Self {
            near_limit: true,
            threshold: 80,
            alerted: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageAlertPeriod {
    pub runtime: runner_core::Runtime,
    pub account: String,
    pub window: String,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UsageSettings {
    pub sidebar: bool,
    pub codex: bool,
    pub claude_code: bool,
    pub antigravity: bool,
    pub five_hour: bool,
}
impl Default for UsageSettings {
    fn default() -> Self {
        Self {
            sidebar: true,
            codex: true,
            claude_code: true,
            antigravity: true,
            five_hour: true,
        }
    }
}
impl UsageSettings {
    pub fn shows(&self, runtime: runner_core::Runtime) -> bool {
        match runtime {
            runner_core::Runtime::Codex => self.codex,
            runner_core::Runtime::ClaudeCode => self.claude_code,
            runner_core::Runtime::Antigravity => self.antigravity,
            _ => false,
        }
    }
    pub fn badge(&self, runtime: runner_core::Runtime) -> bool {
        self.sidebar && self.shows(runtime)
    }
    pub fn sidebar_runtimes(&self) -> Vec<runner_core::Runtime> {
        runner_core::Runtime::ALL
            .into_iter()
            .filter(|runtime| self.badge(*runtime))
            .collect()
    }
    pub fn checks(&self, runtime: runner_core::Runtime, alert: bool) -> bool {
        self.badge(runtime) || alert
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PresetKind {
    #[default]
    Projects,
    Active,
    AllHosts,
}

impl PresetKind {
    pub const ALL: [Self; 3] = [Self::Projects, Self::Active, Self::AllHosts];

    pub const fn is_single_host(self) -> bool {
        matches!(self, Self::Projects | Self::Active)
    }

    pub const fn available(self, has_paired_computers: bool) -> bool {
        self.is_single_host() || has_paired_computers
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Projects => "projects",
            Self::Active => "active",
            Self::AllHosts => "all-hosts",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Projects => "folder.svg",
            Self::Active => "activity.svg",
            Self::AllHosts => "monitor.svg",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Projects => crate::i18n::text("ui.projects"),
            Self::Active => crate::i18n::text("ui.active"),
            Self::AllHosts => crate::i18n::text("ui.all_hosts"),
        }
    }

    pub const fn supports_roles_section(self) -> bool {
        matches!(self, Self::Active)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SidebarSelection {
    View(PresetKind),
    Crews,
    Roles,
}

impl Default for SidebarSelection {
    fn default() -> Self {
        Self::View(PresetKind::Projects)
    }
}

impl SidebarSelection {
    pub fn icon(self) -> &'static str {
        match self {
            Self::View(preset) => preset.icon(),
            Self::Crews => "users.svg",
            Self::Roles => "user.svg",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::View(preset) => preset.label(),
            Self::Crews => crate::i18n::text("ui.crews"),
            Self::Roles => crate::i18n::text("ui.roles"),
        }
    }

    pub fn is_team(self) -> bool {
        matches!(self, Self::Crews | Self::Roles)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StatusFlags {
    pub running: bool,
    pub attention: bool,
    pub stopped: bool,
}

impl Default for StatusFlags {
    fn default() -> Self {
        Self::all()
    }
}

impl StatusFlags {
    pub const fn all() -> Self {
        Self {
            running: true,
            attention: true,
            stopped: true,
        }
    }

    pub const fn active() -> Self {
        Self {
            running: true,
            attention: true,
            stopped: false,
        }
    }

    pub const fn is_all(self) -> bool {
        self.running && self.attention && self.stopped
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostScope {
    #[default]
    AllConnected,
    Specific(Vec<String>),
}

impl HostScope {
    pub fn includes(&self, computer_id: &str) -> bool {
        match self {
            Self::AllConnected => true,
            Self::Specific(ids) => ids.iter().any(|id| id == computer_id),
        }
    }

    pub fn normalize(&mut self) {
        if let Self::Specific(ids) = self {
            let mut normalized = Vec::with_capacity(ids.len());
            for id in ids.drain(..) {
                let trimmed = id.trim();
                if trimmed.is_empty() || normalized.iter().any(|existing| existing == trimmed) {
                    continue;
                }
                normalized.push(trimmed.to_owned());
            }
            *ids = normalized;
        }
    }

    pub fn toggle_host(&mut self, computer_id: &str, eligible_ids: &[String]) -> bool {
        let computer_id = computer_id.trim();
        if computer_id.is_empty() {
            return false;
        }
        match self {
            Self::AllConnected => {
                let remaining = eligible_ids
                    .iter()
                    .filter(|id| id.as_str() != computer_id)
                    .cloned()
                    .collect();
                *self = Self::Specific(remaining);
                true
            }
            Self::Specific(ids) => {
                if let Some(pos) = ids.iter().position(|id| id == computer_id) {
                    ids.remove(pos);
                } else {
                    ids.push(computer_id.to_owned());
                }
                true
            }
        }
    }

    pub fn exclude_host(&mut self, computer_id: &str, eligible_ids: &[String]) -> bool {
        let computer_id = computer_id.trim();
        if computer_id.is_empty() {
            return false;
        }
        match self {
            Self::AllConnected => {
                let remaining = eligible_ids
                    .iter()
                    .filter(|id| id.as_str() != computer_id)
                    .cloned()
                    .collect();
                *self = Self::Specific(remaining);
                true
            }
            Self::Specific(ids) => {
                let before = ids.len();
                ids.retain(|id| id != computer_id);
                ids.len() != before
            }
        }
    }
}

fn deserialize_host_scope<'de, D>(deserializer: D) -> Result<HostScope, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let Some(value) = value else {
        return Ok(HostScope::AllConnected);
    };
    let mut scope = serde_json::from_value::<HostScope>(value).unwrap_or_default();
    scope.normalize();
    Ok(scope)
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SidebarViewSerde {
    preset: PresetKind,
    enabled: bool,
    pinned_section: Option<bool>,
    roles_section: Option<bool>,
    statuses: Option<StatusFlags>,
    #[serde(default, deserialize_with = "deserialize_host_scope")]
    hosts: HostScope,
}

impl Default for SidebarViewSerde {
    fn default() -> Self {
        Self {
            preset: PresetKind::Projects,
            enabled: true,
            pinned_section: None,
            roles_section: None,
            statuses: None,
            hosts: HostScope::AllConnected,
        }
    }
}

impl From<SidebarViewSerde> for SidebarView {
    fn from(wire: SidebarViewSerde) -> Self {
        let defaults = Self::default_for(wire.preset);
        Self {
            preset: wire.preset,
            enabled: wire.enabled,
            pinned_section: wire.pinned_section.unwrap_or(defaults.pinned_section),
            roles_section: if wire.preset.supports_roles_section() {
                wire.roles_section.unwrap_or(defaults.roles_section)
            } else {
                false
            },
            statuses: wire.statuses.unwrap_or(defaults.statuses),
            hosts: wire.hosts,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "SidebarViewSerde", rename_all = "camelCase")]
pub struct SidebarView {
    pub preset: PresetKind,
    pub enabled: bool,
    pub pinned_section: bool,
    pub roles_section: bool,
    pub statuses: StatusFlags,
    pub hosts: HostScope,
}

impl Default for SidebarView {
    fn default() -> Self {
        Self::default_for(PresetKind::Projects)
    }
}

impl SidebarView {
    pub fn default_for(preset: PresetKind) -> Self {
        match preset {
            PresetKind::Projects => Self {
                preset,
                enabled: true,
                pinned_section: true,
                roles_section: false,
                statuses: StatusFlags::all(),
                hosts: HostScope::AllConnected,
            },
            PresetKind::Active => Self {
                preset,
                enabled: true,
                pinned_section: true,
                roles_section: false,
                statuses: StatusFlags::active(),
                hosts: HostScope::AllConnected,
            },
            PresetKind::AllHosts => Self {
                preset,
                enabled: true,
                pinned_section: false,
                roles_section: false,
                statuses: StatusFlags::active(),
                hosts: HostScope::AllConnected,
            },
        }
    }

    pub const fn shows_roles_section(&self) -> bool {
        self.preset.supports_roles_section() && self.roles_section
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SidebarSettings {
    pub current: SidebarSelection,
    pub last_view: PresetKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_single_host_view: Option<PresetKind>,
    pub views: Vec<SidebarView>,
}

impl Default for SidebarSettings {
    fn default() -> Self {
        Self {
            current: SidebarSelection::View(PresetKind::Projects),
            last_view: PresetKind::Projects,
            last_single_host_view: Some(PresetKind::Projects),
            views: vec![
                SidebarView::default_for(PresetKind::Projects),
                SidebarView::default_for(PresetKind::Active),
                SidebarView::default_for(PresetKind::AllHosts),
            ],
        }
    }
}

impl SidebarSettings {
    pub fn migrate_active_only(&mut self, active_only: bool) {
        let preset = if active_only {
            PresetKind::Active
        } else {
            PresetKind::Projects
        };
        self.current = SidebarSelection::View(preset);
        self.last_view = preset;
        self.last_single_host_view = Some(preset);
        self.normalize();
    }

    pub fn normalize(&mut self) {
        let mut seen = Vec::new();
        self.views.retain(|view| {
            if seen.contains(&view.preset) {
                false
            } else {
                seen.push(view.preset);
                true
            }
        });
        for preset in PresetKind::ALL {
            if !self.views.iter().any(|view| view.preset == preset) {
                self.views.push(SidebarView::default_for(preset));
            }
        }
        for view in &mut self.views {
            if !view.preset.supports_roles_section() {
                view.roles_section = false;
            }
            view.hosts.normalize();
        }
        if !self.views.iter().any(|view| view.enabled) {
            let fallback_idx = self
                .views
                .iter()
                .position(|view| view.preset.is_single_host())
                .unwrap_or(0);
            if let Some(first) = self.views.get_mut(fallback_idx) {
                first.enabled = true;
            }
        }
        if let Some(single) = self.last_single_host_view {
            if !single.is_single_host() {
                self.last_single_host_view = None;
            }
        }
        if self.last_single_host_view.is_none() && self.last_view.is_single_host() {
            self.last_single_host_view = Some(self.last_view);
        }
        let first_enabled = self
            .views
            .iter()
            .find(|view| view.enabled)
            .map(|view| view.preset)
            .unwrap_or(PresetKind::Projects);
        if !self.is_preset_enabled_for(self.last_view, true) {
            self.last_view = first_enabled;
        }
        if let SidebarSelection::View(preset) = self.current {
            if !self.is_preset_enabled_for(preset, true) {
                self.current = SidebarSelection::View(self.last_view);
            }
        }
    }

    pub fn available_views(
        &self,
        has_paired_computers: bool,
    ) -> impl Iterator<Item = &SidebarView> {
        self.views
            .iter()
            .filter(move |view| view.preset.available(has_paired_computers))
    }

    pub fn enabled_views_for(
        &self,
        has_paired_computers: bool,
    ) -> impl Iterator<Item = &SidebarView> {
        self.available_views(has_paired_computers)
            .filter(|view| view.enabled)
    }

    pub fn enabled_views(&self) -> impl Iterator<Item = &SidebarView> {
        self.enabled_views_for(false)
    }

    pub fn enabled_count_for(&self, has_paired_computers: bool) -> usize {
        self.enabled_views_for(has_paired_computers).count()
    }

    #[cfg(test)]
    pub fn enabled_count(&self) -> usize {
        self.enabled_count_for(false)
    }

    pub fn is_preset_enabled_for(&self, preset: PresetKind, has_paired_computers: bool) -> bool {
        preset.available(has_paired_computers)
            && self
                .views
                .iter()
                .any(|view| view.preset == preset && view.enabled)
    }

    pub fn is_preset_enabled(&self, preset: PresetKind) -> bool {
        self.is_preset_enabled_for(preset, false)
    }

    pub fn view(&self, preset: PresetKind) -> SidebarView {
        self.views
            .iter()
            .find(|view| view.preset == preset)
            .cloned()
            .unwrap_or_else(|| SidebarView::default_for(preset))
    }

    pub fn view_mut(&mut self, preset: PresetKind) -> Option<&mut SidebarView> {
        self.views.iter_mut().find(|view| view.preset == preset)
    }

    pub fn fallback_single_host_preset(&self) -> PresetKind {
        if let Some(preset) = self
            .last_single_host_view
            .filter(|preset| self.is_preset_enabled_for(*preset, false))
        {
            return preset;
        }
        if self.is_preset_enabled_for(self.last_view, false) {
            return self.last_view;
        }
        self.enabled_views_for(false)
            .next()
            .map(|view| view.preset)
            .unwrap_or(PresetKind::Projects)
    }

    pub fn effective_selection(&self, has_paired_computers: bool) -> SidebarSelection {
        match self.current {
            SidebarSelection::View(preset)
                if self.is_preset_enabled_for(preset, has_paired_computers) =>
            {
                SidebarSelection::View(preset)
            }
            SidebarSelection::View(_) => {
                SidebarSelection::View(self.active_session_preset_for(has_paired_computers))
            }
            team => team,
        }
    }

    pub fn active_session_preset_for(&self, has_paired_computers: bool) -> PresetKind {
        match self.current {
            SidebarSelection::View(preset)
                if self.is_preset_enabled_for(preset, has_paired_computers) =>
            {
                preset
            }
            _ => {
                if self.is_preset_enabled_for(self.last_view, has_paired_computers) {
                    self.last_view
                } else if !has_paired_computers {
                    self.fallback_single_host_preset()
                } else {
                    self.enabled_views_for(true)
                        .next()
                        .map(|view| view.preset)
                        .unwrap_or(PresetKind::Projects)
                }
            }
        }
    }

    pub fn active_session_preset(&self) -> PresetKind {
        self.active_session_preset_for(false)
    }

    pub fn active_session_view_for(&self, has_paired_computers: bool) -> SidebarView {
        self.view(self.active_session_preset_for(has_paired_computers))
    }

    pub fn active_session_view(&self) -> SidebarView {
        self.active_session_view_for(false)
    }

    pub fn select_for(&mut self, selection: SidebarSelection, has_paired_computers: bool) -> bool {
        if let SidebarSelection::View(preset) = selection {
            if !self.is_preset_enabled_for(preset, has_paired_computers) {
                return false;
            }
        }
        if self.current == selection {
            return false;
        }
        self.current = selection;
        if let SidebarSelection::View(preset) = selection {
            self.last_view = preset;
            if preset.is_single_host() {
                self.last_single_host_view = Some(preset);
            }
        }
        true
    }

    /// Exit All Hosts into a valid enabled single-host view (`Projects` or
    /// `Active`), re-enabling the fallback view if every single-host view was
    /// previously disabled while All Hosts was the sole enabled view.
    pub fn select_single_host_fallback(&mut self) -> bool {
        let mut changed = false;
        let fallback = self.fallback_single_host_preset();
        if !self.is_preset_enabled_for(fallback, false) {
            if let Some(view) = self.views.iter_mut().find(|view| view.preset == fallback) {
                view.enabled = true;
                changed = true;
            }
        }
        changed |= self.select_for(SidebarSelection::View(fallback), true);
        changed
    }

    #[cfg(test)]
    pub fn select(&mut self, selection: SidebarSelection) -> bool {
        self.select_for(selection, false)
    }

    pub fn reconcile_availability(&mut self, has_paired_computers: bool) -> bool {
        if has_paired_computers {
            return false;
        }
        let mut changed = false;
        if self.enabled_count_for(false) == 0 {
            if let Some(first) = self
                .views
                .iter_mut()
                .find(|view| view.preset.is_single_host())
            {
                first.enabled = true;
                changed = true;
            }
        }
        let fallback = self.fallback_single_host_preset();
        if !self.is_preset_enabled_for(self.last_view, false) {
            self.last_view = fallback;
            changed = true;
        }
        if let SidebarSelection::View(preset) = self.current {
            if !self.is_preset_enabled_for(preset, false) {
                self.current = SidebarSelection::View(fallback);
                changed = true;
            }
        }
        changed
    }

    #[cfg(test)]
    pub fn cycle_session_view_for(&mut self, has_paired_computers: bool) -> bool {
        let enabled = self
            .enabled_views_for(has_paired_computers)
            .map(|view| view.preset)
            .collect::<Vec<_>>();
        if enabled.is_empty() {
            return false;
        }
        match self.current {
            SidebarSelection::Crews | SidebarSelection::Roles => {
                let target = if enabled.contains(&self.last_view) {
                    self.last_view
                } else {
                    enabled[0]
                };
                self.current = SidebarSelection::View(target);
                self.last_view = target;
                if target.is_single_host() {
                    self.last_single_host_view = Some(target);
                }
                true
            }
            SidebarSelection::View(current) => {
                let next = enabled
                    .iter()
                    .position(|preset| *preset == current)
                    .map(|index| enabled[(index + 1) % enabled.len()])
                    .unwrap_or(enabled[0]);
                if next == current {
                    return false;
                }
                self.current = SidebarSelection::View(next);
                self.last_view = next;
                if next.is_single_host() {
                    self.last_single_host_view = Some(next);
                }
                true
            }
        }
    }

    #[cfg(test)]
    pub fn cycle_session_view(&mut self) -> bool {
        self.cycle_session_view_for(false)
    }

    pub fn set_enabled_for(
        &mut self,
        preset: PresetKind,
        enabled: bool,
        has_paired_computers: bool,
    ) -> bool {
        if !preset.available(has_paired_computers) {
            return false;
        }
        if !enabled
            && self.is_preset_enabled_for(preset, has_paired_computers)
            && self.enabled_count_for(has_paired_computers) <= 1
        {
            return false;
        }
        let Some(view) = self.view_mut(preset) else {
            return false;
        };
        if view.enabled == enabled {
            return false;
        }
        view.enabled = enabled;
        self.normalize();
        if !has_paired_computers {
            self.reconcile_availability(false);
        }
        true
    }

    #[cfg(test)]
    pub fn set_enabled(&mut self, preset: PresetKind, enabled: bool) -> bool {
        self.set_enabled_for(preset, enabled, false)
    }

    pub fn move_view_for(
        &mut self,
        preset: PresetKind,
        to_index: usize,
        has_paired_computers: bool,
    ) -> bool {
        if !preset.available(has_paired_computers) {
            return false;
        }
        let positions = self
            .views
            .iter()
            .enumerate()
            .filter_map(|(idx, view)| view.preset.available(has_paired_computers).then_some(idx))
            .collect::<Vec<_>>();
        let Some(from_rank) = positions
            .iter()
            .position(|&idx| self.views[idx].preset == preset)
        else {
            return false;
        };
        let to_rank = to_index.min(positions.len().saturating_sub(1));
        if from_rank == to_rank {
            return false;
        }
        let mut reordered = positions
            .iter()
            .map(|&idx| self.views[idx].clone())
            .collect::<Vec<_>>();
        let moved = reordered.remove(from_rank);
        reordered.insert(to_rank, moved);
        for (slot, view) in positions.into_iter().zip(reordered) {
            self.views[slot] = view;
        }
        true
    }

    #[cfg(test)]
    pub fn move_view(&mut self, preset: PresetKind, to_index: usize) -> bool {
        self.move_view_for(preset, to_index, false)
    }

    pub fn reset_view_defaults(&mut self, preset: PresetKind) -> bool {
        let Some(view) = self.view_mut(preset) else {
            return false;
        };
        let mut defaults = SidebarView::default_for(preset);
        defaults.enabled = view.enabled;
        if *view == defaults {
            return false;
        }
        *view = defaults;
        true
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RemoteSidebarSettingsSerde {
    current: Option<SidebarSelection>,
    last_view: Option<PresetKind>,
    #[serde(alias = "active_only")]
    active_only: Option<bool>,
    roles_open: bool,
    projects_open: bool,
    chats_open: bool,
    #[serde(default, deserialize_with = "deserialize_null_default_vec")]
    pinned_roles: Vec<String>,
    collapsed_roles: BTreeSet<String>,
    collapsed_projects: BTreeSet<String>,
    collapsed_active_groups: BTreeSet<String>,
    collapsed_link_groups: BTreeSet<String>,
}

impl Default for RemoteSidebarSettingsSerde {
    fn default() -> Self {
        Self {
            current: None,
            last_view: None,
            active_only: None,
            roles_open: true,
            projects_open: true,
            chats_open: true,
            pinned_roles: Vec::new(),
            collapsed_roles: BTreeSet::new(),
            collapsed_projects: BTreeSet::new(),
            collapsed_active_groups: BTreeSet::new(),
            collapsed_link_groups: BTreeSet::new(),
        }
    }
}

impl From<RemoteSidebarSettingsSerde> for RemoteSidebarSettings {
    fn from(wire: RemoteSidebarSettingsSerde) -> Self {
        let legacy_preset = if wire.active_only.unwrap_or(false) {
            PresetKind::Active
        } else {
            PresetKind::Projects
        };
        let current = wire
            .current
            .unwrap_or(SidebarSelection::View(legacy_preset));
        let last_view = wire.last_view.unwrap_or(match current {
            SidebarSelection::View(preset) => preset,
            SidebarSelection::Crews | SidebarSelection::Roles => legacy_preset,
        });
        Self {
            current,
            last_view,
            roles_open: wire.roles_open,
            projects_open: wire.projects_open,
            chats_open: wire.chats_open,
            pinned_roles: wire.pinned_roles,
            collapsed_roles: wire.collapsed_roles,
            collapsed_projects: wire.collapsed_projects,
            collapsed_active_groups: wire.collapsed_active_groups,
            collapsed_link_groups: wire.collapsed_link_groups,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RemoteSidebarSettingsSerde", rename_all = "camelCase")]
pub struct RemoteSidebarSettings {
    pub current: SidebarSelection,
    pub last_view: PresetKind,
    pub roles_open: bool,
    pub projects_open: bool,
    pub chats_open: bool,
    /// Preserved non-destructively from older settings; ignored by the UI.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_roles: Vec<String>,
    pub collapsed_roles: BTreeSet<String>,
    pub collapsed_projects: BTreeSet<String>,
    pub collapsed_active_groups: BTreeSet<String>,
    pub collapsed_link_groups: BTreeSet<String>,
}

impl Default for RemoteSidebarSettings {
    fn default() -> Self {
        Self {
            current: SidebarSelection::View(PresetKind::Projects),
            last_view: PresetKind::Projects,
            roles_open: true,
            projects_open: true,
            chats_open: true,
            pinned_roles: Vec::new(),
            collapsed_roles: BTreeSet::new(),
            collapsed_projects: BTreeSet::new(),
            collapsed_active_groups: BTreeSet::new(),
            collapsed_link_groups: BTreeSet::new(),
        }
    }
}

impl RemoteSidebarSettings {
    pub(crate) fn from_settings(settings: &AppSettings) -> Self {
        Self {
            current: settings.sidebar.current,
            last_view: settings.sidebar.last_view,
            roles_open: settings.sidebar_roles_open,
            projects_open: settings.sidebar_projects_open,
            chats_open: settings.sidebar_chats_open,
            pinned_roles: settings.sidebar_pinned_roles.clone(),
            collapsed_roles: settings.sidebar_collapsed_roles.clone(),
            collapsed_projects: settings.sidebar_collapsed_projects.clone(),
            collapsed_active_groups: settings.sidebar_collapsed_active_groups.clone(),
            collapsed_link_groups: settings.sidebar_collapsed_link_groups.clone(),
        }
    }

    pub(crate) fn apply_to(self, settings: &mut AppSettings) {
        settings.sidebar.current = self.current;
        settings.sidebar.last_view = self.last_view;
        settings.sidebar.normalize();
        settings.sidebar.reconcile_availability(false);
        settings.sidebar_roles_open = self.roles_open;
        settings.sidebar_projects_open = self.projects_open;
        settings.sidebar_chats_open = self.chats_open;
        settings.sidebar_pinned_roles = self.pinned_roles;
        settings.sidebar_collapsed_roles = self.collapsed_roles;
        settings.sidebar_collapsed_projects = self.collapsed_projects;
        settings.sidebar_collapsed_active_groups = self.collapsed_active_groups;
        settings.sidebar_collapsed_link_groups = self.collapsed_link_groups;
    }
}

/// Nonempty `(files_view, changes_view)` selection remembered while Files is
/// disabled so re-enabling restores the user's prior view choice across restarts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedFilesViews {
    pub files_view: bool,
    pub changes_view: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    pub language: runner_app::i18n::Language,
    pub notifications: NotificationSettings,
    pub usage: UsageSettings,
    pub app_theme: ThemeIntent,
    pub window_material: runner_app::appearance::WindowMaterial,
    pub light_app_theme: LightTheme,
    pub dark_app_theme: DarkTheme,
    pub app_zoom: f32,
    pub terminal_font_family: TerminalFontFamily,
    /// Ordered fallback font families tried for characters missing from the
    /// primary font before platform defaults. Empty uses platform defaults
    /// alone. Stored as plain family names so primary font legacy migrations
    /// cannot rewrite them.
    #[serde(default, deserialize_with = "deserialize_null_default_vec")]
    pub terminal_fallback_font_families: Vec<String>,
    pub terminal_font_size: u16,
    pub terminal_line_height: f32,
    pub terminal_cursor_style: TerminalCursorStyle,
    pub terminal_cursor_blink: bool,
    pub terminal_scrollback_lines: usize,
    pub terminal_copy_on_select: bool,
    pub option_as_meta: runner_app::terminal_ime::OptionAsMeta,
    pub sidebar_width: f32,
    pub roles_page_size: usize,
    pub crews_page_size: usize,
    pub sidebar_collapsed: bool,
    pub sidebar: SidebarSettings,
    pub sidebar_roles_open: bool,
    pub sidebar_projects_open: bool,
    pub sidebar_chats_open: bool,
    /// Preserved non-destructively from older settings; ignored by the UI.
    #[serde(
        default,
        deserialize_with = "deserialize_null_default_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sidebar_pinned_roles: Vec<String>,
    pub sidebar_collapsed_roles: BTreeSet<String>,
    pub sidebar_collapsed_projects: BTreeSet<String>,
    pub sidebar_collapsed_active_groups: BTreeSet<String>,
    /// Collapsed host sections in All Hosts (#1665), keyed by computer id or `"__this_computer__"`.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub sidebar_collapsed_hosts: BTreeSet<String>,
    /// Collapsed linked groups (#748), by the node id of the tab heading them.
    pub sidebar_collapsed_link_groups: BTreeSet<String>,
    pub remote_sidebars: BTreeMap<String, RemoteSidebarSettings>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chat_view_history: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remote_chat_view_history: BTreeMap<String, Vec<String>>,
    pub chat_panel_width: f32,
    pub mission_rail_width: f32,
    /// The unified viewer's width in a side panel widened by an open file or diff, beside the right rail.
    pub file_viewer_width: f32,
    /// The right rail's width on the outer edge of a panel widened by an open file or diff.
    pub file_tree_width: f32,
    /// Whether the activity bar and peer Files panes offer Files and Changes.
    pub files_view: bool,
    pub changes_view: bool,
    /// Nonempty view selection remembered while both `files_view` and
    /// `changes_view` are off, restored when Enable Files is turned back on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_disabled_views: Option<SavedFilesViews>,
    pub changes_tree_view: bool,
    pub changes_diff_mode: DiffViewMode,
    #[serde(alias = "changes_bases")]
    pub changes_bases: BTreeMap<String, String>,
    pub file_icons: crate::file_icons::IconSet,
    /// `None` follows the terminal's Font family.
    pub files_font_family: Option<TerminalFontFamily>,
    /// `None` follows the terminal's font size.
    pub files_font_size: Option<u16>,
    pub markdown_open_as: MarkdownOpenAs,
    pub last_mission_terminal_ids: BTreeMap<String, String>,
    pub default_working_dir: String,
    pub file_link_open_in: FileLinkOpenIn,
    pub file_link_editor: FileLinkEditor,
    pub resume_on_launch: bool,
    pub quit_behavior: runner_app::lifecycle::QuitBehavior,
    pub last_quit_choice: runner_app::lifecycle::QuitChoice,
    pub automatically_check_for_updates: bool,
    #[cfg(any(windows, target_os = "linux"))]
    pub automatically_download_updates: bool,
    pub skipped_update_version: Option<String>,
    pub default_runtime: String,
    pub disabled_agents: BTreeSet<String>,
    pub enabled_agents: BTreeSet<String>,
    pub initialized_mcp_clients: BTreeSet<String>,
    pub mcp_registrations_removed: bool,
    pub initialized_skill_roots: BTreeSet<String>,
    pub initialized_command_install: bool,
    pub runner_skill_enabled: bool,
    #[serde(default, deserialize_with = "keymap::deserialize_overrides")]
    pub keymap_overrides: KeymapOverrides,
    pub palette_recent_commands: Vec<String>,
    pub palette_recent_places: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub palette_recent_remote_places: BTreeMap<String, Vec<String>>,
    /// One-time discovery tips already visibly shown or retired in this local profile.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub seen_tips: BTreeSet<String>,
    #[cfg(any(windows, target_os = "linux"))]
    pub terminal_ctrl_keys: keymap::TerminalCtrlKeys,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: runner_app::i18n::Language::System,
            notifications: NotificationSettings::default(),
            usage: UsageSettings::default(),
            app_theme: ThemeIntent::Auto,
            window_material: Default::default(),
            light_app_theme: LightTheme::RunnerLight,
            dark_app_theme: DarkTheme::Runner,
            app_zoom: 1.,
            terminal_font_family: TerminalFontFamily::default(),
            terminal_fallback_font_families: Vec::new(),
            terminal_font_size: TERMINAL_FONT_SIZE_DEFAULT,
            terminal_line_height: TERMINAL_LINE_HEIGHT_DEFAULT,
            terminal_cursor_style: TerminalCursorStyle::Block,
            terminal_cursor_blink: false,
            terminal_scrollback_lines: TERMINAL_SCROLLBACK_DEFAULT,
            terminal_copy_on_select: false,
            option_as_meta: Default::default(),
            sidebar_width: SIDEBAR_DEFAULT,
            roles_page_size: runner_app::ui::DEFAULT_PAGE_SIZE,
            crews_page_size: runner_app::ui::DEFAULT_PAGE_SIZE,
            sidebar_collapsed: false,
            sidebar: SidebarSettings::default(),
            sidebar_roles_open: true,
            sidebar_projects_open: true,
            sidebar_chats_open: true,
            sidebar_pinned_roles: Vec::new(),
            sidebar_collapsed_roles: BTreeSet::new(),
            sidebar_collapsed_projects: BTreeSet::new(),
            sidebar_collapsed_active_groups: BTreeSet::new(),
            sidebar_collapsed_hosts: BTreeSet::new(),
            sidebar_collapsed_link_groups: BTreeSet::new(),
            remote_sidebars: BTreeMap::new(),
            chat_view_history: Vec::new(),
            remote_chat_view_history: BTreeMap::new(),
            chat_panel_width: CHAT_PANEL_DEFAULT,
            mission_rail_width: MISSION_RAIL_DEFAULT,
            file_viewer_width: FILE_VIEWER_DEFAULT,
            file_tree_width: FILE_TREE_DEFAULT,
            files_view: true,
            changes_view: true,
            files_disabled_views: None,
            changes_tree_view: false,
            changes_diff_mode: DiffViewMode::Unified,
            changes_bases: BTreeMap::new(),
            file_icons: Default::default(),
            files_font_family: None,
            files_font_size: None,
            markdown_open_as: MarkdownOpenAs::Rendered,
            last_mission_terminal_ids: BTreeMap::new(),
            default_working_dir: String::new(),
            file_link_open_in: FileLinkOpenIn::Preview,
            file_link_editor: FileLinkEditor::DefaultApp,
            resume_on_launch: true,
            quit_behavior: Default::default(),
            last_quit_choice: Default::default(),
            automatically_check_for_updates: true,
            #[cfg(any(windows, target_os = "linux"))]
            automatically_download_updates: true,
            skipped_update_version: None,
            default_runtime: String::new(),
            disabled_agents: BTreeSet::new(),
            enabled_agents: BTreeSet::new(),
            initialized_mcp_clients: BTreeSet::new(),
            mcp_registrations_removed: false,
            initialized_skill_roots: BTreeSet::new(),
            initialized_command_install: false,
            runner_skill_enabled: true,
            keymap_overrides: KeymapOverrides::new(),
            palette_recent_commands: Vec::new(),
            palette_recent_places: Vec::new(),
            palette_recent_remote_places: BTreeMap::new(),
            seen_tips: BTreeSet::new(),
            #[cfg(any(windows, target_os = "linux"))]
            terminal_ctrl_keys: Default::default(),
        }
    }
}

impl AppSettings {
    pub(crate) fn terminal_ctrl_keys(&self) -> keymap::TerminalCtrlKeys {
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.terminal_ctrl_keys
        }
        #[cfg(target_os = "macos")]
        {
            keymap::TerminalCtrlKeys::RunnerFirst
        }
    }

    pub fn files_pane_enabled(&self) -> bool {
        self.files_view || self.changes_view
    }

    pub fn is_tip_seen(&self, tip_id: &str) -> bool {
        let trimmed = tip_id.trim();
        !trimmed.is_empty() && self.seen_tips.contains(trimmed)
    }

    pub fn mark_tip_seen(&mut self, tip_id: &str) -> bool {
        let trimmed = tip_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.seen_tips.insert(trimmed.to_owned())
    }

    pub fn set_files_pane_enabled(&mut self, enabled: bool) -> bool {
        if enabled {
            if self.files_pane_enabled() {
                return false;
            }
            let restored = self
                .files_disabled_views
                .take()
                .filter(|saved| saved.files_view || saved.changes_view)
                .unwrap_or(SavedFilesViews {
                    files_view: true,
                    changes_view: true,
                });
            self.files_view = restored.files_view;
            self.changes_view = restored.changes_view;
            true
        } else {
            if !self.files_pane_enabled() {
                return false;
            }
            self.files_disabled_views = Some(SavedFilesViews {
                files_view: self.files_view,
                changes_view: self.changes_view,
            });
            self.files_view = false;
            self.changes_view = false;
            true
        }
    }

    pub fn set_files_view_enabled(&mut self, files_view: bool) -> bool {
        self.set_individual_files_view(files_view, self.changes_view)
    }

    pub fn set_changes_view_enabled(&mut self, changes_view: bool) -> bool {
        self.set_individual_files_view(self.files_view, changes_view)
    }

    fn set_individual_files_view(&mut self, next_files: bool, next_changes: bool) -> bool {
        if self.files_view == next_files && self.changes_view == next_changes {
            return false;
        }
        let was_enabled = self.files_pane_enabled();
        let prev = SavedFilesViews {
            files_view: self.files_view,
            changes_view: self.changes_view,
        };
        self.files_view = next_files;
        self.changes_view = next_changes;
        if next_files || next_changes {
            self.files_disabled_views = None;
        } else if was_enabled {
            self.files_disabled_views = Some(prev);
        }
        true
    }

    pub fn load(path: &Path) -> Result<Self> {
        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let raw: serde_json::Value =
            serde_json::from_str(&contents).with_context(|| format!("parse {}", path.display()))?;
        let has_sidebar = raw.get("sidebar").is_some();
        let legacy_active_only = raw
            .get("sidebarActiveOnly")
            .or_else(|| raw.get("sidebar_active_only"))
            .and_then(serde_json::Value::as_bool);
        let has_fallback_families = raw.get("terminalFallbackFontFamilies").is_some();
        let legacy_fallback_family = raw
            .get("terminalFallbackFontFamily")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let mut settings: Self =
            serde_json::from_value(raw).with_context(|| format!("parse {}", path.display()))?;
        if !has_sidebar {
            if let Some(active_only) = legacy_active_only {
                settings.sidebar.migrate_active_only(active_only);
            }
        }
        if !has_fallback_families {
            if let Some(family) = legacy_fallback_family {
                settings.terminal_fallback_font_families = vec![family];
            }
        }
        settings.normalize();
        Ok(settings)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let contents = serde_json::to_string_pretty(self).context("serialize app settings")?;
        fs::write(path, contents).with_context(|| format!("write {}", path.display()))
    }

    pub fn normalize(&mut self) {
        self.app_zoom = normalize_zoom(self.app_zoom);
        self.terminal_font_size = normalize_terminal_font_size(self.terminal_font_size);
        self.terminal_line_height = normalize_terminal_line_height(self.terminal_line_height);
        self.terminal_scrollback_lines =
            normalize_terminal_scrollback(self.terminal_scrollback_lines);
        self.sidebar_width = normalize_sidebar_width(self.sidebar_width);
        self.roles_page_size = runner_app::ui::list::normalize_page_size(self.roles_page_size);
        self.crews_page_size = runner_app::ui::list::normalize_page_size(self.crews_page_size);
        self.chat_panel_width = normalize_chat_panel_width(self.chat_panel_width);
        self.mission_rail_width = normalize_mission_rail_width(self.mission_rail_width);
        self.file_viewer_width = normalize_file_viewer_width(self.file_viewer_width);
        self.file_tree_width = normalize_file_tree_width(self.file_tree_width);
        if self.files_view
            || self.changes_view
            || self
                .files_disabled_views
                .is_some_and(|saved| !saved.files_view && !saved.changes_view)
        {
            self.files_disabled_views = None;
        }
        self.terminal_fallback_font_families = normalize_terminal_fallback_font_families(
            std::mem::take(&mut self.terminal_fallback_font_families),
        );
        self.files_font_family = self
            .files_font_family
            .take()
            .filter(|family| !family.family().trim().is_empty());
        self.files_font_size = self
            .files_font_size
            .filter(|size| *size != 0)
            .map(normalize_terminal_font_size);
        self.last_mission_terminal_ids
            .retain(|mission_id, session_id| !mission_id.is_empty() && !session_id.is_empty());
        self.changes_bases = std::mem::take(&mut self.changes_bases)
            .into_iter()
            .filter(|(key, value)| !key.trim().is_empty() && !value.trim().is_empty())
            .map(|(key, value)| {
                (
                    normalize_changes_base_entry_key(&key),
                    value.trim().to_owned(),
                )
            })
            .collect();
        self.default_working_dir = self.default_working_dir.trim().to_owned();
        self.default_runtime = self.default_runtime.trim().to_owned();
        self.sidebar.normalize();
        let first_enabled = self
            .sidebar
            .enabled_views()
            .next()
            .map(|view| view.preset)
            .unwrap_or(PresetKind::Projects);
        for remote in self.remote_sidebars.values_mut() {
            if !self.sidebar.is_preset_enabled(remote.last_view) {
                remote.last_view = first_enabled;
            }
            if let SidebarSelection::View(preset) = remote.current {
                if !self.sidebar.is_preset_enabled(preset) {
                    remote.current = SidebarSelection::View(remote.last_view);
                }
            }
            remote.pinned_roles =
                normalize_chat_view_history(std::mem::take(&mut remote.pinned_roles));
            remote.collapsed_roles =
                normalize_agent_set(std::mem::take(&mut remote.collapsed_roles));
        }
        self.sidebar_pinned_roles =
            normalize_chat_view_history(std::mem::take(&mut self.sidebar_pinned_roles));
        self.sidebar_collapsed_roles =
            normalize_agent_set(std::mem::take(&mut self.sidebar_collapsed_roles));
        self.sidebar_collapsed_projects =
            normalize_agent_set(std::mem::take(&mut self.sidebar_collapsed_projects));
        self.sidebar_collapsed_hosts =
            normalize_agent_set(std::mem::take(&mut self.sidebar_collapsed_hosts));
        self.chat_view_history =
            normalize_chat_view_history(std::mem::take(&mut self.chat_view_history));
        self.remote_chat_view_history = std::mem::take(&mut self.remote_chat_view_history)
            .into_iter()
            .filter_map(|(host, list)| {
                let host = host.trim().to_owned();
                let list = normalize_chat_view_history(list);
                (!host.is_empty() && !list.is_empty()).then_some((host, list))
            })
            .collect();
        self.disabled_agents = normalize_agent_set(std::mem::take(&mut self.disabled_agents));
        self.enabled_agents = normalize_agent_set(std::mem::take(&mut self.enabled_agents));
        keymap::normalize_overrides(&mut self.keymap_overrides);
        self.palette_recent_commands =
            normalize_palette_recents(std::mem::take(&mut self.palette_recent_commands));
        self.palette_recent_places =
            normalize_palette_recents(std::mem::take(&mut self.palette_recent_places));
        self.palette_recent_remote_places = std::mem::take(&mut self.palette_recent_remote_places)
            .into_iter()
            .filter_map(|(host, list)| {
                let host = host.trim().to_owned();
                let list = normalize_palette_recents(list);
                (!host.is_empty() && !list.is_empty()).then_some((host, list))
            })
            .collect();
        self.seen_tips = normalize_agent_set(std::mem::take(&mut self.seen_tips));
    }

    pub(crate) fn migrate_remote_computers(
        &mut self,
        computers: &[runner_core::remote::Computer],
    ) -> bool {
        fn migrate<T>(
            entries: &mut BTreeMap<String, T>,
            computers: &[runner_core::remote::Computer],
        ) -> bool {
            let pending: Vec<_> = entries
                .extract_if(.., |key, _| key.parse::<u64>().is_ok())
                .collect();
            if pending.is_empty() {
                return false;
            }
            for (host_id, value) in pending {
                if let Some(host) = computers.iter().find(|c| c.matches_relay_id(&host_id)) {
                    entries.entry(host.id.clone()).or_insert(value);
                }
            }
            true
        }

        let sidebars = migrate(&mut self.remote_sidebars, computers);
        let places = migrate(&mut self.palette_recent_remote_places, computers);
        let history = migrate(&mut self.remote_chat_view_history, computers);
        let mut hosts_migrated = false;
        for view in &mut self.sidebar.views {
            if let HostScope::Specific(ids) = &mut view.hosts {
                for id in ids.iter_mut() {
                    if id.parse::<u64>().is_ok()
                        && let Some(host) = computers.iter().find(|c| c.matches_relay_id(id))
                    {
                        *id = host.id.clone();
                        hosts_migrated = true;
                    }
                }
                view.hosts.normalize();
            }
        }
        let pending_collapsed: Vec<_> = self
            .sidebar_collapsed_hosts
            .iter()
            .filter(|id| id.parse::<u64>().is_ok())
            .cloned()
            .collect();
        for host_id in pending_collapsed {
            self.sidebar_collapsed_hosts.remove(&host_id);
            if let Some(host) = computers.iter().find(|c| c.matches_relay_id(&host_id)) {
                self.sidebar_collapsed_hosts.insert(host.id.clone());
            }
            hosts_migrated = true;
        }
        sidebars || places || history || hosts_migrated
    }

    pub fn chat_view_history_for(&self, remote_computer: Option<&str>) -> &[String] {
        match remote_computer {
            Some(computer) => self
                .remote_chat_view_history
                .get(computer)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            None => &self.chat_view_history,
        }
    }

    pub fn record_chat_viewed(&mut self, remote_computer: Option<&str>, session_id: &str) -> bool {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return false;
        }
        let list = match remote_computer {
            Some(computer) => {
                let computer = computer.trim();
                if computer.is_empty() {
                    return false;
                }
                self.remote_chat_view_history
                    .entry(computer.to_owned())
                    .or_default()
            }
            None => &mut self.chat_view_history,
        };
        if list.first().map(String::as_str) == Some(session_id) {
            return false;
        }
        list.retain(|entry| entry != session_id);
        list.insert(0, session_id.to_owned());
        true
    }

    pub fn prune_chat_view_history(
        &mut self,
        remote_computer: Option<&str>,
        live_sessions: &std::collections::HashSet<String>,
    ) -> bool {
        match remote_computer {
            Some(computer) => {
                let Some(list) = self.remote_chat_view_history.get_mut(computer) else {
                    return false;
                };
                let before = list.len();
                list.retain(|entry| live_sessions.contains(entry));
                let changed = list.len() != before;
                if list.is_empty() {
                    self.remote_chat_view_history.remove(computer);
                }
                changed
            }
            None => {
                let before = self.chat_view_history.len();
                self.chat_view_history
                    .retain(|entry| live_sessions.contains(entry));
                self.chat_view_history.len() != before
            }
        }
    }

    pub fn palette_recent_places_for(&self, remote_computer: Option<&str>) -> &[String] {
        match remote_computer {
            Some(computer) => self
                .palette_recent_remote_places
                .get(computer)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            None => &self.palette_recent_places,
        }
    }

    pub fn add_terminal_fallback_font(&mut self, family: &str) -> bool {
        let mut next =
            normalize_terminal_fallback_font_families(self.terminal_fallback_font_families.clone());
        let trimmed = family.trim();
        if trimmed.is_empty()
            || next.len() >= TERMINAL_FALLBACK_FONTS_MAX
            || next.iter().any(|existing| existing == trimmed)
        {
            return false;
        }
        next.push(trimmed.to_owned());
        self.terminal_fallback_font_families = next;
        true
    }

    pub fn remove_terminal_fallback_font(&mut self, family: &str) -> bool {
        let before = self.terminal_fallback_font_families.len();
        self.terminal_fallback_font_families
            .retain(|existing| existing != family);
        let removed = self.terminal_fallback_font_families.len() != before;
        if removed {
            self.terminal_fallback_font_families = normalize_terminal_fallback_font_families(
                std::mem::take(&mut self.terminal_fallback_font_families),
            );
        }
        removed
    }

    pub fn move_terminal_fallback_font(&mut self, family: &str, to_index: usize) -> bool {
        let mut next =
            normalize_terminal_fallback_font_families(self.terminal_fallback_font_families.clone());
        let Some(from_index) = next.iter().position(|existing| existing == family) else {
            return false;
        };
        let to_index = to_index.min(next.len().saturating_sub(1));
        if from_index == to_index {
            return false;
        }
        let item = next.remove(from_index);
        next.insert(to_index, item);
        self.terminal_fallback_font_families = next;
        true
    }

    /// The file viewer's code font: its own pick, or the terminal's; a font
    /// that is not installed draws as the bundled one, the pick kept.
    pub fn files_font(&self, cx: &gpui::App) -> Font {
        self.files_font_family
            .as_ref()
            .unwrap_or(&self.terminal_font_family)
            .font(cx)
    }

    pub fn files_font_size(&self) -> u16 {
        self.files_font_size.unwrap_or(self.terminal_font_size)
    }

    pub fn changes_base(&self, checkout_top: &Path, branch: Option<&str>) -> Option<&str> {
        let key = changes_base_key(checkout_top, branch);
        if let Some(value) = self.changes_bases.get(&key) {
            return Some(value.as_str());
        }
        self.changes_bases.iter().find_map(|(existing, value)| {
            changes_base_keys_match(&normalize_changes_base_entry_key(existing), &key)
                .then_some(value.as_str())
        })
    }

    /// Zero-FS lookup of a saved Changes base for an already-normalized
    /// checkout top (and stored keys already normalized on settings load /
    /// `set_changes_base`). Handles Windows drive/path case and WSL UNC
    /// server/distro aliases without touching the filesystem.
    pub fn changes_base_normalized(
        &self,
        normalized_checkout_top: &Path,
        branch: Option<&str>,
    ) -> Option<&str> {
        let key = changes_base_key_lexical(normalized_checkout_top, branch);
        if let Some(value) = self.changes_bases.get(&key) {
            return Some(value.as_str());
        }
        let wanted_branch = branch.map(str::trim).filter(|b| !b.is_empty());
        self.changes_bases.iter().find_map(|(existing, value)| {
            let (existing_top, existing_branch) = match existing.trim().split_once("::") {
                Some((top, b)) => (top, Some(b.trim()).filter(|s| !s.is_empty())),
                None => (existing.trim(), None),
            };
            (existing_branch == wanted_branch
                && runner_core::app_paths::same_lexical_checkout_path(
                    Path::new(existing_top),
                    normalized_checkout_top,
                ))
            .then_some(value.as_str())
        })
    }

    pub fn set_changes_base(
        &mut self,
        checkout_top: &Path,
        branch: Option<&str>,
        base: Option<&str>,
    ) -> bool {
        let key = changes_base_key(checkout_top, branch);
        let stale_keys: Vec<String> = self
            .changes_bases
            .keys()
            .filter(|existing| {
                existing.as_str() != key
                    && changes_base_keys_match(&normalize_changes_base_entry_key(existing), &key)
            })
            .cloned()
            .collect();
        match base.map(str::trim).filter(|b| !b.is_empty()) {
            None => {
                let mut removed = self.changes_bases.remove(&key).is_some();
                for stale in stale_keys {
                    removed |= self.changes_bases.remove(&stale).is_some();
                }
                removed
            }
            Some(chosen) => {
                let mut changed = false;
                for stale in stale_keys {
                    changed |= self.changes_bases.remove(&stale).is_some();
                }
                match self.changes_bases.get(&key) {
                    Some(existing) if existing == chosen => changed,
                    _ => {
                        self.changes_bases.insert(key, chosen.to_owned());
                        true
                    }
                }
            }
        }
    }

    pub fn enabled_runtimes(&self) -> Vec<Runtime> {
        Runtime::ALL
            .into_iter()
            .filter(|runtime| {
                !runtime.is_shell()
                    && self.is_agent_enabled(
                        *runtime,
                        runner_core::protocol::runtime_metadata::runtime_default_enabled(*runtime),
                    )
            })
            .collect()
    }

    pub fn model_runtimes(&self) -> Vec<Runtime> {
        runner_core::protocol::runtime_metadata::model_discovery_runtimes()
            .into_iter()
            .filter(|runtime| {
                self.is_agent_enabled(
                    *runtime,
                    runner_core::protocol::runtime_metadata::runtime_default_enabled(*runtime),
                )
            })
            .collect()
    }

    pub fn is_agent_enabled(&self, name: Runtime, default_enabled: bool) -> bool {
        if self.disabled_agents.contains(name.key()) {
            return false;
        }
        default_enabled || self.enabled_agents.contains(name.key())
    }
}

fn normalize_agent_set(values: BTreeSet<String>) -> BTreeSet<String> {
    values
        .into_iter()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .collect()
}

fn normalize_chat_view_history(values: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::with_capacity(values.len());
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
            continue;
        }
        normalized.push(trimmed.to_owned());
    }
    normalized
}

pub fn normalize_palette_recents(values: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::with_capacity(values.len().min(PALETTE_RECENTS_LIMIT));
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
            continue;
        }
        normalized.push(trimmed.to_owned());
        if normalized.len() >= PALETTE_RECENTS_LIMIT {
            break;
        }
    }
    normalized
}

pub fn record_palette_recent(list: &mut Vec<String>, id: &str) -> bool {
    let id = id.trim();
    if id.is_empty() {
        return false;
    }
    if list.first().map(String::as_str) == Some(id) && list.len() <= PALETTE_RECENTS_LIMIT {
        return false;
    }
    list.retain(|entry| entry != id);
    list.insert(0, id.to_owned());
    list.truncate(PALETTE_RECENTS_LIMIT);
    true
}

pub fn settings_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("ui-settings.json")
}

pub fn changes_base_key(checkout_top: &Path, branch: Option<&str>) -> String {
    let normalized = runner_core::app_paths::normalize_checkout_path(checkout_top);
    match branch.map(str::trim).filter(|b| !b.is_empty()) {
        Some(branch) => format!("{}::{branch}", normalized.to_string_lossy()),
        None => normalized.to_string_lossy().into_owned(),
    }
}

fn changes_base_key_lexical(checkout_top: &Path, branch: Option<&str>) -> String {
    let normalized = runner_core::app_paths::normalize_checkout_path_lexical(checkout_top);
    match branch.map(str::trim).filter(|b| !b.is_empty()) {
        Some(branch) => format!("{}::{branch}", normalized.to_string_lossy()),
        None => normalized.to_string_lossy().into_owned(),
    }
}

fn normalize_changes_base_entry_key(raw_key: &str) -> String {
    match raw_key.trim().split_once("::") {
        Some((top, branch)) => changes_base_key(Path::new(top), Some(branch)),
        None => changes_base_key(Path::new(raw_key.trim()), None),
    }
}

fn changes_base_keys_match(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        a == b
            || match (a.split_once("::"), b.split_once("::")) {
                (Some((top_a, branch_a)), Some((top_b, branch_b))) => {
                    top_a.eq_ignore_ascii_case(top_b) && branch_a == branch_b
                }
                (None, None) => a.eq_ignore_ascii_case(b),
                _ => false,
            }
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

pub fn normalize_zoom(value: f32) -> f32 {
    if !value.is_finite() || value <= 0. {
        return 1.;
    }
    let mut nearest = ZOOM_STEPS[0];
    let mut distance = (nearest - value).abs();
    for step in &ZOOM_STEPS[1..] {
        let next_distance = (*step - value).abs();
        if next_distance < distance {
            nearest = *step;
            distance = next_distance;
        }
    }
    nearest
}

pub fn nudge_zoom(current: f32, direction: i8) -> f32 {
    let normalized = normalize_zoom(current);
    let index = ZOOM_STEPS
        .iter()
        .position(|step| *step == normalized)
        .unwrap_or(4);
    match direction.cmp(&0) {
        std::cmp::Ordering::Greater => ZOOM_STEPS[(index + 1).min(ZOOM_STEPS.len() - 1)],
        std::cmp::Ordering::Less => ZOOM_STEPS[index.saturating_sub(1)],
        std::cmp::Ordering::Equal => 1.,
    }
}

pub fn normalize_terminal_font_size(value: u16) -> u16 {
    if value == 0 {
        TERMINAL_FONT_SIZE_DEFAULT
    } else {
        value.clamp(TERMINAL_FONT_SIZE_MIN, TERMINAL_FONT_SIZE_MAX)
    }
}

pub fn normalize_terminal_line_height(value: f32) -> f32 {
    if !value.is_finite() {
        return TERMINAL_LINE_HEIGHT_DEFAULT;
    }
    let tenths = (value * 10.).round() as i32;
    tenths.clamp(
        (TERMINAL_LINE_HEIGHT_MIN * 10.) as i32,
        (TERMINAL_LINE_HEIGHT_MAX * 10.) as i32,
    ) as f32
        / 10.
}

pub fn normalize_terminal_scrollback(value: usize) -> usize {
    value.clamp(
        TERMINAL_SCROLLBACK_PRESETS[0],
        TERMINAL_SCROLLBACK_PRESETS[TERMINAL_SCROLLBACK_PRESETS.len() - 1],
    )
}

pub fn normalize_sidebar_width(value: f32) -> f32 {
    // A width saved under an older, smaller minimum widens to the current one instead of resetting.
    if value.is_finite() && value <= SIDEBAR_MAX {
        value.max(SIDEBAR_MIN)
    } else {
        SIDEBAR_DEFAULT
    }
}

pub fn clamp_sidebar_width(value: f32) -> f32 {
    value.clamp(SIDEBAR_MIN, SIDEBAR_MAX)
}

pub fn normalize_chat_panel_width(value: f32) -> f32 {
    if value.is_finite() && (CHAT_PANEL_MIN..=CHAT_PANEL_MAX).contains(&value) {
        value
    } else {
        CHAT_PANEL_DEFAULT
    }
}

#[cfg(test)]
pub fn clamp_chat_panel_width(value: f32) -> f32 {
    value.clamp(CHAT_PANEL_MIN, CHAT_PANEL_MAX)
}

pub fn normalize_file_viewer_width(value: f32) -> f32 {
    if value.is_finite() && (FILE_VIEWER_MIN..=FILE_VIEWER_MAX).contains(&value) {
        value
    } else {
        FILE_VIEWER_DEFAULT
    }
}

pub fn clamp_file_viewer_width(value: f32) -> f32 {
    value.clamp(FILE_VIEWER_MIN, FILE_VIEWER_MAX)
}

pub fn normalize_file_tree_width(value: f32) -> f32 {
    if value.is_finite() && (FILE_TREE_MIN..=FILE_TREE_MAX).contains(&value) {
        value
    } else {
        FILE_TREE_DEFAULT
    }
}

pub fn clamp_file_tree_width(value: f32) -> f32 {
    value.clamp(FILE_TREE_MIN, FILE_TREE_MAX)
}

pub fn normalize_mission_rail_width(value: f32) -> f32 {
    if value.is_finite() && (MISSION_RAIL_MIN..=MISSION_RAIL_MAX).contains(&value) {
        value
    } else {
        MISSION_RAIL_DEFAULT
    }
}

pub fn clamp_mission_rail_width(value: f32) -> f32 {
    value.clamp(MISSION_RAIL_MIN, MISSION_RAIL_MAX)
}

#[cfg(test)]
#[path = "app_settings_tests.rs"]
mod tests;

#[cfg(test)]
mod quit_settings_tests {
    use super::*;
    use runner_app::lifecycle::{QuitBehavior, QuitChoice};

    #[test]
    fn quit_settings_default_and_round_trip_without_migration() {
        let old: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.quit_behavior, QuitBehavior::Ask);
        assert_eq!(old.last_quit_choice, QuitChoice::Keep);
        let unknown: AppSettings = serde_json::from_str(r#"{"quitBehavior":"future"}"#).unwrap();
        assert_eq!(unknown.quit_behavior, QuitBehavior::Ask);
        let temp = tempfile::tempdir().unwrap();
        for behavior in QuitBehavior::ALL {
            let settings = AppSettings {
                quit_behavior: behavior,
                last_quit_choice: QuitChoice::Stop,
                ..AppSettings::default()
            };
            let path = temp.path().join("ui-settings.json");
            settings.save(&path).unwrap();
            let value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(value["quitBehavior"], behavior.key());
            assert_eq!(AppSettings::load(&path).unwrap(), settings);
        }
    }
}

#[cfg(test)]
mod material_tests {
    use super::*;
    use runner_app::appearance::WindowMaterial;

    #[test]
    fn existing_settings_get_the_platform_material_and_both_choices_round_trip() {
        let old: AppSettings = serde_json::from_str(r#"{"appZoom":1.25}"#).unwrap();
        assert_eq!(old.window_material, WindowMaterial::default());
        for material in [WindowMaterial::Glass, WindowMaterial::Solid] {
            let settings = AppSettings {
                window_material: material,
                ..old.clone()
            };
            let encoded = serde_json::to_string(&settings).unwrap();
            assert_eq!(
                serde_json::from_str::<AppSettings>(&encoded).unwrap(),
                settings
            );
        }
    }
}

#[cfg(test)]
mod notification_tests {
    use super::*;

    #[test]
    fn old_settings_load_notification_defaults_and_round_trip_switches() {
        let mut settings: AppSettings = serde_json::from_str(r#"{"appZoom":1.0}"#).unwrap();
        assert_eq!(settings.notifications, NotificationSettings::default());
        assert!(settings.notifications.chats.input);
        assert!(settings.notifications.chats.finished);
        assert!(settings.notifications.chats.failed);
        assert!(!settings.notifications.missions.question);
        assert!(!settings.notifications.missions.input);
        assert!(!settings.notifications.missions.idle);
        assert!(!settings.notifications.missions.failed);
        settings.notifications.chats.input = false;
        settings.notifications.chats.finished = false;
        settings.notifications.missions.input = true;
        settings.notifications.missions.idle = true;
        let saved = serde_json::to_string(&settings).unwrap();
        let json: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert!(json["notifications"]["missions"].get("enabled").is_none());
        let loaded: AppSettings = serde_json::from_str(&saved).unwrap();
        assert_eq!(loaded.notifications, settings.notifications);
    }
}

#[test]
fn usage_preferences_defaults_roundtrip_and_fetching_rules() {
    let defaults: AppSettings = serde_json::from_str("{}").unwrap();
    assert!(
        defaults.usage.sidebar
            && defaults.usage.codex
            && defaults.usage.claude_code
            && defaults.usage.antigravity
            && defaults.usage.five_hour
    );
    let legacy: UsageSettings = serde_json::from_str(
        r#"{"sidebar":true,"codex":false,"claudeCode":true,"fiveHour":false}"#,
    )
    .unwrap();
    assert!(legacy.antigravity);
    assert!(!legacy.codex);
    assert!(!legacy.five_hour);
    assert!(legacy.badge(Runtime::Antigravity));
    assert!(defaults.notifications.usage.near_limit);
    assert_eq!(defaults.notifications.usage.threshold, 80);
    let mut settings = defaults;
    settings.usage.sidebar = false;
    settings.usage.codex = false;
    settings.usage.antigravity = false;
    settings.usage.five_hour = false;
    settings.notifications.usage.near_limit = false;
    settings.notifications.usage.threshold = 60;
    let saved: AppSettings =
        serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
    assert_eq!(saved, settings);
    for badges in [false, true] {
        for agent in [false, true] {
            for alert in [false, true] {
                let usage = UsageSettings {
                    sidebar: badges,
                    codex: agent,
                    claude_code: agent,
                    antigravity: agent,
                    ..Default::default()
                };
                for runtime in [Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity] {
                    assert_eq!(usage.shows(runtime), agent);
                    assert_eq!(usage.badge(runtime), badges && agent);
                    assert_eq!(usage.checks(runtime, alert), (badges && agent) || alert);
                }
                assert!(!usage.shows(Runtime::Pi));
            }
        }
    }
}

#[test]
fn changes_diff_mode_defaults_to_unified_and_round_trips_split() {
    let defaults: AppSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(defaults.changes_diff_mode, DiffViewMode::Unified);

    let mut settings = defaults;
    settings.changes_diff_mode = DiffViewMode::Split;
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(json["changesDiffMode"], "split");

    let reloaded: AppSettings = serde_json::from_value(json).unwrap();
    assert_eq!(reloaded.changes_diff_mode, DiffViewMode::Split);

    let unknown: AppSettings = serde_json::from_str(r#"{"changesDiffMode":"future"}"#).unwrap();
    assert_eq!(unknown.changes_diff_mode, DiffViewMode::Unified);
}

#[test]
fn changes_bases_keys_by_checkout_and_branch_or_checkout_alone_and_auto_removes() {
    let temp = tempfile::tempdir().unwrap();
    let checkout_dir = temp.path().join("repo/.worktrees/feat-child");
    fs::create_dir_all(&checkout_dir).unwrap();
    let checkout = checkout_dir.as_path();
    let canonical = runner_core::app_paths::normalize_checkout_path(checkout);
    assert_eq!(
        changes_base_key(checkout, Some("feat/child")),
        format!("{}::feat/child", canonical.to_string_lossy())
    );
    assert_eq!(
        changes_base_key(checkout, None),
        canonical.to_string_lossy()
    );

    let mut settings = AppSettings::default();
    assert_eq!(settings.changes_base(checkout, Some("feat/child")), None);
    assert!(settings.set_changes_base(checkout, Some("feat/child"), Some("feat/umbrella")));
    assert!(!settings.set_changes_base(&canonical, Some("feat/child"), Some("feat/umbrella")));
    assert!(settings.set_changes_base(checkout, Some("other"), Some("origin/main")));
    assert!(settings.set_changes_base(checkout, None, Some("upstream/main")));

    assert_eq!(
        settings.changes_base(&canonical, Some("feat/child")),
        Some("feat/umbrella")
    );
    assert_eq!(
        settings.changes_base(&canonical, Some("other")),
        Some("origin/main")
    );
    assert_eq!(
        settings.changes_base(&canonical, None),
        Some("upstream/main")
    );
    runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
        assert_eq!(
            settings.changes_base_normalized(&canonical, Some("feat/child")),
            Some("feat/umbrella")
        );
        assert_eq!(
            settings.changes_base_normalized(&canonical, Some("other")),
            Some("origin/main")
        );
        assert_eq!(
            settings.changes_base_normalized(&canonical, None),
            Some("upstream/main")
        );

        let mut wsl_settings = AppSettings::default();
        wsl_settings.changes_bases.insert(
            r"\\wsl.localhost\Ubuntu\home\alice\Repo::feat/x".into(),
            "origin/main".into(),
        );
        assert_eq!(
            wsl_settings.changes_base_normalized(
                Path::new(r"\\wsl$\UBUNTU\home\alice\Repo"),
                Some("feat/x"),
            ),
            Some("origin/main")
        );
        assert_eq!(
            wsl_settings.changes_base_normalized(
                Path::new(r"\\wsl.localhost\ubuntu\home\alice\repo"),
                Some("feat/x"),
            ),
            None
        );
    });

    // Picking Auto (`None`) removes only that branch's entry regardless of path spelling.
    assert!(settings.set_changes_base(&canonical, Some("feat/child"), None));
    assert!(!settings.set_changes_base(checkout, Some("feat/child"), None));
    assert_eq!(settings.changes_base(checkout, Some("feat/child")), None);
    assert_eq!(
        settings.changes_base(checkout, Some("other")),
        Some("origin/main")
    );
    assert_eq!(settings.changes_base(checkout, None), Some("upstream/main"));

    // Round-trips JSON and accepts snake_case alias.
    let saved: AppSettings =
        serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
    assert_eq!(saved.changes_bases, settings.changes_bases);
    let aliased: AppSettings =
        serde_json::from_str(r#"{"changes_bases":{"/repo::feat/x":"feat/u"}}"#).unwrap();
    assert_eq!(
        aliased.changes_base(Path::new("/repo"), Some("feat/x")),
        Some("feat/u")
    );
}

#[test]
fn role_sidebar_settings_and_view_history_round_trip_migrate_and_prune() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");

    // Saved 0.22 settings with `projects` preset key, custom view order, filters, and folds
    // load cleanly as Workspace without resetting user selections or collapsing Roles.
    let v022_json = r#"{
        "sidebar": {
            "current": {"view": "projects"},
            "views": [
                {"preset": "active", "enabled": true, "pinnedSection": false, "statuses": {"running": true, "attention": true, "stopped": true}},
                {"preset": "projects", "enabled": true, "pinnedSection": true, "statuses": {"running": true, "attention": false, "stopped": false}}
            ]
        },
        "sidebarCollapsedProjects": ["proj-a"],
        "remoteSidebars": {
            "42": {
                "projectsOpen": true,
                "chatsOpen": false,
                "collapsedProjects": ["rproj-1"],
                "collapsedActiveGroups": ["agents", "terminals"]
            }
        }
    }"#;
    fs::write(&path, v022_json).unwrap();
    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!(
        loaded.sidebar.current,
        SidebarSelection::View(PresetKind::Projects)
    );
    assert_eq!(loaded.sidebar.views[0].preset, PresetKind::Active);
    assert!(!loaded.sidebar.views[0].pinned_section);
    assert!(!loaded.sidebar.views[0].roles_section);
    assert!(!loaded.sidebar.views[0].shows_roles_section());
    assert_eq!(loaded.sidebar.views[1].preset, PresetKind::Projects);
    assert!(!loaded.sidebar.views[1].roles_section);
    assert!(!loaded.sidebar.views[1].shows_roles_section());
    assert!(loaded.sidebar.views[1].statuses.running);
    assert!(!loaded.sidebar.views[1].statuses.stopped);
    assert!(loaded.sidebar_collapsed_projects.contains("proj-a"));
    assert!(loaded.sidebar_roles_open);
    assert!(loaded.sidebar_pinned_roles.is_empty());
    assert!(loaded.sidebar_collapsed_roles.is_empty());
    let remote = loaded.remote_sidebars.get("42").unwrap();
    assert!(
        remote.roles_open,
        "older saved remote sidebar settings default roles_open to true"
    );
    assert!(remote.pinned_roles.is_empty());
    assert!(remote.collapsed_roles.is_empty());

    // View history records without a 20-item cap, deduplicates, moves re-viewed to front,
    // stays separate per computer, survives save/load, migrates computer IDs, and prunes selectively.
    let mut settings = loaded;
    settings.sidebar_roles_open = false;
    settings.sidebar_pinned_roles = vec![
        " role-z ".into(),
        "".into(),
        "role-a".into(),
        "role-z".into(),
    ];
    settings.sidebar_collapsed_roles.insert("role-rev".into());
    settings.remote_sidebars.get_mut("42").unwrap().pinned_roles =
        vec![" reviewer ".into(), "rei".into(), "reviewer".into()];
    settings.remote_sidebars.insert(
        "host-other".into(),
        RemoteSidebarSettings {
            pinned_roles: vec!["ops".into()],
            ..Default::default()
        },
    );
    for i in 0..25 {
        assert!(settings.record_chat_viewed(None, &format!("local-{i}")));
    }
    assert!(settings.record_chat_viewed(None, "local-3"));
    assert!(!settings.record_chat_viewed(None, "local-3"));
    assert_eq!(settings.chat_view_history.len(), 25);
    assert_eq!(settings.chat_view_history[0], "local-3");
    assert_eq!(settings.chat_view_history[1], "local-24");

    assert!(settings.record_chat_viewed(Some("42"), "remote-a"));
    assert!(settings.record_chat_viewed(Some("42"), "remote-b"));
    assert!(settings.record_chat_viewed(Some("host-other"), "other-1"));
    settings.save(&path).unwrap();

    let mut reloaded = AppSettings::load(&path).unwrap();
    assert!(!reloaded.sidebar_roles_open);
    assert_eq!(
        reloaded.sidebar_pinned_roles,
        vec!["role-z".to_owned(), "role-a".to_owned()]
    );
    assert!(reloaded.sidebar_collapsed_roles.contains("role-rev"));
    assert_eq!(
        reloaded.remote_sidebars["42"].pinned_roles,
        vec!["reviewer".to_owned(), "rei".to_owned()]
    );
    assert_eq!(
        reloaded.remote_sidebars["host-other"].pinned_roles,
        vec!["ops".to_owned()]
    );
    assert_eq!(reloaded.chat_view_history_for(None).len(), 25);
    assert_eq!(reloaded.chat_view_history_for(None)[0], "local-3");
    assert_eq!(
        reloaded.chat_view_history_for(Some("42")),
        &["remote-b".to_owned(), "remote-a".to_owned()]
    );
    assert_eq!(
        reloaded.chat_view_history_for(Some("host-other")),
        &["other-1".to_owned()]
    );

    // Migrating a numeric relay host ID moves both remote_sidebars and remote_chat_view_history.
    let computer: runner_core::remote::Computer = serde_json::from_value(serde_json::json!({
        "id": "host-fp",
        "relayHostId": "42",
        "name": "Host",
        "fingerprint": "host-fp",
        "online": true,
        "paired": true,
        "thisComputer": false
    }))
    .unwrap();
    assert!(reloaded.migrate_remote_computers(&[computer]));
    assert!(!reloaded.remote_sidebars.contains_key("42"));
    assert_eq!(
        reloaded.remote_sidebars["host-fp"].pinned_roles,
        vec!["reviewer".to_owned(), "rei".to_owned()]
    );
    assert_eq!(
        reloaded.remote_sidebars["host-other"].pinned_roles,
        vec!["ops".to_owned()]
    );
    assert!(reloaded.chat_view_history_for(Some("42")).is_empty());
    assert_eq!(
        reloaded.chat_view_history_for(Some("host-fp")),
        &["remote-b".to_owned(), "remote-a".to_owned()]
    );

    // Pruning drops only gone sessions for the named computer and leaves others untouched.
    let live_local = std::collections::HashSet::from(["local-3".to_owned(), "local-10".to_owned()]);
    assert!(reloaded.prune_chat_view_history(None, &live_local));
    assert_eq!(
        reloaded.chat_view_history_for(None),
        &["local-3".to_owned(), "local-10".to_owned()]
    );
    assert_eq!(
        reloaded.chat_view_history_for(Some("host-fp")),
        &["remote-b".to_owned(), "remote-a".to_owned()]
    );
    let live_remote = std::collections::HashSet::from(["remote-a".to_owned()]);
    assert!(reloaded.prune_chat_view_history(Some("host-fp"), &live_remote));
    assert_eq!(
        reloaded.chat_view_history_for(Some("host-fp")),
        &["remote-a".to_owned()]
    );
    assert_eq!(
        reloaded.chat_view_history_for(Some("host-other")),
        &["other-1".to_owned()]
    );

    // Null legacy role pin lists load cleanly alongside explicit Active opt-outs.
    let null_pins_path = temp.path().join("null-role-pins.json");
    std::fs::write(
        &null_pins_path,
        r#"{
            "sidebar": {
                "current": { "view": "active" },
                "lastView": "active",
                "views": [
                    { "preset": "projects", "enabled": true, "rolesSection": true },
                    { "preset": "active", "enabled": true, "rolesSection": false }
                ]
            },
            "sidebarPinnedRoles": null,
            "remoteSidebars": {
                "host-null": {
                    "current": { "view": "active" },
                    "lastView": "active",
                    "pinnedRoles": null
                }
            }
        }"#,
    )
    .unwrap();
    let null_loaded = AppSettings::load(&null_pins_path).unwrap();
    assert!(null_loaded.sidebar_pinned_roles.is_empty());
    assert!(null_loaded.remote_sidebars["host-null"]
        .pinned_roles
        .is_empty());
    assert!(!null_loaded.sidebar.view(PresetKind::Projects).roles_section);
    assert!(!null_loaded.sidebar.view(PresetKind::Active).roles_section);
}
