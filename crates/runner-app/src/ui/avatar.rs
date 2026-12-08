use std::sync::LazyLock;

use gpui::prelude::*;
use gpui::{div, rems, rgb, App, Hsla, IntoElement, RenderOnce, SharedString, Window};

use crate::theme;

const HUMAN_SOURCE_CELLS: [bool; 15] = [
    true, false, true, false, true, true, true, true, false, false, true, true, true, false, true,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RolePresence {
    Busy,
    Idle,
    Stopped,
    Crashed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AvatarHue {
    Fixed(u32),
    Accent,
    Warning,
}

const MIN_LIGHT_AVATAR_CONTRAST: f64 = 3.1;

const FIXED_HUE_PAIRS: [(u32, u32); 8] = [
    (0xff8a4c, 0xc95514),
    (0xc792ea, 0x7c3aed),
    (0xf07178, 0xd63b57),
    (0x62d9f5, 0x0a8fb3),
    (0xa3e635, 0x4d8a0f),
    (0x7aa2f7, 0x2f64e0),
    (0xff6b9d, 0xc92a6a),
    (0xc3e88d, 0x2f8545),
];

const HUES: [AvatarHue; 9] = [
    AvatarHue::Fixed(FIXED_HUE_PAIRS[0].0),
    AvatarHue::Fixed(FIXED_HUE_PAIRS[1].0),
    AvatarHue::Fixed(FIXED_HUE_PAIRS[2].0),
    AvatarHue::Accent,
    AvatarHue::Fixed(FIXED_HUE_PAIRS[3].0),
    AvatarHue::Fixed(FIXED_HUE_PAIRS[4].0),
    AvatarHue::Fixed(FIXED_HUE_PAIRS[5].0),
    AvatarHue::Fixed(FIXED_HUE_PAIRS[6].0),
    AvatarHue::Fixed(FIXED_HUE_PAIRS[7].0),
];

const LIGHT_VARIANTS: [theme::ThemeVariant; 6] = [
    theme::ThemeVariant::RunnerLight,
    theme::ThemeVariant::CatppuccinLatte,
    theme::ThemeVariant::RosePineDawn,
    theme::ThemeVariant::TokyoNightDay,
    theme::ThemeVariant::GruvboxLight,
    theme::ThemeVariant::SolarizedLight,
];

struct LightThemeAvatarPalette {
    fixed: [Hsla; 8],
    accent: Hsla,
    warning: Hsla,
}

static LIGHT_AVATAR_PALETTES: LazyLock<[LightThemeAvatarPalette; 6]> = LazyLock::new(|| {
    std::array::from_fn(|index| build_light_avatar_palette(LIGHT_VARIANTS[index]))
});

fn light_variant_index(variant: theme::ThemeVariant) -> Option<usize> {
    match variant {
        theme::ThemeVariant::RunnerLight => Some(0),
        theme::ThemeVariant::CatppuccinLatte => Some(1),
        theme::ThemeVariant::RosePineDawn => Some(2),
        theme::ThemeVariant::TokyoNightDay => Some(3),
        theme::ThemeVariant::GruvboxLight => Some(4),
        theme::ThemeVariant::SolarizedLight => Some(5),
        _ => None,
    }
}

fn fixed_hue_index(dark: u32) -> Option<usize> {
    FIXED_HUE_PAIRS.iter().position(|(hex, _)| *hex == dark)
}

fn build_light_avatar_palette(variant: theme::ThemeVariant) -> LightThemeAvatarPalette {
    let colors = theme::colors_for(variant);
    let bg = theme::with_alpha(rgb(colors.fg).into(), 0.08).to_rgb();
    let panel_tile = composite_over(bg, rgb(colors.panel));
    let selected_tile = composite_over(bg, rgb(colors.sidebar_selected));
    LightThemeAvatarPalette {
        fixed: std::array::from_fn(|index| {
            ensure_light_contrast_on_tiles(
                rgb(FIXED_HUE_PAIRS[index].1).into(),
                panel_tile,
                selected_tile,
            )
        }),
        accent: ensure_light_contrast_on_tiles(
            rgb(colors.accent).into(),
            panel_tile,
            selected_tile,
        ),
        warning: ensure_light_contrast_on_tiles(rgb(colors.warn).into(), panel_tile, selected_tile),
    }
}

impl AvatarHue {
    pub fn color(self) -> Hsla {
        let variant = theme::active_variant();
        if let Some(index) = light_variant_index(variant) {
            let palette = &LIGHT_AVATAR_PALETTES[index];
            return match self {
                Self::Fixed(value) => match fixed_hue_index(value) {
                    Some(slot) => palette.fixed[slot],
                    None => {
                        let colors = theme::colors_for(variant);
                        let bg = theme::with_alpha(rgb(colors.fg).into(), 0.08).to_rgb();
                        ensure_light_contrast_on_tiles(
                            rgb(value).into(),
                            composite_over(bg, rgb(colors.panel)),
                            composite_over(bg, rgb(colors.sidebar_selected)),
                        )
                    }
                },
                Self::Accent => palette.accent,
                Self::Warning => palette.warning,
            };
        }
        match self {
            Self::Fixed(value) => rgb(value).into(),
            Self::Accent => theme::accent(),
            Self::Warning => theme::warning(),
        }
    }
}

fn relative_luminance(color: gpui::Rgba) -> f64 {
    let channel = |v: f32| {
        let s = f64::from(v);
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
}

fn contrast_ratio(a: gpui::Rgba, b: gpui::Rgba) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn composite_over(fg: gpui::Rgba, bg: gpui::Rgba) -> gpui::Rgba {
    let a = fg.a;
    gpui::Rgba {
        r: fg.r * a + bg.r * (1. - a),
        g: fg.g * a + bg.g * (1. - a),
        b: fg.b * a + bg.b * (1. - a),
        a: 1.,
    }
}

/// Preserves hue and saturation while darkening lightness as needed so every
/// light-theme avatar stays crisp (>= 3:1) on both panel and selected sidebar tiles.
fn ensure_light_contrast_on_tiles(
    color: Hsla,
    panel_tile: gpui::Rgba,
    selected_tile: gpui::Rgba,
) -> Hsla {
    let meets = |candidate: Hsla| {
        let rgb = candidate.to_rgb();
        contrast_ratio(rgb, panel_tile) >= MIN_LIGHT_AVATAR_CONTRAST
            && contrast_ratio(rgb, selected_tile) >= MIN_LIGHT_AVATAR_CONTRAST
    };
    if meets(color) {
        return color;
    }
    let (mut lo, mut hi) = (0.0_f32, color.l);
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        let candidate = gpui::hsla(color.h, color.s, mid, color.a);
        if meets(candidate) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    gpui::hsla(color.h, color.s, lo, color.a)
}

/// Recessed tile fill behind a role's identicon cells.
/// Dark themes keep `theme::raised()`; light themes tint transparently with the
/// active foreground so the tile blends cleanly over panels, sidebars, selected
/// rows, and glass instead of sticking out as a pale box.
pub fn avatar_bg() -> Hsla {
    if theme::active_variant().is_light() {
        theme::with_alpha(theme::text(), 0.08)
    } else {
        theme::raised()
    }
}

pub fn hue_for_seed(seed: &str) -> AvatarHue {
    if seed == "human" {
        return AvatarHue::Warning;
    }
    HUES[((fnv1a(seed) >> 16) as usize) % HUES.len()]
}

pub fn cells_for_seed(seed: &str) -> [bool; 25] {
    let hash = fnv1a(seed);
    let mut source = if seed == "human" {
        HUMAN_SOURCE_CELLS
    } else {
        std::array::from_fn(|bit| hash & (1 << bit) != 0)
    };
    if !source.iter().any(|painted| *painted) {
        source[8] = true;
    }
    std::array::from_fn(|index| {
        let row = index / 5;
        let column = index % 5;
        let source_column = if column < 3 { column } else { 4 - column };
        source[row * 3 + source_column]
    })
}

fn fnv1a(seed: &str) -> u32 {
    seed.as_bytes().iter().fold(0x811c9dc5, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x01000193)
    })
}

#[derive(IntoElement)]
pub struct RoleAvatar {
    seed: SharedString,
    size: f32,
    presence: Option<RolePresence>,
}

impl RoleAvatar {
    pub fn new(seed: impl Into<SharedString>, size: f32) -> Self {
        Self {
            seed: seed.into(),
            size,
            presence: None,
        }
    }

    pub fn presence(mut self, presence: RolePresence) -> Self {
        self.presence = Some(presence);
        self
    }
}

impl RenderOnce for RoleAvatar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let cells = cells_for_seed(&self.seed);
        let hue = hue_for_seed(&self.seed).color();
        let bg = avatar_bg();
        let cell = self.size / 5.;
        let radius = 2_f32.max((self.size * 0.23).round());
        let presence = self.presence;
        div()
            .relative()
            .flex_none()
            .size(rems(self.size / 16.))
            .child(
                div()
                    .relative()
                    .size_full()
                    .rounded(rems(radius / 16.))
                    .overflow_hidden()
                    .bg(bg)
                    .children((0..5).map(|row| {
                        div()
                            .absolute()
                            .top(rems(row as f32 * cell / 16.))
                            .left_0()
                            .flex()
                            .h(rems(cell / 16.))
                            .children((0..5).map(move |column| {
                                div()
                                    .size(rems(cell / 16.))
                                    .when(cells[row * 5 + column], |el| el.bg(hue))
                            }))
                    })),
            )
            .children(presence.map(|presence| {
                div()
                    .absolute()
                    .right(rems(-1. / 16.))
                    .bottom(rems(-1. / 16.))
                    .size(rems(9. / 16.))
                    .rounded_full()
                    .border_2()
                    .border_color(theme::bg())
                    .bg(match presence {
                        RolePresence::Busy => theme::accent(),
                        RolePresence::Idle => theme::with_alpha(theme::accent(), 0.4),
                        RolePresence::Stopped => theme::faint(),
                        RolePresence::Crashed => theme::danger(),
                    })
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hue_derivation_matches_the_shipped_widget() {
        assert_eq!(hue_for_seed("coder"), AvatarHue::Accent);
        assert_eq!(hue_for_seed("reviewer"), AvatarHue::Fixed(0xc792ea));
        assert_eq!(hue_for_seed("human"), AvatarHue::Warning);
    }

    #[test]
    fn pixel_avatar_is_mirrored() {
        let cells = cells_for_seed("coder");
        for row in 0..5 {
            assert_eq!(cells[row * 5], cells[row * 5 + 4]);
            assert_eq!(cells[row * 5 + 1], cells[row * 5 + 3]);
        }
    }

    #[test]
    fn avatar_background_adapts_to_dark_and_light_themes() {
        let _scope = theme::testing::scope();
        for variant in theme::ThemeVariant::ALL {
            theme::set_active_variant(variant);
            let bg = avatar_bg();
            if variant.is_light() {
                assert_eq!(bg, theme::with_alpha(theme::text(), 0.08), "{variant:?}");
                for surface in [
                    theme::bg(),
                    theme::panel(),
                    theme::sidebar(),
                    theme::sidebar_selected(),
                ] {
                    let surface_rgb = surface.to_rgb();
                    let tile = composite_over(bg.to_rgb(), surface_rgb);
                    assert!(
                        relative_luminance(tile) < relative_luminance(surface_rgb),
                        "{variant:?}: light avatar tile should recess slightly darker than its surface"
                    );
                }
            } else {
                assert_eq!(bg, theme::raised(), "{variant:?}");
            }
        }
    }

    #[test]
    fn avatar_hues_stay_legible_in_dark_and_light_themes() {
        let _scope = theme::testing::scope();
        let all_hues = HUES
            .into_iter()
            .chain(std::iter::once(AvatarHue::Warning))
            .collect::<Vec<_>>();

        // Dark themes preserve the exact shipped hues and keep strong contrast on the raised tile.
        theme::set_active_variant(theme::ThemeVariant::Carbon);
        let dark_tile = avatar_bg().to_rgb();
        for hue in &all_hues {
            let color = hue.color();
            match *hue {
                AvatarHue::Fixed(hex) => assert_eq!(color, Hsla::from(rgb(hex))),
                AvatarHue::Accent => assert_eq!(color, theme::accent()),
                AvatarHue::Warning => assert_eq!(color, theme::warning()),
            }
            assert!(
                contrast_ratio(color.to_rgb(), dark_tile) >= 4.5,
                "dark {hue:?} contrast {:.2}",
                contrast_ratio(color.to_rgb(), dark_tile)
            );
        }
        assert_eq!(hue_for_seed("coder").color(), theme::accent());

        // Every light theme clears >= 3:1 across the full generated palette (including @coder/Accent
        // and human/Warning) on both panel and selected sidebar tiles.
        for variant in theme::ThemeVariant::ALL
            .into_iter()
            .filter(|variant| variant.is_light())
        {
            theme::set_active_variant(variant);
            let bg = avatar_bg().to_rgb();
            let panel_tile = composite_over(bg, theme::panel().to_rgb());
            let selected_tile = composite_over(bg, theme::sidebar_selected().to_rgb());
            for hue in &all_hues {
                let color = hue.color().to_rgb();
                let panel_cr = contrast_ratio(color, panel_tile);
                let selected_cr = contrast_ratio(color, selected_tile);
                assert!(
                    panel_cr >= 3.0,
                    "{variant:?} {hue:?} contrast over panel tile {panel_cr:.2}"
                );
                assert!(
                    selected_cr >= 3.0,
                    "{variant:?} {hue:?} contrast over selected sidebar tile {selected_cr:.2}"
                );
            }
            let coder_color = hue_for_seed("coder").color().to_rgb();
            assert!(
                contrast_ratio(coder_color, panel_tile) >= 3.0,
                "{variant:?} @coder panel"
            );
            assert!(
                contrast_ratio(coder_color, selected_tile) >= 3.0,
                "{variant:?} @coder selected sidebar"
            );
        }
    }
}
