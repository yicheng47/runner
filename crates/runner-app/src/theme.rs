use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use gpui::{rems, rgb, Hsla, Rems};
use runner_terminal::palette::{self, TerminalPalette};
use serde::{Deserialize, Deserializer, Serialize};

/// Bundled third-party theme licence notices, registered in [`crate::assets::Assets`] and platform packages.
pub(crate) const SHIPPED_NOTICES: &str = include_str!("../LICENSE.themes");

pub use crate::platform_fonts::{SYSTEM_MONOSPACE_FONT, UI_MONOSPACE_FONT};

/// Type scale. Every text size in the app goes through one of these so the
/// steps stay in one place and scale with the window's rem size (app zoom).
/// 9px: avatar initials and the smallest badges.
pub fn text_micro() -> Rems {
    rems(9. / 16.)
}

/// 10px: captions, counters, and timestamps.
pub fn text_caption() -> Rems {
    rems(10. / 16.)
}

/// 11px: secondary metadata next to a row's main text.
pub fn text_meta() -> Rems {
    rems(11. / 16.)
}

/// 12px: dense UI chrome such as rows, chips, and field hints.
pub fn text_ui() -> Rems {
    rems(12. / 16.)
}

/// 13px: body copy such as feed messages, ask prompts, and sidebar rows.
pub fn text_body() -> Rems {
    rems(13. / 16.)
}

/// 14px: row titles, form fields, and default buttons.
pub fn text_title() -> Rems {
    rems(14. / 16.)
}

/// 15px: overlay and dialog titles.
pub fn text_lead() -> Rems {
    rems(15. / 16.)
}

/// 16px: section headings and empty-state titles.
pub fn text_heading() -> Rems {
    rems(1.)
}

/// 20px: page titles.
pub fn text_display() -> Rems {
    rems(20. / 16.)
}

/// 24px: hero copy on empty states.
pub fn text_display_lg() -> Rems {
    rems(24. / 16.)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeIntent {
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LightTheme {
    #[default]
    RunnerLight,
    CatppuccinLatte,
    RosePineDawn,
    TokyoNightDay,
    GruvboxLight,
    SolarizedLight,
}

impl LightTheme {
    pub const ALL: [Self; 6] = [
        Self::RunnerLight,
        Self::CatppuccinLatte,
        Self::RosePineDawn,
        Self::TokyoNightDay,
        Self::GruvboxLight,
        Self::SolarizedLight,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::RunnerLight => "Runner Light",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::RosePineDawn => "Rosé Pine Dawn",
            Self::TokyoNightDay => "Tokyo Night Day",
            Self::GruvboxLight => "Gruvbox Light",
            Self::SolarizedLight => "Solarized Light",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::RunnerLight => "runner-light",
            Self::CatppuccinLatte => "catppuccin-latte",
            Self::RosePineDawn => "rose-pine-dawn",
            Self::TokyoNightDay => "tokyo-night-day",
            Self::GruvboxLight => "gruvbox-light",
            Self::SolarizedLight => "solarized-light",
        }
    }

    pub const fn variant(self) -> ThemeVariant {
        match self {
            Self::RunnerLight => ThemeVariant::RunnerLight,
            Self::CatppuccinLatte => ThemeVariant::CatppuccinLatte,
            Self::RosePineDawn => ThemeVariant::RosePineDawn,
            Self::TokyoNightDay => ThemeVariant::TokyoNightDay,
            Self::GruvboxLight => ThemeVariant::GruvboxLight,
            Self::SolarizedLight => ThemeVariant::SolarizedLight,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|theme| theme.key() == value)
    }
}

impl<'de> Deserialize<'de> for LightTheme {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_or_default(deserializer, Self::parse)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DarkTheme {
    #[default]
    #[serde(rename = "carbon")]
    Runner,
    CatppuccinMocha,
    RosePineMoon,
    TokyoNight,
    GruvboxDark,
    SolarizedDark,
}

impl DarkTheme {
    pub const ALL: [Self; 6] = [
        Self::Runner,
        Self::CatppuccinMocha,
        Self::RosePineMoon,
        Self::TokyoNight,
        Self::GruvboxDark,
        Self::SolarizedDark,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Runner => "Runner",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::RosePineMoon => "Rosé Pine Moon",
            Self::TokyoNight => "Tokyo Night",
            Self::GruvboxDark => "Gruvbox Dark",
            Self::SolarizedDark => "Solarized Dark",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Runner => "carbon",
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::RosePineMoon => "rose-pine-moon",
            Self::TokyoNight => "tokyo-night",
            Self::GruvboxDark => "gruvbox-dark",
            Self::SolarizedDark => "solarized-dark",
        }
    }

    pub const fn variant(self) -> ThemeVariant {
        match self {
            Self::Runner => ThemeVariant::Carbon,
            Self::CatppuccinMocha => ThemeVariant::CatppuccinMocha,
            Self::RosePineMoon => ThemeVariant::RosePineMoon,
            Self::TokyoNight => ThemeVariant::TokyoNight,
            Self::GruvboxDark => ThemeVariant::GruvboxDark,
            Self::SolarizedDark => ThemeVariant::SolarizedDark,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|theme| theme.key() == value)
    }
}

impl<'de> Deserialize<'de> for DarkTheme {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_or_default(deserializer, Self::parse)
    }
}

fn deserialize_or_default<'de, D: Deserializer<'de>, T: Default>(
    deserializer: D,
    parse: fn(&str) -> Option<T>,
) -> Result<T, D::Error> {
    let value = String::deserialize(deserializer)?;
    Ok(parse(value.as_str()).unwrap_or_default())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeVariant {
    #[default]
    Carbon,
    CatppuccinMocha,
    RosePineMoon,
    TokyoNight,
    GruvboxDark,
    SolarizedDark,
    RunnerLight,
    CatppuccinLatte,
    RosePineDawn,
    TokyoNightDay,
    GruvboxLight,
    SolarizedLight,
}

impl ThemeVariant {
    pub const ALL: [Self; 12] = [
        Self::Carbon,
        Self::CatppuccinMocha,
        Self::RosePineMoon,
        Self::TokyoNight,
        Self::GruvboxDark,
        Self::SolarizedDark,
        Self::RunnerLight,
        Self::CatppuccinLatte,
        Self::RosePineDawn,
        Self::TokyoNightDay,
        Self::GruvboxLight,
        Self::SolarizedLight,
    ];

    pub const fn is_light(self) -> bool {
        matches!(
            self,
            Self::RunnerLight
                | Self::CatppuccinLatte
                | Self::RosePineDawn
                | Self::TokyoNightDay
                | Self::GruvboxLight
                | Self::SolarizedLight
        )
    }

    pub const fn terminal_palette(self) -> TerminalPalette {
        match self {
            Self::Carbon => palette::RUNNER,
            Self::CatppuccinMocha => palette::CATPPUCCIN_MOCHA,
            Self::RosePineMoon => palette::ROSE_PINE_MOON,
            Self::TokyoNight => palette::TOKYO_NIGHT,
            Self::GruvboxDark => palette::GRUVBOX_DARK,
            Self::SolarizedDark => palette::SOLARIZED_DARK,
            Self::RunnerLight | Self::RosePineDawn => palette::ROSE_PINE_DAWN,
            Self::CatppuccinLatte => palette::CATPPUCCIN_LATTE,
            Self::TokyoNightDay => palette::TOKYO_NIGHT_DAY,
            Self::GruvboxLight => palette::GRUVBOX_LIGHT,
            Self::SolarizedLight => palette::SOLARIZED_LIGHT,
        }
    }
}

pub fn resolve_variant(
    intent: ThemeIntent,
    system_is_light: bool,
    light: LightTheme,
    dark: DarkTheme,
) -> ThemeVariant {
    let use_light = match intent {
        ThemeIntent::Auto => system_is_light,
        ThemeIntent::Light => true,
        ThemeIntent::Dark => false,
    };
    if use_light {
        light.variant()
    } else {
        dark.variant()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeColors {
    pub bg: u32,
    pub panel: u32,
    pub raised: u32,
    pub seg_selected: u32,
    pub seg_selected_border: u32,
    pub line: u32,
    pub line_strong: u32,
    pub sidebar: u32,
    pub sidebar_selected: u32,
    pub sidebar_selected_border: u32,
    pub surface_selected: u32,
    pub fg: u32,
    pub fg_2: u32,
    pub fg_3: u32,
    pub accent: u32,
    pub accent_ink: u32,
    pub warn: u32,
    pub danger: u32,
    pub info: u32,
}

pub const CARBON: ThemeColors = ThemeColors {
    bg: 0x1c1d23,
    panel: 0x24262d,
    raised: 0x2d2f38,
    seg_selected: 0x363842,
    seg_selected_border: 0x484b58,
    line: 0x2b2d36,
    line_strong: 0x393c47,
    sidebar: 0x15161a,
    sidebar_selected: 0x24262d,
    sidebar_selected_border: 0x30323a,
    surface_selected: 0x363842,
    fg: 0xdcdce0,
    fg_2: 0x9a9ba5,
    fg_3: 0x636570,
    accent: 0x00ff9c,
    accent_ink: 0x001f10,
    warn: 0xffb020,
    danger: 0xff4d6d,
    info: 0x39e5ff,
};

pub const CATPPUCCIN_MOCHA: ThemeColors = ThemeColors {
    bg: 0x1e1e2e,
    panel: 0x313244,
    raised: 0x45475a,
    seg_selected: 0x45475a,
    seg_selected_border: 0x5c5f77,
    line: 0x45475a,
    line_strong: 0x585b70,
    sidebar: 0x181825,
    sidebar_selected: 0x313244,
    sidebar_selected_border: 0x36364c,
    surface_selected: 0x585b70,
    fg: 0xcdd6f4,
    fg_2: 0xa6adc8,
    fg_3: 0x6c7086,
    accent: 0xcba6f7,
    accent_ink: 0x1e1e2e,
    warn: 0xf9e2af,
    danger: 0xf38ba8,
    info: 0x74c7ec,
};

pub const RUNNER_LIGHT: ThemeColors = ThemeColors {
    bg: 0xf2f3f5,
    panel: 0xf8f8fa,
    raised: 0xecedf1,
    seg_selected: 0xffffff,
    seg_selected_border: 0xc6c9d1,
    line: 0xd9dbe1,
    line_strong: 0xcdd0d7,
    sidebar: 0xe2e4e9,
    sidebar_selected: 0xf2f3f5,
    sidebar_selected_border: 0xcaced7,
    surface_selected: 0xd6d9e0,
    fg: 0x1c1d22,
    fg_2: 0x5f616b,
    fg_3: 0x9a9ca6,
    accent: 0x00a66a,
    accent_ink: 0xffffff,
    warn: 0xc27c0e,
    danger: 0xd63b57,
    info: 0x0a8fb3,
};

pub const CATPPUCCIN_LATTE: ThemeColors = ThemeColors {
    bg: 0xeff1f5,
    panel: 0xe6e9ef,
    raised: 0xffffff,
    seg_selected: 0xffffff,
    seg_selected_border: 0xb6bac8,
    line: 0xccd0da,
    line_strong: 0xbcc0cc,
    sidebar: 0xe6e9ef,
    sidebar_selected: 0xf4f5f8,
    sidebar_selected_border: 0xc8ccda,
    surface_selected: 0xdce0ea,
    fg: 0x4c4f69,
    fg_2: 0x6c6f85,
    fg_3: 0x8c8fa1,
    accent: 0x8839ef,
    accent_ink: 0xffffff,
    warn: 0xdf8e1d,
    danger: 0xd20f39,
    info: 0x209fb5,
};

pub const ROSE_PINE_MOON: ThemeColors = ThemeColors {
    bg: 0x232136,
    panel: 0x2a273f,
    raised: 0x393552,
    seg_selected: 0x3e3a59,
    seg_selected_border: 0x56526e,
    line: 0x393552,
    line_strong: 0x56526e,
    sidebar: 0x1b192b,
    sidebar_selected: 0x2a273f,
    sidebar_selected_border: 0x393552,
    surface_selected: 0x44415a,
    fg: 0xe0def4,
    fg_2: 0x908caa,
    fg_3: 0x6e6a86,
    accent: 0xea9a97,
    accent_ink: 0x232136,
    warn: 0xf6c177,
    danger: 0xeb6f92,
    info: 0x9ccfd8,
};

pub const TOKYO_NIGHT: ThemeColors = ThemeColors {
    bg: 0x1a1b26,
    panel: 0x24283b,
    raised: 0x2f3549,
    seg_selected: 0x333952,
    seg_selected_border: 0x474f72,
    line: 0x292e42,
    line_strong: 0x3b4261,
    sidebar: 0x13151f,
    sidebar_selected: 0x24283b,
    sidebar_selected_border: 0x323750,
    surface_selected: 0x3b4261,
    fg: 0xc0caf5,
    fg_2: 0xa9b1d6,
    fg_3: 0x565f89,
    accent: 0x7aa2f7,
    accent_ink: 0x1a1b26,
    warn: 0xe0af68,
    danger: 0xf7768e,
    info: 0x7dcfff,
};

pub const GRUVBOX_DARK: ThemeColors = ThemeColors {
    bg: 0x282828,
    panel: 0x32302f,
    raised: 0x3c3836,
    seg_selected: 0x49433f,
    seg_selected_border: 0x625850,
    line: 0x3c3836,
    line_strong: 0x504945,
    sidebar: 0x1d2021,
    sidebar_selected: 0x32302f,
    sidebar_selected_border: 0x433e3c,
    surface_selected: 0x504945,
    fg: 0xebdbb2,
    fg_2: 0xbdae93,
    fg_3: 0x928374,
    accent: 0xfe8019,
    accent_ink: 0x282828,
    warn: 0xfabd2f,
    danger: 0xfb4934,
    info: 0x83a598,
};

pub const SOLARIZED_DARK: ThemeColors = ThemeColors {
    bg: 0x002b36,
    panel: 0x073642,
    raised: 0x0e4552,
    seg_selected: 0x093b46,
    seg_selected_border: 0x1d5f6f,
    line: 0x0e4552,
    line_strong: 0x165361,
    sidebar: 0x002029,
    sidebar_selected: 0x073642,
    sidebar_selected_border: 0x124856,
    surface_selected: 0x165363,
    fg: 0x93a1a1,
    fg_2: 0x839496,
    fg_3: 0x586e75,
    accent: 0x268bd2,
    accent_ink: 0xffffff,
    warn: 0xb58900,
    danger: 0xdc322f,
    info: 0x2aa198,
};

pub const ROSE_PINE_DAWN: ThemeColors = ThemeColors {
    bg: 0xfaf4ed,
    panel: 0xfffaf3,
    raised: 0xf4ede8,
    seg_selected: 0xffffff,
    seg_selected_border: 0xc9c1be,
    line: 0xe8ded7,
    line_strong: 0xcecacd,
    sidebar: 0xf2e9e1,
    sidebar_selected: 0xf9f5f2,
    sidebar_selected_border: 0xcecacd,
    surface_selected: 0xdfdad9,
    fg: 0x575279,
    fg_2: 0x797593,
    fg_3: 0x9893a5,
    accent: 0x286983,
    accent_ink: 0xffffff,
    warn: 0xc47c18,
    danger: 0xb4637a,
    info: 0x3a7a85,
};

pub const TOKYO_NIGHT_DAY: ThemeColors = ThemeColors {
    bg: 0xe1e2e7,
    panel: 0xeaebf0,
    raised: 0xf4f5f8,
    seg_selected: 0xffffff,
    seg_selected_border: 0xa9afc6,
    line: 0xc4c8da,
    line_strong: 0xb4b8cc,
    sidebar: 0xd0d5e3,
    sidebar_selected: 0xeaecf2,
    sidebar_selected_border: 0xb2b7cc,
    surface_selected: 0xc4c8da,
    fg: 0x3760bf,
    fg_2: 0x52629e,
    fg_3: 0x848cb5,
    accent: 0x2e7de9,
    accent_ink: 0xffffff,
    warn: 0x8c6c3e,
    danger: 0xf52a65,
    info: 0x007197,
};

pub const GRUVBOX_LIGHT: ThemeColors = ThemeColors {
    bg: 0xfbf1c7,
    panel: 0xf2e5bc,
    raised: 0xf9f5d7,
    seg_selected: 0xfffdf2,
    seg_selected_border: 0xb8a688,
    line: 0xd5c4a1,
    line_strong: 0xbdae93,
    sidebar: 0xebdbb2,
    sidebar_selected: 0xf6eed5,
    sidebar_selected_border: 0xbdae93,
    surface_selected: 0xd5c4a1,
    fg: 0x3c3836,
    fg_2: 0x665c54,
    fg_3: 0x928374,
    accent: 0xaf3a03,
    accent_ink: 0xffffff,
    warn: 0xb57614,
    danger: 0xcc241d,
    info: 0x076678,
};

pub const SOLARIZED_LIGHT: ThemeColors = ThemeColors {
    bg: 0xfdf6e3,
    panel: 0xeee8d5,
    raised: 0xfdf9ee,
    seg_selected: 0xffffff,
    seg_selected_border: 0xc4ba9e,
    line: 0xe0d8c0,
    line_strong: 0xd3cab1,
    sidebar: 0xeee8d5,
    sidebar_selected: 0xf7f5ec,
    sidebar_selected_border: 0xd3cab1,
    surface_selected: 0xe4dcc4,
    fg: 0x586e75,
    fg_2: 0x657b83,
    fg_3: 0x93a1a1,
    accent: 0x268bd2,
    accent_ink: 0xffffff,
    warn: 0xb58900,
    danger: 0xdc322f,
    info: 0x2aa198,
};

static ACTIVE_VARIANT: AtomicU8 = AtomicU8::new(ThemeVariant::Carbon as u8);

pub fn set_active_variant(variant: ThemeVariant) {
    #[cfg(any(test, debug_assertions))]
    if testing::set_variant_if_scoped(variant) {
        return;
    }
    ACTIVE_VARIANT.store(variant as u8, Ordering::Relaxed);
}

pub fn active_variant() -> ThemeVariant {
    #[cfg(any(test, debug_assertions))]
    if let Some(variant) = testing::variant() {
        return variant;
    }
    let value = ACTIVE_VARIANT.load(Ordering::Relaxed);
    ThemeVariant::ALL
        .into_iter()
        .find(|variant| *variant as u8 == value)
        .unwrap_or_default()
}

pub const fn colors_for(variant: ThemeVariant) -> ThemeColors {
    match variant {
        ThemeVariant::Carbon => CARBON,
        ThemeVariant::CatppuccinMocha => CATPPUCCIN_MOCHA,
        ThemeVariant::RosePineMoon => ROSE_PINE_MOON,
        ThemeVariant::TokyoNight => TOKYO_NIGHT,
        ThemeVariant::GruvboxDark => GRUVBOX_DARK,
        ThemeVariant::SolarizedDark => SOLARIZED_DARK,
        ThemeVariant::RunnerLight => RUNNER_LIGHT,
        ThemeVariant::CatppuccinLatte => CATPPUCCIN_LATTE,
        ThemeVariant::RosePineDawn => ROSE_PINE_DAWN,
        ThemeVariant::TokyoNightDay => TOKYO_NIGHT_DAY,
        ThemeVariant::GruvboxLight => GRUVBOX_LIGHT,
        ThemeVariant::SolarizedLight => SOLARIZED_LIGHT,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AvatarColors {
    pub fixed: [u32; 8],
    pub accent: u32,
    pub warn: u32,
}

pub const DARK_AVATAR_FIXED: [u32; 8] = [
    0xff8a4c, 0xc792ea, 0xf07178, 0x62d9f5, 0xa3e635, 0x7aa2f7, 0xff6b9d, 0xc3e88d,
];

const RUNNER_LIGHT_AVATAR: AvatarColors = AvatarColors {
    fixed: [
        0xb84e12, 0x7c3aed, 0xd02b49, 0x087896, 0x457c0d, 0x2f64e0, 0xc92a6a, 0x2c7d41,
    ],
    accent: 0x007e51,
    warn: 0x9a620b,
};

const CATPPUCCIN_LATTE_AVATAR: AvatarColors = AvatarColors {
    fixed: [
        0xc45313, 0x7c3aed, 0xd63a56, 0x0980a0, 0x4a840e, 0x2f64e0, 0xc92a6a, 0x2f8545,
    ],
    accent: 0x8839ef,
    warn: 0xa46815,
};

const ROSE_PINE_DAWN_AVATAR: AvatarColors = AvatarColors {
    fixed: [
        0xbf5113, 0x7c3aed, 0xd43350, 0x097d9c, 0x48810e, 0x2f64e0, 0xc92a6a, 0x2e8244,
    ],
    accent: 0x286983,
    warn: 0xa16614,
};

const TOKYO_NIGHT_DAY_AVATAR: AvatarColors = AvatarColors {
    fixed: [
        0xad4911, 0x7c3aed, 0xc32945, 0x08708d, 0x41740d, 0x265ddf, 0xc02865, 0x29753d,
    ],
    accent: 0x1664ce,
    warn: 0x7f6238,
};

const GRUVBOX_LIGHT_AVATAR: AvatarColors = AvatarColors {
    fixed: [
        0xa64610, 0x7834ec, 0xbc2742, 0x086c87, 0x3e6f0c, 0x2159db, 0xb82761, 0x28713a,
    ],
    accent: 0xaf3a03,
    warn: 0x89590f,
};

const SOLARIZED_LIGHT_AVATAR: AvatarColors = AvatarColors {
    fixed: [
        0xc25213, 0x7c3aed, 0xd53854, 0x097f9e, 0x49830e, 0x2f64e0, 0xc92a6a, 0x2f8445,
    ],
    accent: 0x217ab8,
    warn: 0x936f00,
};

pub const fn avatar_colors_for(variant: ThemeVariant) -> AvatarColors {
    match variant {
        ThemeVariant::Carbon => AvatarColors {
            fixed: DARK_AVATAR_FIXED,
            accent: CARBON.accent,
            warn: CARBON.warn,
        },
        ThemeVariant::CatppuccinMocha => AvatarColors {
            fixed: DARK_AVATAR_FIXED,
            accent: CATPPUCCIN_MOCHA.accent,
            warn: CATPPUCCIN_MOCHA.warn,
        },
        ThemeVariant::RosePineMoon => AvatarColors {
            fixed: DARK_AVATAR_FIXED,
            accent: ROSE_PINE_MOON.accent,
            warn: ROSE_PINE_MOON.warn,
        },
        ThemeVariant::TokyoNight => AvatarColors {
            fixed: DARK_AVATAR_FIXED,
            accent: TOKYO_NIGHT.accent,
            warn: TOKYO_NIGHT.warn,
        },
        ThemeVariant::GruvboxDark => AvatarColors {
            fixed: DARK_AVATAR_FIXED,
            accent: GRUVBOX_DARK.accent,
            warn: GRUVBOX_DARK.warn,
        },
        ThemeVariant::SolarizedDark => AvatarColors {
            fixed: DARK_AVATAR_FIXED,
            accent: SOLARIZED_DARK.accent,
            warn: SOLARIZED_DARK.warn,
        },
        ThemeVariant::RunnerLight => RUNNER_LIGHT_AVATAR,
        ThemeVariant::CatppuccinLatte => CATPPUCCIN_LATTE_AVATAR,
        ThemeVariant::RosePineDawn => ROSE_PINE_DAWN_AVATAR,
        ThemeVariant::TokyoNightDay => TOKYO_NIGHT_DAY_AVATAR,
        ThemeVariant::GruvboxLight => GRUVBOX_LIGHT_AVATAR,
        ThemeVariant::SolarizedLight => SOLARIZED_LIGHT_AVATAR,
    }
}

pub fn avatar_colors() -> AvatarColors {
    avatar_colors_for(active_variant())
}

pub fn colors() -> ThemeColors {
    colors_for(active_variant())
}

fn color(value: u32) -> Hsla {
    rgb(value).into()
}

pub fn bg() -> Hsla {
    color(colors().bg)
}

pub fn panel() -> Hsla {
    color(colors().panel)
}

pub fn raised() -> Hsla {
    color(colors().raised)
}

pub fn seg_selected() -> Hsla {
    color(colors().seg_selected)
}

pub fn seg_selected_border() -> Hsla {
    color(colors().seg_selected_border)
}

pub fn text() -> Hsla {
    color(colors().fg)
}

pub fn muted() -> Hsla {
    color(colors().fg_2)
}

pub fn faint() -> Hsla {
    color(colors().fg_3)
}

pub fn accent() -> Hsla {
    color(colors().accent)
}

pub fn accent_ink() -> Hsla {
    color(colors().accent_ink)
}

pub fn border() -> Hsla {
    color(colors().line)
}

pub fn border_strong() -> Hsla {
    color(colors().line_strong)
}

pub fn sidebar() -> Hsla {
    color(colors().sidebar)
}

pub fn sidebar_selected() -> Hsla {
    color(colors().sidebar_selected)
}

pub fn sidebar_selected_border() -> Hsla {
    color(colors().sidebar_selected_border)
}

pub fn surface_selected() -> Hsla {
    color(colors().surface_selected)
}

static GLASS: AtomicBool = AtomicBool::new(false);

pub fn set_glass(glass: bool) {
    #[cfg(any(test, debug_assertions))]
    if testing::set_glass_if_scoped(glass) {
        return;
    }
    GLASS.store(glass, Ordering::Relaxed);
}

pub fn is_glass() -> bool {
    #[cfg(any(test, debug_assertions))]
    if let Some(glass) = testing::glass() {
        return glass;
    }
    GLASS.load(Ordering::Relaxed)
}

/// Corner radius of the main panels (conversation, settings and sidebar
/// islands), in px before zoom. Mirrors the `panel_corner_radius` app
/// setting; 0 is square. The initial value is that setting's default.
static PANEL_CORNER_RADIUS: AtomicU32 = AtomicU32::new(10f32.to_bits());

pub fn set_panel_corner_radius(radius: f32) {
    #[cfg(any(test, debug_assertions))]
    if testing::set_panel_corner_radius_if_scoped(radius) {
        return;
    }
    PANEL_CORNER_RADIUS.store(radius.to_bits(), Ordering::Relaxed);
}

pub fn panel_corner_radius() -> f32 {
    #[cfg(any(test, debug_assertions))]
    if let Some(radius) = testing::panel_corner_radius() {
        return radius;
    }
    f32::from_bits(PANEL_CORNER_RADIUS.load(Ordering::Relaxed))
}

pub fn chrome() -> Hsla {
    if is_glass() {
        with_alpha(
            sidebar(),
            if active_variant().is_light() {
                0.90
            } else {
                0.89
            },
        )
    } else {
        sidebar()
    }
}

pub fn chrome_border() -> Hsla {
    if is_glass() {
        with_alpha(
            if active_variant().is_light() {
                text()
            } else {
                gpui::white()
            },
            if active_variant().is_light() {
                0.094
            } else {
                0.071
            },
        )
    } else {
        border()
    }
}

/// Opaque panel chip in dark themes (#1649); a 55% frosted veil of `seg_selected`
/// in light themes so it stays calm over dark Glass wallpapers while matching
/// `sidebar_selected` in Solid and over bright wallpapers.
pub fn chrome_selected() -> Hsla {
    if active_variant().is_light() {
        with_alpha(seg_selected(), 0.55)
    } else {
        sidebar_selected()
    }
}

/// Hairline rim around sidebar selections and linked groups.
pub fn chrome_selected_border() -> Hsla {
    if active_variant().is_light() {
        with_alpha(text(), 0.12)
    } else {
        with_alpha(gpui::white(), 0.10)
    }
}

/// An idle linked group's card, sitting softly between the sidebar and a selection.
pub fn chrome_group() -> Hsla {
    if active_variant().is_light() {
        with_alpha(seg_selected(), 0.24)
    } else {
        surface_tint(sidebar(), sidebar_selected(), 0.5)
    }
}

pub fn chrome_hover() -> Hsla {
    if active_variant().is_light() {
        with_alpha(seg_selected(), 0.35)
    } else {
        let selected = chrome_selected();
        with_alpha(selected, selected.a * 0.4)
    }
}

pub fn danger() -> Hsla {
    color(colors().danger)
}

pub fn warning() -> Hsla {
    color(colors().warn)
}

/// Find-in-terminal highlights are app colours, not terminal palette ones, so
/// they read over any ANSI colour: a tint for every match and a solid fill,
/// outline and text for the current one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FindHighlight {
    pub tint: Hsla,
    pub current: Hsla,
    pub outline: Hsla,
    pub text: Hsla,
}

pub fn find_highlight() -> FindHighlight {
    if active_variant().is_light() {
        FindHighlight {
            tint: with_alpha(color(0xf2b544), 0.35),
            current: color(0xf2b544),
            outline: color(0xc27c0e),
            text: color(0x1c1d22),
        }
    } else {
        FindHighlight {
            tint: with_alpha(color(0xffb020), 0.25),
            current: color(0xffb020),
            outline: color(0xffd27a),
            text: color(0x18191f),
        }
    }
}

pub fn info() -> Hsla {
    color(colors().info)
}

pub fn scrim() -> Hsla {
    gpui::hsla(
        0.,
        0.,
        0.,
        if active_variant().is_light() {
            0.2
        } else {
            0.35
        },
    )
}

pub fn window_close_hover() -> Hsla {
    color(0xc42b1c)
}

pub fn window_close_hover_ink() -> Hsla {
    color(0xffffff)
}

pub const SURFACE_BG_TINT: f32 = 0.085;
pub const SURFACE_BORDER_TINT: f32 = 0.30;

pub fn with_alpha(mut color: Hsla, alpha: f32) -> Hsla {
    color.a = alpha;
    color
}

pub fn surface_tint(base: Hsla, tone: Hsla, alpha: f32) -> Hsla {
    let base: gpui::Rgba = base.into();
    let tone: gpui::Rgba = tone.into();
    let alpha = alpha.clamp(0., 1.);
    let inv = 1. - alpha;
    gpui::Rgba {
        r: base.r * inv + tone.r * alpha,
        g: base.g * inv + tone.g * alpha,
        b: base.b * inv + tone.b * alpha,
        a: 1.,
    }
    .into()
}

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

pub(crate) fn contrast_ratio(a: gpui::Rgba, b: gpui::Rgba) -> f64 {
    let (la, lb) = (srgb_luminance(a), srgb_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Keep the hue and saturation, with headroom for rounding in small text on tinted surfaces.
pub(crate) fn text_on_surface(tone: Hsla, surface: gpui::Rgba) -> Hsla {
    const MIN_CONTRAST: f64 = 4.8;
    if contrast_ratio(tone.to_rgb(), surface) >= MIN_CONTRAST {
        return tone;
    }
    let is_light = active_variant().is_light();
    let (mut lo, mut hi) = if is_light {
        (0.0_f32, tone.l)
    } else {
        (tone.l, 1.0_f32)
    };
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        let candidate = gpui::hsla(tone.h, tone.s, mid, 1.);
        if contrast_ratio(candidate.to_rgb(), surface) >= MIN_CONTRAST {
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
    gpui::hsla(tone.h, tone.s, if is_light { lo } else { hi }, 1.)
}

pub fn surface_bg(tone: Hsla) -> Hsla {
    surface_tint(panel(), tone, SURFACE_BG_TINT)
}

pub fn surface_border(tone: Hsla) -> Hsla {
    surface_tint(panel(), tone, SURFACE_BORDER_TINT)
}

#[cfg(any(test, debug_assertions))]
pub mod testing {
    use super::ThemeVariant;
    use std::{cell::Cell, marker::PhantomData, rc::Rc};

    #[derive(Clone, Copy)]
    struct State {
        variant: ThemeVariant,
        glass: bool,
        panel_corner_radius: f32,
    }

    thread_local! { static OVERRIDE: Cell<Option<State>> = const { Cell::new(None) }; }

    pub(super) fn variant() -> Option<ThemeVariant> {
        OVERRIDE.get().map(|state| state.variant)
    }

    pub(super) fn glass() -> Option<bool> {
        OVERRIDE.get().map(|state| state.glass)
    }

    pub(super) fn panel_corner_radius() -> Option<f32> {
        OVERRIDE.get().map(|state| state.panel_corner_radius)
    }

    pub(super) fn set_variant_if_scoped(variant: ThemeVariant) -> bool {
        if let Some(mut state) = OVERRIDE.get() {
            state.variant = variant;
            OVERRIDE.set(Some(state));
            true
        } else {
            false
        }
    }

    pub(super) fn set_glass_if_scoped(glass: bool) -> bool {
        if let Some(mut state) = OVERRIDE.get() {
            state.glass = glass;
            OVERRIDE.set(Some(state));
            true
        } else {
            false
        }
    }

    pub(super) fn set_panel_corner_radius_if_scoped(radius: f32) -> bool {
        if let Some(mut state) = OVERRIDE.get() {
            state.panel_corner_radius = radius;
            OVERRIDE.set(Some(state));
            true
        } else {
            false
        }
    }

    pub struct ThemeScope {
        previous: Option<State>,
        _thread: PhantomData<Rc<()>>,
    }

    impl Drop for ThemeScope {
        fn drop(&mut self) {
            OVERRIDE.set(self.previous);
        }
    }

    // Explicit opt-in also works for binary tests linking the non-test library.
    pub fn scope() -> ThemeScope {
        let state = State {
            variant: super::active_variant(),
            glass: super::is_glass(),
            panel_corner_radius: super::panel_corner_radius(),
        };
        ThemeScope {
            previous: OVERRIDE.replace(Some(state)),
            _thread: PhantomData,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_theme_restores_outer_state_after_nested_scope_and_unwind() {
        let outer = testing::scope();
        set_active_variant(ThemeVariant::Carbon);
        set_glass(true);
        {
            let _inner = testing::scope();
            set_active_variant(ThemeVariant::RunnerLight);
            set_glass(false);
            assert_eq!(active_variant(), ThemeVariant::RunnerLight);
            assert!(!is_glass());
        }
        assert_eq!(active_variant(), ThemeVariant::Carbon);
        assert!(is_glass());
        let result = std::panic::catch_unwind(|| {
            let _inner = testing::scope();
            set_active_variant(ThemeVariant::CatppuccinMocha);
            set_glass(false);
            panic!("unwind a theme scope");
        });
        assert!(result.is_err());
        assert_eq!(active_variant(), ThemeVariant::Carbon);
        assert!(is_glass());
        drop(outer);
        assert!(testing::variant().is_none());
        assert!(testing::glass().is_none());
    }

    #[test]
    fn glass_changes_only_chrome() {
        let _guard = crate::theme_snapshot::ThemeGuard::new();
        for variant in ThemeVariant::ALL {
            set_active_variant(variant);
            set_glass(false);
            assert_eq!(chrome(), sidebar());
            let expected_selected = if variant.is_light() {
                with_alpha(seg_selected(), 0.55)
            } else {
                sidebar_selected()
            };
            assert_eq!(chrome_selected(), expected_selected);
            let opaque_bg = bg();
            let opaque_panel = panel();
            let opaque_raised = raised();
            let opaque_seg_selected = seg_selected();
            let opaque_seg_selected_border = seg_selected_border();
            let opaque_selection = sidebar_selected();
            set_glass(true);
            assert_eq!(
                chrome(),
                with_alpha(sidebar(), if variant.is_light() { 0.90 } else { 0.89 })
            );
            assert_eq!(bg(), opaque_bg);
            assert_eq!(panel(), opaque_panel);
            assert_eq!(raised(), opaque_raised);
            assert_eq!(seg_selected(), opaque_seg_selected);
            assert_eq!(seg_selected_border(), opaque_seg_selected_border);
            assert_eq!(sidebar_selected(), opaque_selection);
            assert_eq!(raised().a, 1.);
            assert_eq!(seg_selected().a, 1.);
            assert_eq!(seg_selected_border().a, 1.);
            assert_eq!(bg().a, 1.);
            assert_eq!(panel().a, 1.);
        }
    }

    #[test]
    fn resolves_auto_and_explicit_intents() {
        assert_eq!(
            resolve_variant(
                ThemeIntent::Auto,
                true,
                LightTheme::CatppuccinLatte,
                DarkTheme::Runner,
            ),
            ThemeVariant::CatppuccinLatte
        );
        assert_eq!(
            resolve_variant(
                ThemeIntent::Auto,
                false,
                LightTheme::RunnerLight,
                DarkTheme::CatppuccinMocha,
            ),
            ThemeVariant::CatppuccinMocha
        );
        assert_eq!(
            resolve_variant(
                ThemeIntent::Light,
                false,
                LightTheme::RunnerLight,
                DarkTheme::CatppuccinMocha,
            ),
            ThemeVariant::RunnerLight
        );
        assert_eq!(
            resolve_variant(
                ThemeIntent::Dark,
                true,
                LightTheme::CatppuccinLatte,
                DarkTheme::Runner,
            ),
            ThemeVariant::Carbon
        );
    }

    #[test]
    fn runner_light_is_the_default_and_migrates_codex() {
        assert_eq!(LightTheme::default(), LightTheme::RunnerLight);
        assert_eq!(DarkTheme::default(), DarkTheme::Runner);
        assert_eq!(
            serde_json::from_str::<LightTheme>(r#""codex""#).unwrap(),
            LightTheme::RunnerLight
        );
        assert_eq!(
            serde_json::from_str::<DarkTheme>(r#""unknown-theme""#).unwrap(),
            DarkTheme::Runner
        );
        for intent in [ThemeIntent::Auto, ThemeIntent::Light] {
            assert_eq!(
                resolve_variant(intent, true, LightTheme::default(), DarkTheme::default()),
                ThemeVariant::RunnerLight
            );
        }
        for light in LightTheme::ALL {
            assert!(light.variant().is_light(), "{light:?}");
        }
        for dark in DarkTheme::ALL {
            assert!(!dark.variant().is_light(), "{dark:?}");
            assert_eq!(DarkTheme::parse(dark.key()), Some(dark), "{dark:?}");
        }
    }

    #[test]
    fn every_variant_maps_to_matching_lightness_terminal_palette() {
        for variant in ThemeVariant::ALL {
            assert_eq!(
                variant.terminal_palette().is_light(),
                variant.is_light(),
                "{variant:?}"
            );
        }
    }

    #[test]
    fn shipped_theme_notices_credit_non_runner_families() {
        for credit in [
            "Catppuccin",
            "Rosé Pine",
            "Tokyo Night",
            "Apache License",
            "Gruvbox",
            "Solarized",
        ] {
            assert!(SHIPPED_NOTICES.contains(credit), "{credit}");
        }
    }

    #[test]
    fn runner_light_matches_the_signed_off_tokens() {
        assert_eq!(
            RUNNER_LIGHT,
            ThemeColors {
                bg: 0xf2f3f5,
                panel: 0xf8f8fa,
                raised: 0xecedf1,
                seg_selected: 0xffffff,
                seg_selected_border: 0xc6c9d1,
                line: 0xd9dbe1,
                line_strong: 0xcdd0d7,
                sidebar: 0xe2e4e9,
                sidebar_selected: 0xf2f3f5,
                sidebar_selected_border: 0xcaced7,
                surface_selected: 0xd6d9e0,
                fg: 0x1c1d22,
                fg_2: 0x5f616b,
                fg_3: 0x9a9ca6,
                accent: 0x00a66a,
                accent_ink: 0xffffff,
                warn: 0xc27c0e,
                danger: 0xd63b57,
                info: 0x0a8fb3,
            }
        );
        assert_eq!(CARBON.sidebar, 0x15161a);
        assert_eq!(CARBON.bg, 0x1c1d23);
        assert_eq!(CARBON.panel, 0x24262d);
        assert_eq!(CARBON.raised, 0x2d2f38);
        assert_eq!(CARBON.seg_selected, 0x363842);
        assert_eq!(CARBON.seg_selected_border, 0x484b58);
        assert_eq!(CARBON.surface_selected, 0x363842);
        assert_eq!(CARBON.fg_3, 0x636570);
    }

    #[test]
    fn sidebar_selection_lifts_above_group_and_sidebar_across_all_themes() {
        let _guard = crate::theme_snapshot::ThemeGuard::new();
        let composite_over = |fg: Hsla, bg: Hsla| {
            let fg: gpui::Rgba = fg.into();
            let bg: gpui::Rgba = bg.into();
            let a = fg.a.clamp(0., 1.);
            let inv = 1. - a;
            Hsla::from(gpui::Rgba {
                r: fg.r * a + bg.r * inv,
                g: fg.g * a + bg.g * inv,
                b: fg.b * a + bg.b * inv,
                a: 1.,
            })
        };
        let luminance = |color: Hsla| {
            let color: gpui::Rgba = color.into();
            let channel = |c: f32| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
        };
        for glass in [false, true] {
            set_glass(glass);
            for variant in ThemeVariant::ALL {
                set_active_variant(variant);
                if variant.is_light() {
                    assert_eq!(
                        chrome_selected(),
                        with_alpha(seg_selected(), 0.55),
                        "{variant:?}"
                    );
                    assert_eq!(
                        chrome_group(),
                        with_alpha(seg_selected(), 0.24),
                        "{variant:?}"
                    );
                    assert_eq!(
                        chrome_hover(),
                        with_alpha(seg_selected(), 0.35),
                        "{variant:?}"
                    );
                    assert_eq!(chrome_selected_border().a, 0.12, "{variant:?}");
                    let backdrops = if glass {
                        [
                            composite_over(chrome(), gpui::black()),
                            composite_over(chrome(), gpui::white()),
                        ]
                    } else {
                        [sidebar(), sidebar()]
                    };
                    for base in backdrops {
                        let base_l = luminance(base);
                        let group_l = luminance(composite_over(chrome_group(), base));
                        let hover_l = luminance(composite_over(chrome_hover(), base));
                        let sel_l = luminance(composite_over(chrome_selected(), base));
                        assert!(
                            base_l < group_l && group_l < hover_l && hover_l < sel_l,
                            "{variant:?}: light sidebar ladder must rise sidebar < group < hover < selected"
                        );
                    }
                    let expected_solid: gpui::Rgba =
                        surface_tint(sidebar(), seg_selected(), 0.55).into();
                    let actual_solid: gpui::Rgba = sidebar_selected().into();
                    for (a, e) in [
                        (actual_solid.r, expected_solid.r),
                        (actual_solid.g, expected_solid.g),
                        (actual_solid.b, expected_solid.b),
                    ] {
                        assert!(
                            ((a - e) * 255.).abs() <= 1.0,
                            "{variant:?}: opaque sidebar_selected should match Solid frosted veil"
                        );
                    }
                } else {
                    assert_eq!(chrome_selected(), sidebar_selected(), "{variant:?}");
                    assert_eq!(chrome_group().a, 1., "{variant:?}");
                    assert_eq!(chrome_selected_border().a, 0.10, "{variant:?}");
                    let (sidebar_l, group_l, selected_l) = (
                        luminance(sidebar()),
                        luminance(chrome_group()),
                        luminance(chrome_selected()),
                    );
                    assert!(
                        sidebar_l.min(selected_l) < group_l && group_l < sidebar_l.max(selected_l),
                        "{variant:?}: the idle group card sits between the sidebar and a selection"
                    );
                }
            }
        }
        for dark in DarkTheme::ALL {
            let colors = colors_for(dark.variant());
            assert_eq!(colors.sidebar_selected, colors.panel, "{dark:?}");
        }
    }

    #[test]
    fn panel_menu_selection_and_highlight_lift_off_the_panel() {
        let _guard = crate::theme_snapshot::ThemeGuard::new();
        let luminance = |color: Hsla| {
            let color: gpui::Rgba = color.into();
            0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b
        };
        for variant in ThemeVariant::ALL {
            set_active_variant(variant);
            let panel = panel();
            let selected = surface_tint(panel, surface_selected(), 1.);
            let highlight = surface_tint(panel, surface_selected(), 0.6);
            let lift = |color: Hsla| (luminance(color) - luminance(panel)).abs();
            assert!(
                lift(highlight) > 0. && lift(selected) > lift(highlight),
                "{variant:?}: a panel menu's highlight and selection must lift off the panel"
            );
        }
    }

    #[test]
    fn every_theme_elevates_workspace_over_a_darker_sidebar() {
        fn luminance(hex: u32) -> f64 {
            let channel = |shift: u32| {
                let s = f64::from((hex >> shift) & 0xff) / 255.0;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        }

        assert_eq!(DarkTheme::ALL.len(), 6);
        assert_eq!(DarkTheme::ALL[0], DarkTheme::Runner);
        for variant in ThemeVariant::ALL {
            let colors = colors_for(variant);
            assert!(
                luminance(colors.sidebar) < luminance(colors.bg),
                "{variant:?}: sidebar #{:06x} must be darker than bg #{:06x}",
                colors.sidebar,
                colors.bg
            );
            if variant.is_light() {
                let floor = luminance(colors.bg)
                    .min(luminance(colors.panel))
                    .min(luminance(colors.raised));
                assert!(
                    luminance(colors.surface_selected) < floor,
                    "{variant:?}: surface_selected #{:06x} must be darker than bg/panel/raised",
                    colors.surface_selected
                );
            } else {
                let ceiling = luminance(colors.bg)
                    .max(luminance(colors.panel))
                    .max(luminance(colors.raised));
                assert!(
                    luminance(colors.surface_selected) > ceiling,
                    "{variant:?}: surface_selected #{:06x} must lift above bg/panel/raised",
                    colors.surface_selected
                );
            }
        }
    }

    #[test]
    fn segmented_selection_tokens_stay_distinct_and_readable_across_all_themes() {
        fn luminance(hex: u32) -> f64 {
            let channel = |shift: u32| {
                let s = f64::from((hex >> shift) & 0xff) / 255.0;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        }
        fn contrast(a: u32, b: u32) -> f64 {
            let (la, lb) = (luminance(a), luminance(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        }

        let _scope = testing::scope();
        for variant in ThemeVariant::ALL {
            set_active_variant(variant);
            let colors = colors_for(variant);
            assert_eq!(seg_selected(), color(colors.seg_selected), "{variant:?}");
            assert_eq!(
                seg_selected_border(),
                color(colors.seg_selected_border),
                "{variant:?}"
            );
            assert_ne!(colors.seg_selected, colors.bg, "{variant:?}");
            assert_ne!(
                colors.seg_selected_border, colors.seg_selected,
                "{variant:?}"
            );
            assert_ne!(colors.seg_selected_border, colors.bg, "{variant:?}");

            let lum_bg = luminance(colors.bg);
            let lum_panel = luminance(colors.panel);
            let lum_sel = luminance(colors.seg_selected);
            let lum_border = luminance(colors.seg_selected_border);

            if variant.is_light() {
                assert!(
                    lum_sel > lum_bg && lum_sel >= lum_panel && lum_sel >= luminance(colors.raised),
                    "{variant:?}: light seg_selected should lift brighter than track/panel/raised"
                );
                assert!(
                    lum_border < lum_bg,
                    "{variant:?}: light seg_selected_border should frame the pill darker than bg"
                );
                assert!(
                    contrast(colors.seg_selected, colors.bg) >= 1.07,
                    "{variant:?}: fill/bg contrast {:.2}",
                    contrast(colors.seg_selected, colors.bg)
                );
                assert!(
                    contrast(colors.seg_selected_border, colors.seg_selected) >= 1.60,
                    "{variant:?}: border/fill contrast {:.2}",
                    contrast(colors.seg_selected_border, colors.seg_selected)
                );
                assert!(
                    contrast(colors.seg_selected_border, colors.bg) >= 1.45,
                    "{variant:?}: border/bg contrast {:.2}",
                    contrast(colors.seg_selected_border, colors.bg)
                );
                assert!(
                    contrast(colors.fg, colors.seg_selected) >= 5.0,
                    "{variant:?}: fg/fill contrast {:.2}",
                    contrast(colors.fg, colors.seg_selected)
                );
            } else {
                assert!(
                    lum_sel > lum_panel && lum_panel > lum_bg,
                    "{variant:?}: dark seg_selected should lift brighter than panel and bg"
                );
                assert!(
                    lum_border > lum_sel,
                    "{variant:?}: dark seg_selected_border should lift brighter than seg_selected"
                );
                assert!(
                    contrast(colors.seg_selected, colors.bg) >= 1.20,
                    "{variant:?}: fill/bg contrast {:.2}",
                    contrast(colors.seg_selected, colors.bg)
                );
                assert!(
                    contrast(colors.seg_selected_border, colors.seg_selected) >= 1.20,
                    "{variant:?}: border/fill contrast {:.2}",
                    contrast(colors.seg_selected_border, colors.seg_selected)
                );
                assert!(
                    contrast(colors.seg_selected_border, colors.bg) >= 1.65,
                    "{variant:?}: border/bg contrast {:.2}",
                    contrast(colors.seg_selected_border, colors.bg)
                );
                assert!(
                    contrast(colors.fg, colors.seg_selected) >= 4.5,
                    "{variant:?}: fg/fill contrast {:.2}",
                    contrast(colors.fg, colors.seg_selected)
                );
            }
        }
    }

    #[test]
    fn find_highlights_match_the_signed_off_tokens() {
        let _scope = testing::scope();
        for (variant, tint, current, outline, text) in [
            (
                ThemeVariant::Carbon,
                (0xffb020, 0.25),
                0xffb020,
                0xffd27a,
                0x18191f,
            ),
            (
                ThemeVariant::CatppuccinMocha,
                (0xffb020, 0.25),
                0xffb020,
                0xffd27a,
                0x18191f,
            ),
            (
                ThemeVariant::RunnerLight,
                (0xf2b544, 0.35),
                0xf2b544,
                0xc27c0e,
                0x1c1d22,
            ),
            (
                ThemeVariant::CatppuccinLatte,
                (0xf2b544, 0.35),
                0xf2b544,
                0xc27c0e,
                0x1c1d22,
            ),
        ] {
            set_active_variant(variant);
            assert_eq!(
                find_highlight(),
                FindHighlight {
                    tint: with_alpha(color(tint.0), tint.1),
                    current: color(current),
                    outline: color(outline),
                    text: color(text),
                },
                "{variant:?}"
            );
        }
    }

    #[test]
    fn shipped_roles_match_react_tokens() {
        assert_eq!(CARBON.accent, 0x00ff9c);
        assert_eq!(CATPPUCCIN_MOCHA.sidebar_selected, 0x313244);
        assert_eq!(RUNNER_LIGHT.panel, 0xf8f8fa);
        assert_eq!(CATPPUCCIN_LATTE.sidebar_selected_border, 0xc8ccda);
    }

    #[test]
    fn surface_tint_derives_signed_off_dark_and_light_feedback_tokens_across_all_themes() {
        fn to_hex(color: Hsla) -> u32 {
            let rgba: gpui::Rgba = color.into();
            let r = (rgba.r * 255.).round().clamp(0., 255.) as u32;
            let g = (rgba.g * 255.).round().clamp(0., 255.) as u32;
            let b = (rgba.b * 255.).round().clamp(0., 255.) as u32;
            (r << 16) | (g << 8) | b
        }
        fn luminance(hex: u32) -> f64 {
            let channel = |shift: u32| {
                let s = f64::from((hex >> shift) & 0xff) / 255.0;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        }
        fn contrast(a: u32, b: u32) -> f64 {
            let (la, lb) = (luminance(a), luminance(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        }

        fn assert_hex_close(actual: Hsla, expected: u32, max_channel_diff: u32, label: &str) {
            let actual_hex = to_hex(actual);
            for (shift, ch) in [(16, "r"), (8, "g"), (0, "b")] {
                let a = (actual_hex >> shift) & 0xff;
                let e = (expected >> shift) & 0xff;
                assert!(
                    a.abs_diff(e) <= max_channel_diff,
                    "{label} channel {ch}: actual #{actual_hex:06x} vs expected #{expected:06x}"
                );
            }
        }

        let _scope = testing::scope();

        set_active_variant(ThemeVariant::Carbon);
        assert_hex_close(surface_bg(danger()), 0x372932, 1, "carbon danger bg");
        assert_hex_close(
            surface_border(danger()),
            0x663240,
            1,
            "carbon danger border",
        );
        assert_hex_close(surface_bg(warning()), 0x37322c, 1, "carbon warn bg");
        assert_hex_close(surface_border(warning()), 0x664f29, 1, "carbon warn border");
        assert_hex_close(surface_bg(info()), 0x26363f, 1, "carbon info bg");
        assert_hex_close(surface_border(info()), 0x2a5f6c, 1, "carbon info border");

        set_active_variant(ThemeVariant::RunnerLight);
        assert_hex_close(surface_bg(danger()), 0xf5e8ec, 1, "light danger bg");
        assert_hex_close(surface_border(danger()), 0xeebfc9, 1, "light danger border");
        assert_hex_close(surface_bg(warning()), 0xf3ede5, 1, "light warn bg");
        assert_hex_close(surface_border(warning()), 0xe8d3b3, 1, "light warn border");
        assert_hex_close(surface_bg(info()), 0xe4eff4, 1, "light info bg");
        assert_hex_close(surface_border(info()), 0xb1d8e5, 1, "light info border");

        for variant in ThemeVariant::ALL {
            set_active_variant(variant);
            let palette = colors_for(variant);
            for tone in [danger(), warning(), info(), accent()] {
                let bg_color = surface_bg(tone);
                let border_color = surface_border(tone);
                assert_eq!(bg_color.a, 1., "{variant:?}");
                assert_eq!(border_color.a, 1., "{variant:?}");
                let bg_hex = to_hex(bg_color);
                let border_hex = to_hex(border_color);
                assert_ne!(bg_hex, border_hex, "{variant:?}");
                let panel_contrast = contrast(palette.fg, palette.panel);
                let bg_contrast = contrast(palette.fg, bg_hex);
                let min_contrast = match variant {
                    ThemeVariant::RunnerLight => 10.0,
                    ThemeVariant::Carbon => 9.0,
                    ThemeVariant::CatppuccinMocha | ThemeVariant::CatppuccinLatte => 4.5,
                    _ => (panel_contrast * 0.85).min(4.5),
                };
                assert!(
                    bg_contrast >= min_contrast,
                    "{variant:?}: fg contrast over surface_bg was {bg_contrast:.2} (min {min_contrast:.2}, panel {panel_contrast:.2})",
                );
            }
        }

        let pair = [
            (ThemeVariant::Carbon, ThemeVariant::RunnerLight),
            (ThemeVariant::CatppuccinMocha, ThemeVariant::CatppuccinLatte),
        ];
        for (dark, light) in pair {
            set_active_variant(dark);
            let dark_bg = to_hex(surface_bg(danger()));
            let dark_border = to_hex(surface_border(danger()));
            set_active_variant(light);
            let light_bg = to_hex(surface_bg(danger()));
            let light_border = to_hex(surface_border(danger()));
            assert_ne!(dark_bg, light_bg, "{dark:?} vs {light:?}");
            assert_ne!(dark_border, light_border, "{dark:?} vs {light:?}");
            assert!(
                luminance(light_bg) > luminance(dark_bg),
                "{light:?} surface_bg must be lighter than {dark:?}"
            );
        }
    }
}
