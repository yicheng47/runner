use gpui::prelude::*;
use gpui::{
    canvas, fill, point, px, rems, rgb, App, Bounds, Hsla, IntoElement, Pixels, Point, RenderOnce,
    SharedString, Size, Window,
};

use crate::theme;

const HUMAN_SOURCE_CELLS: [bool; 15] = [
    true, false, true, false, true, true, true, true, false, false, true, true, true, false, true,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AvatarHue {
    Fixed(usize),
    Accent,
    Warning,
}

const HUES: [AvatarHue; 9] = [
    AvatarHue::Fixed(0),
    AvatarHue::Fixed(1),
    AvatarHue::Fixed(2),
    AvatarHue::Accent,
    AvatarHue::Fixed(3),
    AvatarHue::Fixed(4),
    AvatarHue::Fixed(5),
    AvatarHue::Fixed(6),
    AvatarHue::Fixed(7),
];

impl AvatarHue {
    pub fn color(self) -> Hsla {
        let colors = theme::avatar_colors();
        let hex = match self {
            Self::Fixed(slot) => colors.fixed[slot],
            Self::Accent => colors.accent,
            Self::Warning => colors.warn,
        };
        rgb(hex).into()
    }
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

// Mirrors GPUI's `Window::snap_bounds` half-toward-zero rounding so cell edges
// stay aligned with the rounded tile's own device-pixel bounds.
fn snap_device_pixel(logical: f32, scale_factor: f32) -> f32 {
    let scaled = logical * scale_factor;
    (scaled.abs() - 0.5).ceil().copysign(scaled)
}

fn axis_edges_dp(origin: f32, extent: f32, scale_factor: f32) -> [f32; 6] {
    let start = snap_device_pixel(origin, scale_factor);
    let end = snap_device_pixel(origin + extent, scale_factor).max(start);
    let span = end - start;
    [
        start,
        start + (span / 5.).round(),
        start + (span * 2. / 5.).round(),
        start + (span * 3. / 5.).round(),
        start + (span * 4. / 5.).round(),
        end,
    ]
}

pub(crate) fn painted_cell_bounds(
    seed: &str,
    origin: Point<Pixels>,
    size: Size<Pixels>,
    scale_factor: f32,
) -> Vec<Bounds<Pixels>> {
    let scale = if scale_factor.is_finite() && scale_factor > 0. {
        scale_factor
    } else {
        1.
    };
    let xs = axis_edges_dp(f32::from(origin.x), f32::from(size.width), scale);
    let ys = axis_edges_dp(f32::from(origin.y), f32::from(size.height), scale);
    let cells = cells_for_seed(seed);
    let mut rects = Vec::new();
    for row in 0..5 {
        let top = ys[row];
        let bottom = ys[row + 1];
        if bottom <= top {
            continue;
        }
        let mut col = 0;
        while col < 5 {
            if !cells[row * 5 + col] {
                col += 1;
                continue;
            }
            let start = col;
            while col < 5 && cells[row * 5 + col] {
                col += 1;
            }
            let left = xs[start];
            let right = xs[col];
            if right > left {
                rects.push(Bounds::from_corners(
                    point(px(left / scale), px(top / scale)),
                    point(px(right / scale), px(bottom / scale)),
                ));
            }
        }
    }
    rects
}

#[derive(IntoElement)]
pub struct RoleAvatar {
    seed: SharedString,
    size: f32,
}

impl RoleAvatar {
    pub fn new(seed: impl Into<SharedString>, size: f32) -> Self {
        Self {
            seed: seed.into(),
            size,
        }
    }
}

impl RenderOnce for RoleAvatar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let seed = self.seed;
        let hue = hue_for_seed(&seed).color();
        let bg = avatar_bg();
        let radius = 2_f32.max((self.size * 0.23).round());
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let scale = window.scale_factor();
                for rect in painted_cell_bounds(&seed, bounds.origin, bounds.size, scale) {
                    window.paint_quad(fill(rect, hue));
                }
            },
        )
        .flex_none()
        .size(rems(self.size / 16.))
        .rounded(rems(radius / 16.))
        .bg(bg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn hue_derivation_matches_the_shipped_widget() {
        let _scope = theme::testing::scope();
        theme::set_active_variant(theme::ThemeVariant::Carbon);
        assert_eq!(hue_for_seed("coder"), AvatarHue::Accent);
        assert_eq!(hue_for_seed("coder").color(), theme::accent());
        assert_eq!(hue_for_seed("reviewer"), AvatarHue::Fixed(1));
        assert_eq!(hue_for_seed("reviewer").color(), rgb(0xc792ea).into());
        assert_eq!(hue_for_seed("human"), AvatarHue::Warning);
        assert_eq!(hue_for_seed("human").color(), theme::warning());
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

        // Dark themes preserve DARK_AVATAR_FIXED plus each theme's own accent and warn.
        for variant in theme::ThemeVariant::ALL
            .into_iter()
            .filter(|variant| !variant.is_light())
        {
            theme::set_active_variant(variant);
            let colors = theme::colors_for(variant);
            assert_eq!(
                theme::avatar_colors_for(variant),
                theme::AvatarColors {
                    fixed: theme::DARK_AVATAR_FIXED,
                    accent: colors.accent,
                    warn: colors.warn,
                },
                "{variant:?}"
            );
            for hue in &all_hues {
                let color = hue.color();
                match *hue {
                    AvatarHue::Fixed(slot) => {
                        assert_eq!(color, Hsla::from(rgb(theme::DARK_AVATAR_FIXED[slot])))
                    }
                    AvatarHue::Accent => assert_eq!(color, theme::accent()),
                    AvatarHue::Warning => assert_eq!(color, theme::warning()),
                }
            }
        }

        // Carbon keeps strong contrast on the raised tile.
        theme::set_active_variant(theme::ThemeVariant::Carbon);
        let dark_tile = avatar_bg().to_rgb();
        for hue in &all_hues {
            let color = hue.color();
            assert!(
                contrast_ratio(color.to_rgb(), dark_tile) >= 4.5,
                "dark {hue:?} contrast {:.2}",
                contrast_ratio(color.to_rgb(), dark_tile)
            );
        }
        assert_eq!(hue_for_seed("coder").color(), theme::accent());

        // Every light theme clears >= 3:1 across the full static palette (including @coder/Accent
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

    #[test]
    fn painted_cell_bounds_snap_to_device_pixels_without_seams_or_overlap() {
        for seed in ["coder", "reviewer", "human", "architect"] {
            let cells = cells_for_seed(seed);
            for tile_size in [12., 28., 96.] {
                for scale in [1., 2.] {
                    for origin in [point(px(0.), px(0.)), point(px(13.5), px(7.25))] {
                        let size = gpui::size(px(tile_size), px(tile_size));
                        let rects = painted_cell_bounds(seed, origin, size, scale);
                        let xs = axis_edges_dp(f32::from(origin.x), tile_size, scale);
                        let ys = axis_edges_dp(f32::from(origin.y), tile_size, scale);
                        assert_eq!(xs[1] - xs[0], xs[5] - xs[4], "{seed} {tile_size} @{scale}");
                        assert_eq!(xs[2] - xs[1], xs[4] - xs[3], "{seed} {tile_size} @{scale}");

                        let tile_left = xs[0] / scale;
                        let tile_right = xs[5] / scale;
                        let tile_top = ys[0] / scale;
                        let tile_bottom = ys[5] / scale;

                        let assert_on_dp = |edge: Pixels, label: &str| {
                            let dp = f32::from(edge) * scale;
                            assert!(
                                (dp - dp.round()).abs() < 1e-4,
                                "{seed} {tile_size} @{scale} {label}={edge:?} (dp={dp})"
                            );
                        };

                        for rect in &rects {
                            assert!(rect.size.width > px(0.) && rect.size.height > px(0.));
                            assert_on_dp(rect.left(), "left");
                            assert_on_dp(rect.right(), "right");
                            assert_on_dp(rect.top(), "top");
                            assert_on_dp(rect.bottom(), "bottom");
                            assert!(
                                f32::from(rect.left()) >= tile_left
                                    && f32::from(rect.right()) <= tile_right
                                    && f32::from(rect.top()) >= tile_top
                                    && f32::from(rect.bottom()) <= tile_bottom,
                                "{seed} {tile_size} @{scale}: {rect:?} escapes tile [{tile_left}..{tile_right}, {tile_top}..{tile_bottom}]"
                            );
                        }

                        for (i, a) in rects.iter().enumerate() {
                            for b in &rects[i + 1..] {
                                let disjoint = a.right() <= b.left()
                                    || b.right() <= a.left()
                                    || a.bottom() <= b.top()
                                    || b.bottom() <= a.top();
                                assert!(
                                    disjoint,
                                    "{seed} {tile_size} @{scale}: overlapping rects {a:?} and {b:?}"
                                );
                            }
                        }

                        let mut expected_area_dp = 0.;
                        let mut cell_owner = [[None; 5]; 5];
                        for row in 0..5 {
                            for col in 0..5 {
                                let left = px(xs[col] / scale);
                                let right = px(xs[col + 1] / scale);
                                let top = px(ys[row] / scale);
                                let bottom = px(ys[row + 1] / scale);
                                if cells[row * 5 + col] {
                                    expected_area_dp +=
                                        (xs[col + 1] - xs[col]) * (ys[row + 1] - ys[row]);
                                    let owners: Vec<usize> = rects
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, rect)| {
                                            rect.left() <= left
                                                && rect.right() >= right
                                                && rect.top() == top
                                                && rect.bottom() == bottom
                                        })
                                        .map(|(idx, _)| idx)
                                        .collect();
                                    assert_eq!(
                                        owners.len(),
                                        1,
                                        "{seed} {tile_size} @{scale} painted cell ({row},{col}) owners={owners:?}"
                                    );
                                    cell_owner[row][col] = Some(owners[0]);
                                } else {
                                    for rect in &rects {
                                        let intersects = rect.left() < right
                                            && rect.right() > left
                                            && rect.top() < bottom
                                            && rect.bottom() > top;
                                        assert!(
                                            !intersects,
                                            "{seed} {tile_size} @{scale} unpainted cell ({row},{col}) hit by {rect:?}"
                                        );
                                    }
                                }
                            }
                        }

                        let actual_area_dp: f32 = rects
                            .iter()
                            .map(|rect| {
                                f32::from(rect.size.width)
                                    * scale
                                    * f32::from(rect.size.height)
                                    * scale
                            })
                            .sum();
                        assert!(
                            (actual_area_dp - expected_area_dp).abs() < 1e-3,
                            "{seed} {tile_size} @{scale}: actual area {actual_area_dp} != expected {expected_area_dp}"
                        );

                        for row in 0..5 {
                            for col in 0..5 {
                                let Some(idx) = cell_owner[row][col] else {
                                    continue;
                                };
                                if col + 1 < 5 {
                                    if let Some(right_idx) = cell_owner[row][col + 1] {
                                        assert!(
                                            idx == right_idx
                                                || rects[idx].right() == rects[right_idx].left(),
                                            "{seed} {tile_size} @{scale}: horizontal seam at ({row},{col})"
                                        );
                                    }
                                }
                                if row + 1 < 5 {
                                    if let Some(bottom_idx) = cell_owner[row + 1][col] {
                                        assert_eq!(
                                            rects[idx].bottom(),
                                            rects[bottom_idx].top(),
                                            "{seed} {tile_size} @{scale}: vertical seam at ({row},{col})"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn reviewer_geometry_matches_independent_fixtures_at_12_40_and_96_px() {
        let rect = |left: f32, top: f32, right: f32, bottom: f32| {
            Bounds::from_corners(point(px(left), px(top)), point(px(right), px(bottom)))
        };
        let origin = point(px(0.), px(0.));

        // 12 px at 1x fills all 12 columns/rows evenly ([2, 3, 2, 3, 2]) with no rounding gaps.
        assert_eq!(
            painted_cell_bounds("reviewer", origin, gpui::size(px(12.), px(12.)), 1.),
            vec![
                rect(2., 0., 5., 2.),
                rect(7., 0., 10., 2.),
                rect(0., 2., 5., 5.),
                rect(7., 2., 12., 5.),
                rect(0., 7., 2., 10.),
                rect(5., 7., 7., 10.),
                rect(10., 7., 12., 10.),
                rect(5., 10., 7., 12.),
            ]
        );

        // 12 px at 2x spans all 24 device pixels symmetrically ([5, 5, 4, 5, 5]).
        assert_eq!(
            painted_cell_bounds("reviewer", origin, gpui::size(px(12.), px(12.)), 2.),
            vec![
                rect(2.5, 0., 5., 2.5),
                rect(7., 0., 9.5, 2.5),
                rect(0., 2.5, 5., 5.),
                rect(7., 2.5, 12., 5.),
                rect(0., 7., 2.5, 9.5),
                rect(5., 7., 7., 9.5),
                rect(9.5, 7., 12., 9.5),
                rect(5., 9.5, 7., 12.),
            ]
        );

        // 40 px is divisible by 5 (8 px per cell) and stays identical to the legacy layout.
        assert_eq!(
            painted_cell_bounds("reviewer", origin, gpui::size(px(40.), px(40.)), 1.),
            vec![
                rect(8., 0., 16., 8.),
                rect(24., 0., 32., 8.),
                rect(0., 8., 16., 16.),
                rect(24., 8., 40., 16.),
                rect(0., 24., 8., 32.),
                rect(16., 24., 24., 32.),
                rect(32., 24., 40., 32.),
                rect(16., 32., 24., 40.),
            ]
        );

        // 96 px fills all 96 logical / 192 device pixels symmetrically ([19, 19, 20, 19, 19] at 1x,
        // [38, 39, 38, 39, 38] at 2x), avoiding the old 95/96 (190/192) shortfall and row seams.
        assert_eq!(
            painted_cell_bounds("reviewer", origin, gpui::size(px(96.), px(96.)), 1.),
            vec![
                rect(19., 0., 38., 19.),
                rect(58., 0., 77., 19.),
                rect(0., 19., 38., 38.),
                rect(58., 19., 96., 38.),
                rect(0., 58., 19., 77.),
                rect(38., 58., 58., 77.),
                rect(77., 58., 96., 77.),
                rect(38., 77., 58., 96.),
            ]
        );
        assert_eq!(
            painted_cell_bounds("reviewer", origin, gpui::size(px(96.), px(96.)), 2.),
            vec![
                rect(19., 0., 38.5, 19.),
                rect(57.5, 0., 77., 19.),
                rect(0., 19., 38.5, 38.5),
                rect(57.5, 19., 96., 38.5),
                rect(0., 57.5, 19., 77.),
                rect(38.5, 57.5, 57.5, 77.),
                rect(77., 57.5, 96., 77.),
                rect(38.5, 77., 57.5, 96.),
            ]
        );
    }
}
