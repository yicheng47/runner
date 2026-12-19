use gpui::prelude::*;
use gpui::{div, px, rems, Div, Hsla, Pixels, Window};

use crate::theme;

/// The gap between islands, before zoom: an expanded sidebar and the island area, split
/// panes, and a chat or mission and its docked side panel.
pub const ISLAND_GAP: f32 = 5.;

/// The margin between the islands and the window's left, right and bottom edges, before zoom.
pub const ISLAND_MARGIN: f32 = 6.;

/// The margin above the islands on macOS, before zoom, which keeps slim pane headers aligned
/// with the traffic lights. Windows and Linux have none: the caption bar sits above the islands.
pub const ISLAND_TOP_MARGIN: f32 = 7.;

/// One physical device pixel (`0.5 pt` on 2× Retina, `1 px` on 1× displays).
pub fn island_hairline_for_scale(scale_factor: f32) -> Pixels {
    px(1. / scale_factor.max(1.))
}

/// One physical device pixel on `window`.
pub fn island_hairline(window: &Window) -> Pixels {
    island_hairline_for_scale(window.scale_factor())
}

/// Concentric inner radius for opaque child surfaces that touch an island's
/// bottom or top rim, since GPUI's `overflow_hidden` clips to a rectangle.
pub fn island_inner_corner_radius_for(
    panel_radius: f32,
    rem_size: Pixels,
    scale_factor: f32,
) -> Pixels {
    (rems(panel_radius / 16.).to_pixels(rem_size) - island_hairline_for_scale(scale_factor))
        .max(px(0.))
}

/// Concentric inner corner radius on `window`.
pub fn island_inner_corner_radius(window: &Window) -> Pixels {
    island_inner_corner_radius_for(
        theme::panel_corner_radius(),
        window.rem_size(),
        window.scale_factor(),
    )
}

/// Subtle translucent outer rim for workspace islands, brighter on the focused pane.
pub fn island_border_color_for_scale(focused: bool, scale_factor: f32) -> Hsla {
    // The alphas are tuned for Retina's 0.5 pt hairline. A coarser device pixel is a wider
    // line, so its alpha drops in proportion to keep the rim's visual weight (#1705).
    let weight = (0.5 / f32::from(island_hairline_for_scale(scale_factor))).min(1.);
    if theme::active_variant().is_light() {
        theme::with_alpha(theme::text(), weight * if focused { 0.22 } else { 0.10 })
    } else {
        theme::with_alpha(gpui::white(), weight * if focused { 0.25 } else { 0.10 })
    }
}

/// The island rim color on `window`.
pub fn island_border_color(focused: bool, window: &Window) -> Hsla {
    island_border_color_for_scale(focused, window.scale_factor())
}

pub fn work_card(collapsed_sidebar: bool, window: &Window) -> Div {
    div()
        .debug_selector(|| "WORK_CARD".into())
        .relative()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .mt(rems(ISLAND_TOP_MARGIN / 16.))
        .mb(rems(ISLAND_MARGIN / 16.))
        .when(cfg!(any(windows, target_os = "linux")), |card| card.mt_0())
        .mr(rems(ISLAND_MARGIN / 16.))
        .when(collapsed_sidebar, |card| card.ml(rems(ISLAND_MARGIN / 16.)))
        .flex()
        .flex_col()
        .rounded(rems(theme::panel_corner_radius() / 16.))
        .border(island_hairline(window))
        .border_color(island_border_color(false, window))
        .bg(theme::bg())
        .overflow_hidden()
}

pub fn island_area(collapsed_sidebar: bool) -> Div {
    div()
        .debug_selector(|| "ISLAND_AREA".into())
        .relative()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .mt(rems(ISLAND_TOP_MARGIN / 16.))
        .mb(rems(ISLAND_MARGIN / 16.))
        .when(cfg!(any(windows, target_os = "linux")), |area| area.mt_0())
        .mr(rems(ISLAND_MARGIN / 16.))
        .ml(rems(if collapsed_sidebar {
            ISLAND_MARGIN / 16.
        } else {
            ISLAND_GAP / 16.
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn island_hairline_scales_inversely_with_device_scale_factor() {
        assert_eq!(island_hairline_for_scale(1.0), px(1.0));
        assert_eq!(island_hairline_for_scale(2.0), px(0.5));
        assert_eq!(island_hairline_for_scale(0.5), px(1.0));
    }

    #[test]
    fn island_inner_corner_radius_stays_concentric_across_scales_and_zooms() {
        assert_eq!(island_inner_corner_radius_for(10., px(16.), 2.0), px(9.5));
        assert_eq!(island_inner_corner_radius_for(10., px(16.), 1.0), px(9.0));
        assert_eq!(island_inner_corner_radius_for(10., px(24.), 2.0), px(14.5));
        assert_eq!(island_inner_corner_radius_for(0., px(16.), 1.0), px(0.));
    }

    #[test]
    fn island_border_color_uses_distinct_focused_and_rest_alpha_rims() {
        let _guard = crate::theme_snapshot::ThemeGuard::new();

        for dark in [
            theme::ThemeVariant::Carbon,
            theme::ThemeVariant::CatppuccinMocha,
        ] {
            theme::set_active_variant(dark);
            assert_eq!(
                island_border_color_for_scale(true, 2.0),
                theme::with_alpha(gpui::white(), 0.25),
                "{dark:?}"
            );
            assert_eq!(
                island_border_color_for_scale(false, 2.0),
                theme::with_alpha(gpui::white(), 0.10),
                "{dark:?}"
            );
        }

        for light in [
            theme::ThemeVariant::RunnerLight,
            theme::ThemeVariant::CatppuccinLatte,
        ] {
            theme::set_active_variant(light);
            assert_eq!(
                island_border_color_for_scale(true, 2.0),
                theme::with_alpha(theme::text(), 0.22),
                "{light:?}"
            );
            assert_eq!(
                island_border_color_for_scale(false, 2.0),
                theme::with_alpha(theme::text(), 0.10),
                "{light:?}"
            );
        }
    }

    #[test]
    fn island_border_color_keeps_retina_weight_on_coarser_device_pixels() {
        let _guard = crate::theme_snapshot::ThemeGuard::new();

        for variant in [
            theme::ThemeVariant::Carbon,
            theme::ThemeVariant::RunnerLight,
        ] {
            theme::set_active_variant(variant);
            for focused in [true, false] {
                let retina = island_border_color_for_scale(focused, 2.0).a;
                let alpha = |scale| island_border_color_for_scale(focused, scale).a;
                assert_eq!(alpha(1.0), retina * 0.5, "{variant:?} focused={focused}");
                assert_eq!(alpha(1.5), retina * 0.75, "{variant:?} focused={focused}");
                assert_eq!(alpha(0.5), retina * 0.5, "{variant:?} focused={focused}");
                assert_eq!(alpha(3.0), retina, "{variant:?} focused={focused}");
            }
        }
    }
}
