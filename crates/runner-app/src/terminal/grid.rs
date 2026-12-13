//! Authoritative integer device-pixel terminal grid (`DeviceGrid`).
//!
//! Every visual primitive in a terminal pane — backgrounds, selections, find
//! highlights, procedural box-drawing/block glyphs, grid-locked text, underlines,
//! strikethroughs, cursor, Kitty graphics placements, and SGR-Pixels (`1016`)
//! mouse coordinates — derives its geometry from one integer device-pixel grid
//! so adjacent cells share exact physical pixel edges across every scale factor,
//! zoom level, and pane origin.

use gpui::{point, px, Bounds, Pixels, Point, Size, Window};
use runner_app::terminal_resize::TerminalGridSize;
use runner_terminal::kitty::CellSize;
use runner_terminal::RenderImagePlacement;
use runner_terminal::Side;

use super::element::TerminalStyle;

/// Mirrors GPUI's `round_half_toward_zero` (`Window::snap_bounds`), so snapped
/// origins, baselines, and decoration offsets match GPUI's device-pixel grid
/// identically.
#[inline]
pub(crate) fn round_half_toward_zero(value: f32) -> f32 {
    (value.abs() - 0.5).ceil().copysign(value)
}

#[inline]
pub(crate) fn sanitize_scale(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

/// Converts logical cell metrics and display scale into integer device pixels,
/// clamped to the Kitty/wire range of `1..=1024` pixels per side.
pub(crate) fn device_cell_size_dp(
    cell_width: f32,
    line_height: f32,
    scale_factor: f32,
) -> (u16, u16) {
    let scale = sanitize_scale(scale_factor);
    let raw_w = cell_width * scale;
    let raw_h = line_height * scale;
    let width = if raw_w.is_finite() {
        raw_w.round().clamp(1.0, 1024.0) as u16
    } else {
        1
    };
    let height = if raw_h.is_finite() {
        raw_h.round().clamp(1.0, 1024.0) as u16
    } else {
        1
    };
    (width, height)
}

/// Origin-independent size-only terminal grid measurement shared across
/// `TerminalElement`, `terminal/control.rs`, remote pane measurement, and
/// initial-size estimators.
///
/// Computes `cols` and `rows` from `floor(bounds.size * scale) / cell_dp` so
/// shifting a pane's origin at constant width never flips `cols` by ±1, while
/// returning `None` on zero, negative, non-finite, or sub-1-dp bounds.
pub(crate) fn measure_terminal_grid(
    width: f32,
    height: f32,
    cell_width: f32,
    line_height: f32,
    scale_factor: f32,
) -> Option<TerminalGridSize> {
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return None;
    }
    let scale = sanitize_scale(scale_factor);
    let width_dp = (width * scale).floor();
    let height_dp = (height * scale).floor();
    if !(width_dp.is_finite() && height_dp.is_finite() && width_dp >= 1.0 && height_dp >= 1.0) {
        return None;
    }
    let width_dp = width_dp.min(i32::MAX as f32) as i32;
    let height_dp = height_dp.min(i32::MAX as f32) as i32;
    let (cell_w_dp, cell_h_dp) = device_cell_size_dp(cell_width, line_height, scale);
    let cols = (width_dp / i32::from(cell_w_dp)).clamp(2, i32::from(u16::MAX)) as u16;
    let rows = (height_dp / i32::from(cell_h_dp)).clamp(2, i32::from(u16::MAX)) as u16;
    Some(TerminalGridSize {
        cols,
        rows,
        cell_width: cell_w_dp,
        cell_height: cell_h_dp,
    })
}

/// Measures a pane's `TerminalGridSize` using the window's resolved monospace
/// `em_advance`, unsnapped `font_size * line_height_factor`, and display scale.
pub(crate) fn measure_pane_grid(
    pane_size: Size<Pixels>,
    style: &TerminalStyle,
    window: &Window,
) -> Option<TerminalGridSize> {
    let text_system = window.text_system();
    let font_id = text_system.resolve_font(&style.font);
    let font_size = px(style.font_size);
    let cell_width = text_system
        .em_advance(font_id, font_size)
        .unwrap_or(px(style.font_size * 0.6));
    measure_terminal_grid(
        f32::from(pane_size.width),
        f32::from(pane_size.height),
        f32::from(cell_width),
        style.raw_line_height(),
        window.scale_factor(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CellRectDp {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

impl CellRectDp {
    pub(crate) const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub(crate) const fn width(self) -> i32 {
        self.right - self.left
    }

    pub(crate) const fn height(self) -> i32 {
        self.bottom - self.top
    }

    #[inline]
    pub(crate) const fn offset_x(self, dx: i32) -> Self {
        Self {
            left: self.left.saturating_add(dx),
            top: self.top,
            right: self.right.saturating_add(dx),
            bottom: self.bottom,
        }
    }

    pub(crate) fn to_bounds(self, scale_factor: f32) -> Bounds<Pixels> {
        let scale = sanitize_scale(scale_factor);
        Bounds::from_corners(
            point(px(self.left as f32 / scale), px(self.top as f32 / scale)),
            point(
                px(self.right as f32 / scale),
                px(self.bottom as f32 / scale),
            ),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DeviceGrid {
    pub(crate) scale_factor: f32,
    pub(crate) origin_x_dp: i32,
    pub(crate) origin_y_dp: i32,
    pub(crate) cell_w_dp: u16,
    pub(crate) cell_h_dp: u16,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
}

impl DeviceGrid {
    pub(crate) fn new(
        origin: Point<Pixels>,
        cell_w_dp: u16,
        cell_h_dp: u16,
        cols: u16,
        rows: u16,
        scale_factor: f32,
    ) -> Self {
        let scale = sanitize_scale(scale_factor);
        let origin_x_dp = round_half_toward_zero(f32::from(origin.x) * scale) as i32;
        let origin_y_dp = round_half_toward_zero(f32::from(origin.y) * scale) as i32;
        Self {
            scale_factor: scale,
            origin_x_dp,
            origin_y_dp,
            cell_w_dp: cell_w_dp.clamp(1, 1024),
            cell_h_dp: cell_h_dp.clamp(1, 1024),
            cols,
            rows,
        }
    }

    pub(crate) fn from_bounds(
        bounds: Bounds<Pixels>,
        em_advance: f32,
        raw_line_height: f32,
        scale_factor: f32,
        cols: u16,
        rows: u16,
    ) -> Self {
        let scale = sanitize_scale(scale_factor);
        let (cell_w_dp, cell_h_dp) = device_cell_size_dp(em_advance, raw_line_height, scale);
        Self::new(bounds.origin, cell_w_dp, cell_h_dp, cols, rows, scale)
    }

    #[inline]
    pub(crate) fn dp_to_px(self, dp: i32) -> Pixels {
        px(dp as f32 / self.scale_factor)
    }

    #[inline]
    pub(crate) fn cell_width_px(self) -> Pixels {
        self.dp_to_px(i32::from(self.cell_w_dp))
    }

    #[inline]
    pub(crate) fn cell_height_px(self) -> Pixels {
        self.dp_to_px(i32::from(self.cell_h_dp))
    }

    #[inline]
    pub(crate) fn col_x_dp(self, col: usize) -> i32 {
        self.origin_x_dp
            .saturating_add((col as i32).saturating_mul(i32::from(self.cell_w_dp)))
    }

    #[inline]
    pub(crate) fn row_y_dp(self, row: usize) -> i32 {
        self.origin_y_dp
            .saturating_add((row as i32).saturating_mul(i32::from(self.cell_h_dp)))
    }

    #[inline]
    pub(crate) fn col_x_signed_dp(self, col: i32) -> i32 {
        self.origin_x_dp
            .saturating_add(col.saturating_mul(i32::from(self.cell_w_dp)))
    }

    #[inline]
    pub(crate) fn row_y_signed_dp(self, row: i32) -> i32 {
        self.origin_y_dp
            .saturating_add(row.saturating_mul(i32::from(self.cell_h_dp)))
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn cell_origin(self, row: usize, col: usize) -> Point<Pixels> {
        point(
            self.dp_to_px(self.col_x_dp(col)),
            self.dp_to_px(self.row_y_dp(row)),
        )
    }

    #[inline]
    pub(crate) fn rect_dp_to_bounds(self, rect: CellRectDp) -> Bounds<Pixels> {
        rect.to_bounds(self.scale_factor)
    }

    #[inline]
    pub(crate) fn span_rect_dp(self, row: usize, col_start: usize, col_end: usize) -> CellRectDp {
        CellRectDp {
            left: self.col_x_dp(col_start),
            top: self.row_y_dp(row),
            right: self.col_x_dp(col_end),
            bottom: self.row_y_dp(row + 1),
        }
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn cell_rect_dp(self, row: usize, col: usize) -> CellRectDp {
        self.span_rect_dp(row, col, col + 1)
    }

    #[inline]
    pub(crate) fn span_bounds(
        self,
        row: usize,
        col_start: usize,
        col_end: usize,
    ) -> Bounds<Pixels> {
        self.rect_dp_to_bounds(self.span_rect_dp(row, col_start, col_end))
    }

    #[inline]
    pub(crate) fn span_rect_dp_shifted(
        self,
        row: usize,
        col_start: usize,
        col_end: usize,
        x_offset_dp: i32,
    ) -> CellRectDp {
        self.span_rect_dp(row, col_start, col_end)
            .offset_x(x_offset_dp)
    }

    #[inline]
    pub(crate) fn span_bounds_shifted(
        self,
        row: usize,
        col_start: usize,
        col_end: usize,
        x_offset_dp: i32,
    ) -> Bounds<Pixels> {
        self.rect_dp_to_bounds(self.span_rect_dp_shifted(row, col_start, col_end, x_offset_dp))
    }

    #[inline]
    pub(crate) fn cell_bounds(self, row: usize, col: usize, col_span: usize) -> Bounds<Pixels> {
        self.span_bounds(row, col, col + col_span)
    }

    /// Maps a Kitty graphics placement into integer device-pixel corners.
    ///
    /// When `session_cell == (cell_w_dp, cell_h_dp)` (or `CellSize::ZERO`),
    /// coordinates map **1:1 in integer device pixels** with zero floating-point
    /// scaling. When viewing a remote session with a mismatched `session_cell`,
    /// pixel coordinates scale proportionally in device pixels and snap cleanly
    /// to integer corners while keeping positive dimensions at least `1` dp.
    pub(crate) fn kitty_dest_rect_dp(
        self,
        placement: &RenderImagePlacement,
        session_cell: CellSize,
    ) -> Option<CellRectDp> {
        let scale_axis_dp = |value: u32, viewer_dp: u16, session_dp: u16, min_positive: i32| {
            if session_dp == 0 || session_dp == viewer_dp {
                i32::try_from(value).ok()
            } else if value == 0 {
                Some(0)
            } else {
                let scaled =
                    (f64::from(value) * f64::from(viewer_dp) / f64::from(session_dp)).round();
                if !scaled.is_finite() {
                    return None;
                }
                let clamped = scaled.clamp(f64::from(min_positive), f64::from(i32::MAX));
                Some(clamped as i32)
            }
        };

        let dest_w_dp = if placement.pixel_width > 0 {
            scale_axis_dp(placement.pixel_width, self.cell_w_dp, session_cell.width, 1)?
        } else if placement.grid_cols > 0 {
            i32::try_from(placement.grid_cols)
                .ok()?
                .checked_mul(i32::from(self.cell_w_dp))?
        } else {
            return None;
        };
        let dest_h_dp = if placement.pixel_height > 0 {
            scale_axis_dp(
                placement.pixel_height,
                self.cell_h_dp,
                session_cell.height,
                1,
            )?
        } else if placement.grid_rows > 0 {
            i32::try_from(placement.grid_rows)
                .ok()?
                .checked_mul(i32::from(self.cell_h_dp))?
        } else {
            return None;
        };
        if dest_w_dp <= 0 || dest_h_dp <= 0 {
            return None;
        }

        let offset_x_dp = scale_axis_dp(
            placement.cell_offset_x,
            self.cell_w_dp,
            session_cell.width,
            0,
        )?;
        let offset_y_dp = scale_axis_dp(
            placement.cell_offset_y,
            self.cell_h_dp,
            session_cell.height,
            0,
        )?;
        let left = self
            .col_x_signed_dp(placement.viewport_col)
            .saturating_add(offset_x_dp);
        let top = self
            .row_y_signed_dp(placement.viewport_row)
            .saturating_add(offset_y_dp);
        Some(CellRectDp::new(
            left,
            top,
            left.saturating_add(dest_w_dp),
            top.saturating_add(dest_h_dp),
        ))
    }

    /// Converts a logical pointer coordinate into a continuous device-pixel
    /// offset relative to `(origin_x_dp, origin_y_dp)`.
    ///
    /// Snaps values within floating-point round-trip ULP tolerance of an integer
    /// so `dp_to_px(origin + k)` recovers exact `k` across non-dyadic scales.
    fn local_dp(self, position: Point<Pixels>) -> (f64, f64) {
        let to_dp = |logical: Pixels, origin_dp: i32| -> f64 {
            let abs_dp =
                snap_near_int(f64::from(f32::from(logical)) * f64::from(self.scale_factor));
            abs_dp - f64::from(origin_dp)
        };
        (
            to_dp(position.x, self.origin_x_dp),
            to_dp(position.y, self.origin_y_dp),
        )
    }

    pub(crate) fn viewport_cell(self, position: Point<Pixels>) -> (usize, usize) {
        let (local_x_dp, local_y_dp) = self.local_dp(position);
        let max_col = usize::from(self.cols).saturating_sub(1);
        let max_row = usize::from(self.rows).saturating_sub(1);
        let col = if local_x_dp <= 0.0 || self.cols == 0 {
            0
        } else {
            ((local_x_dp / f64::from(self.cell_w_dp)).floor() as usize).min(max_col)
        };
        let row = if local_y_dp <= 0.0 || self.rows == 0 {
            0
        } else {
            ((local_y_dp / f64::from(self.cell_h_dp)).floor() as usize).min(max_row)
        };
        (col, row)
    }

    pub(crate) fn cell_and_side(self, position: Point<Pixels>) -> (usize, usize, Side) {
        let (col, row) = self.viewport_cell(position);
        let (local_x_dp, _) = self.local_dp(position);
        let cell_w = f64::from(self.cell_w_dp);
        let grid_w = cell_w * f64::from(self.cols);
        let clamped_x = if grid_w > 0.0 {
            local_x_dp.clamp(0.0, (grid_w - 0.001).max(0.0))
        } else {
            0.0
        };
        let offset = clamped_x - (col as f64) * cell_w;
        let side = if offset <= cell_w * 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (col, row, side)
    }

    /// Maps a logical pointer position into zero-based SGR-Pixels (`1016`)
    /// coordinates in the session's pixel space.
    ///
    /// When `session_cell == (cell_w_dp, cell_h_dp)` (or `CellSize::ZERO`),
    /// returns the exact clamped integer device-pixel offset relative to
    /// `(origin_x_dp, origin_y_dp)` so pointer coordinates align pixel-for-pixel
    /// with 1:1 Kitty placements.
    pub(crate) fn sgr_pixel_position(
        self,
        position: Point<Pixels>,
        session_cell: CellSize,
    ) -> (u32, u32) {
        let (local_x_dp, local_y_dp) = self.local_dp(position);
        let map_axis = |local_dp: f64, viewer_dp: u16, session_dp: u16, cells: u16| -> u32 {
            let target_cell = if session_dp > 0 {
                session_dp
            } else {
                viewer_dp
            };
            let total_px = u32::from(cells).saturating_mul(u32::from(target_cell));
            if total_px == 0 || !local_dp.is_finite() || local_dp <= 0.0 {
                return 0;
            }
            let max_px = total_px - 1;
            let mapped = if session_dp == 0 || session_dp == viewer_dp {
                local_dp.floor()
            } else {
                (local_dp * f64::from(target_cell) / f64::from(viewer_dp)).floor()
            };
            if mapped <= 0.0 {
                0
            } else if mapped >= f64::from(max_px) {
                max_px
            } else {
                mapped as u32
            }
        };
        (
            map_axis(local_x_dp, self.cell_w_dp, session_cell.width, self.cols),
            map_axis(local_y_dp, self.cell_h_dp, session_cell.height, self.rows),
        )
    }
}

fn snap_near_int(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let rounded = value.round();
    let tol = (value.abs() * f64::from(f32::EPSILON) * 2.0).max(1e-6);
    if (value - rounded).abs() <= tol {
        rounded
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    /// Independent reference implementation of half-toward-zero rounding so tests
    /// cannot mask a bug in production `round_half_toward_zero`.
    fn reference_round_half_toward_zero(value: f32) -> f32 {
        let trunc = value.trunc();
        let frac = (value - trunc).abs();
        if frac > 0.5 {
            trunc + value.signum()
        } else {
            trunc
        }
    }

    fn gpui_snap_bounds(bounds: Bounds<Pixels>, scale_factor: f32) -> CellRectDp {
        let left = reference_round_half_toward_zero(f32::from(bounds.left()) * scale_factor);
        let top = reference_round_half_toward_zero(f32::from(bounds.top()) * scale_factor);
        let right =
            reference_round_half_toward_zero(f32::from(bounds.right()) * scale_factor).max(left);
        let bottom =
            reference_round_half_toward_zero(f32::from(bounds.bottom()) * scale_factor).max(top);
        CellRectDp {
            left: left as i32,
            top: top as i32,
            right: right as i32,
            bottom: bottom as i32,
        }
    }

    /// Mirrors GPUI `Window::paint_glyph`'s `SUBPIXEL_VARIANTS_X = 4` quantization
    /// (`gpui-0.3.0/src/window.rs`).
    fn gpui_subpixel_variant_x(logical_x: Pixels, scale_factor: f32) -> u8 {
        const SUBPIXEL_VARIANTS_X: u8 = 4;
        let scaled = f32::from(logical_x) * scale_factor;
        let quantized = reference_round_half_toward_zero(scaled * f32::from(SUBPIXEL_VARIANTS_X))
            / f32::from(SUBPIXEL_VARIANTS_X);
        let frac = quantized - quantized.floor();
        ((frac * f32::from(SUBPIXEL_VARIANTS_X)).round() as u8) % SUBPIXEL_VARIANTS_X
    }

    #[test]
    fn origin_snapping_breaks_half_device_pixel_ties_toward_zero() {
        // Explicit signed tie goldens: ordinary `f32::round` (half-away-from-zero)
        // would produce ±1 / ±2 / ±3 here instead of matching GPUI's
        // `round_half_toward_zero`.
        for (origin_x, origin_y, scale, expected_x, expected_y) in [
            (0.25_f32, -0.25_f32, 2.0_f32, 0_i32, 0_i32),
            (0.75, -0.75, 2.0, 1, -1),
            (1.25, -1.25, 2.0, 2, -2),
            (0.5, -0.5, 1.0, 0, 0),
            (1.5, -1.5, 1.0, 1, -1),
            (2.0, -2.0, 1.25, 2, -2),
            // Non-ties just either side of ±0.5 dp.
            (0.24, -0.24, 2.0, 0, 0),
            (0.26, -0.26, 2.0, 1, -1),
            (0.76, -0.76, 2.0, 2, -2),
        ] {
            let grid = DeviceGrid::new(point(px(origin_x), px(origin_y)), 16, 36, 80, 24, scale);
            assert_eq!(
                (grid.origin_x_dp, grid.origin_y_dp),
                (expected_x, expected_y),
                "origin=({origin_x}, {origin_y}) at scale={scale}"
            );
        }
    }

    #[test]
    fn device_grid_snap_invariants_across_scales_fonts_zooms_and_origins() {
        let mut scales: Vec<f32> = (100..=300).map(|pct| pct as f32 / 100.0).collect();
        scales.push(4.0 / 3.0);
        scales.push(2.4);
        scales.push(2.667);

        let font_sizes: Vec<f32> = (8..=32).map(|size| size as f32).collect();
        let zooms = [0.8_f32, 1.0, 1.1, 1.2, 1.25, 1.5];
        let origins = [0.0_f32, 0.25, 0.5, 0.75, 13.25, 29.5, 117.75];

        // First verify direct dp_to_px round-trip across the full coordinate range.
        for &scale in &scales {
            for k in [-1024_i32, -17, -1, 0, 1, 7, 19, 128, 1023, 4096, 16384] {
                let logical = px(k as f32 / scale);
                let snapped = reference_round_half_toward_zero(f32::from(logical) * scale) as i32;
                assert_eq!(snapped, k, "dp_to_px drift for k={k} scale={scale}");
                assert_eq!(
                    gpui_subpixel_variant_x(logical, scale),
                    0,
                    "subpixel variant drift for k={k} scale={scale}"
                );
            }
        }

        // Sweep scales x font sizes (8..=32) x zooms x origins for adjacent cell seams/overlaps.
        for &scale in &scales {
            for &base_font in &font_sizes {
                for &zoom in &zooms {
                    let font_size = base_font * zoom;
                    let em_advance = font_size * 0.6;
                    let raw_line_height = font_size * 1.4;
                    let measured =
                        measure_terminal_grid(960.0, 540.0, em_advance, raw_line_height, scale)
                            .expect("non-empty pane");

                    for &origin_offset in &origins {
                        let bounds = Bounds::new(
                            point(px(origin_offset), px(origin_offset + 12.0)),
                            size(px(960.0), px(540.0)),
                        );
                        let grid = DeviceGrid::from_bounds(
                            bounds,
                            em_advance,
                            raw_line_height,
                            scale,
                            measured.cols,
                            measured.rows,
                        );
                        assert_eq!(grid.cell_w_dp, measured.cell_width);
                        assert_eq!(grid.cell_h_dp, measured.cell_height);

                        let cols_to_check = usize::from(grid.cols).min(16);
                        let rows_to_check = usize::from(grid.rows).min(6);
                        for row in 0..rows_to_check {
                            let mut prev_right: Option<i32> = None;
                            for col in 0..cols_to_check {
                                let rect_dp = grid.cell_rect_dp(row, col);
                                let snapped =
                                    gpui_snap_bounds(grid.cell_bounds(row, col, 1), scale);
                                assert_eq!(
                                    snapped, rect_dp,
                                    "cell snap mismatch scale={scale} font={font_size} origin={origin_offset} ({row},{col})"
                                );
                                if let Some(prev) = prev_right {
                                    assert_eq!(
                                        snapped.left, prev,
                                        "horizontal gap/overlap scale={scale} font={font_size} origin={origin_offset} ({row},{col})"
                                    );
                                }
                                prev_right = Some(snapped.right);

                                // ASCII column origin lands on subpixel_variant.x == 0.
                                assert_eq!(
                                    gpui_subpixel_variant_x(
                                        grid.dp_to_px(grid.col_x_dp(col)),
                                        scale
                                    ),
                                    0,
                                    "ASCII subpixel phase != 0 at scale={scale} col={col}"
                                );
                            }
                            if row > 0 {
                                let above =
                                    gpui_snap_bounds(grid.cell_bounds(row - 1, 0, 1), scale);
                                let cur = gpui_snap_bounds(grid.cell_bounds(row, 0, 1), scale);
                                assert_eq!(
                                    cur.top, above.bottom,
                                    "vertical gap/overlap scale={scale} font={font_size} origin={origin_offset} row={row}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sizing_is_origin_independent_and_stays_inside_snapped_pane() {
        for scale in [1.0_f32, 1.1, 1.25, 1.5, 1.75, 2.0, 4.0 / 3.0] {
            for (width, height, font_size) in [
                (800.0_f32, 600.0_f32, 13.0_f32),
                (799.25, 431.75, 14.0),
                (412.5, 219.5, 15.0 * 1.2),
            ] {
                let em = font_size * 0.6;
                let lh = font_size * 1.4;
                let baseline = measure_terminal_grid(width, height, em, lh, scale).unwrap();
                for shift in [0.0_f32, 0.1, 0.25, 0.49, 0.5, 0.51, 0.75, 13.3, 240.75] {
                    let bounds = Bounds::new(
                        point(px(shift), px(shift + 7.25)),
                        size(px(width), px(height)),
                    );
                    let shifted = measure_terminal_grid(
                        f32::from(bounds.size.width),
                        f32::from(bounds.size.height),
                        em,
                        lh,
                        scale,
                    )
                    .unwrap();
                    assert_eq!(shifted, baseline, "origin shift {shift} changed grid size");

                    let grid =
                        DeviceGrid::from_bounds(bounds, em, lh, scale, shifted.cols, shifted.rows);
                    let pane_right_dp =
                        round_half_toward_zero(f32::from(bounds.right()) * scale) as i32;
                    let pane_bottom_dp =
                        round_half_toward_zero(f32::from(bounds.bottom()) * scale) as i32;
                    assert!(
                        i32::from(grid.cols) * i32::from(grid.cell_w_dp)
                            <= pane_right_dp - grid.origin_x_dp,
                        "cols overflow snapped pane at scale={scale} shift={shift}"
                    );
                    assert!(
                        i32::from(grid.rows) * i32::from(grid.cell_h_dp)
                            <= pane_bottom_dp - grid.origin_y_dp,
                        "rows overflow snapped pane at scale={scale} shift={shift}"
                    );
                }
            }
        }
    }

    #[test]
    fn zero_and_sub_pixel_bounds_return_none() {
        assert_eq!(measure_terminal_grid(0.0, 200.0, 8.0, 18.0, 2.0), None);
        assert_eq!(measure_terminal_grid(200.0, 0.0, 8.0, 18.0, 2.0), None);
        assert_eq!(measure_terminal_grid(-10.0, 200.0, 8.0, 18.0, 2.0), None);
        assert_eq!(measure_terminal_grid(f32::NAN, 200.0, 8.0, 18.0, 2.0), None);
        // Sub-1-device-pixel bounds (`0.4 * 2.0 = 0.8 -> floor = 0`).
        assert_eq!(measure_terminal_grid(0.4, 200.0, 8.0, 18.0, 2.0), None);
        assert_eq!(measure_terminal_grid(200.0, 0.4, 8.0, 18.0, 2.0), None);
        // Exactly 1 device pixel is valid and clamps to minimum 2x2 grid.
        let tiny = measure_terminal_grid(0.5, 0.5, 8.0, 18.0, 2.0).expect("1 dp is placed");
        assert_eq!((tiny.cols, tiny.rows), (2, 2));
    }

    #[test]
    fn kitty_dest_rect_maps_1_to_1_natively_and_scales_remote_cleanly() {
        let placement = RenderImagePlacement {
            image_id: 1,
            image_generation: 1,
            placement_id: 1,
            kind: runner_terminal::RenderKittyPlacementKind::Fixed,
            viewport_col: 2,
            viewport_row: 3,
            grid_cols: 8,
            grid_rows: 3,
            cell_offset_x: 1,
            cell_offset_y: 2,
            pixel_width: 144,
            pixel_height: 100,
            source_x: 0,
            source_y: 0,
            source_width: 144,
            source_height: 100,
            z: 0,
        };

        // 1.75x DPI + 1.2x zoom (15 px font, 1.4 line height) and 1.25x DPI defaults.
        for (scale, font_size) in [(1.75_f32, 15.0 * 1.2), (1.25_f32, 13.0)] {
            let em = font_size * 0.6;
            let lh = font_size * 1.4;
            let bounds = Bounds::new(point(px(13.25), px(27.5)), size(px(800.0), px(600.0)));
            let measured = measure_terminal_grid(800.0, 600.0, em, lh, scale).unwrap();
            let grid = DeviceGrid::from_bounds(bounds, em, lh, scale, measured.cols, measured.rows);
            let session_cell = CellSize {
                width: grid.cell_w_dp,
                height: grid.cell_h_dp,
            };
            let rect = grid
                .kitty_dest_rect_dp(&placement, session_cell)
                .expect("native placement");
            assert_eq!((rect.width(), rect.height()), (144, 100));
            assert_eq!(rect.left, grid.col_x_dp(2) + 1);
            assert_eq!(rect.top, grid.row_y_dp(3) + 2);

            let snapped = gpui_snap_bounds(grid.rect_dp_to_bounds(rect), scale);
            assert_eq!(snapped, rect);
            assert_eq!((snapped.width(), snapped.height()), (144, 100));
        }

        // Mismatched remote session_cell scales proportionally without NaN/zero bounds.
        let grid = DeviceGrid::new(point(px(10.0), px(20.0)), 10, 20, 80, 24, 1.25);
        let remote = grid
            .kitty_dest_rect_dp(
                &placement,
                CellSize {
                    width: 20,
                    height: 40,
                },
            )
            .expect("remote placement");
        assert_eq!((remote.width(), remote.height()), (72, 50));

        // Extreme remote downscaling preserves >= 1 dp for positive dimensions.
        let tiny_placement = RenderImagePlacement {
            pixel_width: 1,
            pixel_height: 1,
            cell_offset_x: 1,
            cell_offset_y: 1,
            ..placement
        };
        let downscaled = grid
            .kitty_dest_rect_dp(
                &tiny_placement,
                CellSize {
                    width: 1000,
                    height: 1000,
                },
            )
            .expect("downscaled placement stays positive");
        assert_eq!((downscaled.width(), downscaled.height()), (1, 1));
    }

    #[test]
    fn mouse_and_hit_testing_round_trip_exact_device_pixels() {
        for scale in [1.0_f32, 1.1, 1.25, 1.5, 1.75, 2.0] {
            let bounds = Bounds::new(point(px(13.25), px(27.5)), size(px(800.0), px(600.0)));
            let em = 15.0 * 1.2 * 0.6;
            let lh = 15.0 * 1.2 * 1.4;
            let measured = measure_terminal_grid(800.0, 600.0, em, lh, scale).unwrap();
            let grid = DeviceGrid::from_bounds(bounds, em, lh, scale, measured.cols, measured.rows);
            let session_cell = CellSize {
                width: grid.cell_w_dp,
                height: grid.cell_h_dp,
            };

            // Every exact device-pixel inside a 144x100 placement at cell (2, 3) round-trips.
            let base_x_dp = 2 * i32::from(grid.cell_w_dp);
            let base_y_dp = 3 * i32::from(grid.cell_h_dp);
            for dx in [0, 1, 71, 72, 143] {
                for dy in [0, 1, 49, 50, 99] {
                    let pos = point(
                        grid.dp_to_px(grid.origin_x_dp + base_x_dp + dx),
                        grid.dp_to_px(grid.origin_y_dp + base_y_dp + dy),
                    );
                    assert_eq!(
                        grid.sgr_pixel_position(pos, session_cell),
                        ((base_x_dp + dx) as u32, (base_y_dp + dy) as u32),
                        "SGR-Pixels mismatch at scale={scale} offset=({dx},{dy})"
                    );
                }
            }

            // Exact cell boundaries map to the right cell with Side::Left.
            for col in [0usize, 1, 5, usize::from(grid.cols) - 1] {
                for row in [0usize, 1, 4, usize::from(grid.rows) - 1] {
                    let pos = grid.cell_origin(row, col);
                    assert_eq!(grid.viewport_cell(pos), (col, row));
                    assert_eq!(grid.cell_and_side(pos), (col, row, Side::Left));
                }
            }
        }
    }
}
