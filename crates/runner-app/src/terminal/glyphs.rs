use gpui::{fill, point, px, size, Bounds, ContentMask, Hsla, PathBuilder, Pixels, Point, Window};

use super::grid::{sanitize_scale, CellRectDp};

#[path = "glyph_data.rs"]
mod data;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Draw {
    Fill,
    Stroke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scale {
    Cell,
    Char,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Octant {
    x: u8,
    y: u8,
    width: u8,
    height: u8,
}

impl Octant {
    pub(super) const fn new(x: u8, y: u8, width: u8, height: u8) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Part {
    Octants(&'static [Octant]),
    Pattern {
        alpha: f32,
        clip: &'static str,
    },
    Path {
        data: &'static str,
        draw: Draw,
        stroke_width: f32,
        scale: Scale,
        left_padding: f32,
        right_padding: f32,
        snap: bool,
    },
    DynamicPath {
        base: &'static str,
        x: &'static str,
        y: &'static str,
        draw: Draw,
        stroke_width: f32,
        scale: Scale,
    },
    NegativePath {
        data: &'static str,
        draw: Draw,
        scale: Scale,
    },
}

#[derive(Clone, Copy)]
enum Glyph {
    Parts(&'static [Part]),
    Braille(u8),
}

pub(crate) struct ProceduralCell {
    glyph: Glyph,
    rect_dp: CellRectDp,
    bounds: Bounds<Pixels>,
    scale_factor: f32,
    foreground: Hsla,
    background: Hsla,
    font_size: Pixels,
}

impl ProceduralCell {
    pub(crate) fn new(
        character: char,
        rect_dp: CellRectDp,
        scale_factor: f32,
        foreground: Hsla,
        background: Hsla,
        font_size: Pixels,
    ) -> Option<Self> {
        let scale_factor = sanitize_scale(scale_factor);
        Some(Self {
            glyph: glyph(character)?,
            rect_dp,
            bounds: rect_dp.to_bounds(scale_factor),
            scale_factor,
            foreground,
            background,
            font_size,
        })
    }

    #[cfg(test)]
    pub(crate) fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    pub(crate) fn paint(&self, window: &mut Window) {
        if matches!(self.glyph, Glyph::Braille(0)) {
            return;
        }
        let scale_factor = self.scale_factor;
        window.with_content_mask(
            Some(ContentMask {
                bounds: self.bounds,
            }),
            |window| match self.glyph {
                Glyph::Parts(parts) => {
                    for part in parts {
                        paint_part(*part, self, scale_factor, window);
                    }
                }
                Glyph::Braille(pattern) => {
                    paint_braille(pattern, self.rect_dp, scale_factor, self.foreground, window)
                }
            },
        );
    }
}

fn glyph(character: char) -> Option<Glyph> {
    if character < '\u{2500}' {
        return None;
    }
    if ('\u{2800}'..='\u{28ff}').contains(&character) {
        return Some(Glyph::Braille((character as u32 - 0x2800) as u8));
    }
    data::table_parts(character).map(Glyph::Parts)
}

fn paint_part(part: Part, cell: &ProceduralCell, scale_factor: f32, window: &mut Window) {
    let cell_area = cell.rect_dp;
    let cell_width_dp = cell.rect_dp.width();
    match part {
        Part::Octants(rects) => {
            for rect in rects {
                window.paint_quad(fill(
                    octant_bounds(cell_area, *rect).to_bounds(scale_factor),
                    cell.foreground,
                ));
            }
        }
        Part::Pattern { alpha, clip } => {
            // Preserve xterm's pattern coverage as flat alpha instead of a device-pixel dither,
            // which keeps the intended shade without introducing moire under app zoom.
            let mut color = cell.foreground;
            color.a *= alpha;
            if clip.is_empty() {
                window.paint_quad(fill(cell.bounds, color));
            } else {
                paint_path(
                    clip,
                    None,
                    Draw::Fill,
                    0.,
                    cell_area,
                    cell_width_dp,
                    0.,
                    0.,
                    false,
                    color,
                    scale_factor,
                    window,
                );
            }
        }
        Part::Path {
            data,
            draw,
            stroke_width,
            scale,
            left_padding,
            right_padding,
            snap,
        } => {
            let area = scale_area(cell_area, scale, f32::from(cell.font_size), scale_factor);
            let width = resolved_stroke_width(draw, stroke_width, cell.font_size);
            let padding_unit_dp = (f32::from(cell.font_size) / 24.) * scale_factor;
            paint_path(
                data,
                None,
                draw,
                width,
                area,
                cell_width_dp,
                left_padding * padding_unit_dp,
                right_padding * padding_unit_dp,
                snap,
                cell.foreground,
                scale_factor,
                window,
            );
        }
        Part::DynamicPath {
            base,
            x,
            y,
            draw,
            stroke_width,
            scale,
        } => {
            let area = scale_area(cell_area, scale, f32::from(cell.font_size), scale_factor);
            let width = resolved_stroke_width(draw, stroke_width, cell.font_size);
            paint_path(
                base,
                Some((x, y)),
                draw,
                width,
                area,
                cell_width_dp,
                0.,
                0.,
                true,
                cell.foreground,
                scale_factor,
                window,
            );
        }
        Part::NegativePath { data, draw, scale } => {
            window.paint_quad(fill(cell.bounds, cell.foreground));
            let area = scale_area(cell_area, scale, f32::from(cell.font_size), scale_factor);
            // GPUI strokes use butt caps, so open cutouts end half a stroke earlier than xterm's
            // square-capped negative paths.
            let width = if draw == Draw::Stroke { 1. } else { 0. };
            paint_path(
                data,
                None,
                draw,
                width,
                area,
                cell_width_dp,
                0.,
                0.,
                false,
                cell.background,
                scale_factor,
                window,
            );
        }
    }
}

fn resolved_stroke_width(draw: Draw, stroke_width: f32, font_size: Pixels) -> f32 {
    if draw == Draw::Fill {
        0.
    } else if stroke_width > 0. {
        stroke_width
    } else {
        f32::from(font_size) / 12.
    }
}

fn scale_area(cell: CellRectDp, scale: Scale, font_size: f32, scale_factor: f32) -> CellRectDp {
    if scale == Scale::Cell {
        return cell;
    }
    // GPUI exposes the em advance and font size but not xterm's measured character line box, so
    // CHAR shapes use the full cell width and a floor-anchored font-size-tall integer dp box.
    let cell_height_dp = cell.height();
    let char_height_dp = ((font_size * scale_factor).round() as i32).clamp(0, cell_height_dp);
    let top = cell.top + (cell_height_dp - char_height_dp) / 2;
    CellRectDp {
        left: cell.left,
        right: cell.right,
        top,
        bottom: top + char_height_dp,
    }
}

fn octant_bounds(cell: CellRectDp, octant: Octant) -> CellRectDp {
    let w = cell.width();
    let h = cell.height();
    CellRectDp {
        left: cell.left + (w * i32::from(octant.x)) / 8,
        top: cell.top + (h * i32::from(octant.y)) / 8,
        right: cell.left + (w * i32::from(octant.x + octant.width)) / 8,
        bottom: cell.top + (h * i32::from(octant.y + octant.height)) / 8,
    }
}

fn paint_braille(
    pattern: u8,
    area: CellRectDp,
    scale_factor: f32,
    color: Hsla,
    window: &mut Window,
) {
    const POSITIONS: [(u8, u8); 8] = [
        (1, 0),
        (1, 2),
        (1, 4),
        (5, 0),
        (5, 2),
        (5, 4),
        (1, 6),
        (5, 6),
    ];
    let left = area.left as f32 / scale_factor;
    let top = area.top as f32 / scale_factor;
    let width = area.width() as f32 / scale_factor;
    let height = area.height() as f32 / scale_factor;
    let x_eighth = width / 8.;
    let padding_y = height * 0.1;
    let y_eighth = height * 0.8 / 8.;
    let radius = x_eighth.min(y_eighth);
    for (bit, (x, y)) in POSITIONS.into_iter().enumerate() {
        if pattern & (1 << bit) == 0 {
            continue;
        }
        let center_x = left + (x + 1) as f32 * x_eighth;
        let center_y = top + padding_y + (y + 1) as f32 * y_eighth;
        window.paint_quad(
            fill(
                Bounds::new(
                    point(px(center_x - radius), px(center_y - radius)),
                    size(px(radius * 2.), px(radius * 2.)),
                ),
                color,
            )
            .corner_radii(px(radius)),
        );
    }
}

fn snapped_stroke_device_pixels(stroke_width: f32, scale_factor: f32) -> i32 {
    if stroke_width <= 0. {
        0
    } else {
        (stroke_width * scale_factor).round().max(1.) as i32
    }
}

fn bounds_from_device_pixels(
    left_dp: i32,
    top_dp: i32,
    right_dp: i32,
    bottom_dp: i32,
    scale_factor: f32,
) -> Bounds<Pixels> {
    CellRectDp::new(left_dp, top_dp, right_dp, bottom_dp).to_bounds(scale_factor)
}

#[derive(Clone, Copy)]
struct AxisBounds {
    start_dp: i32,
    end_dp: i32,
}

impl AxisBounds {
    const fn new(start_dp: i32, end_dp: i32) -> Self {
        Self { start_dp, end_dp }
    }

    const fn extent_dp(self) -> i32 {
        self.end_dp - self.start_dp
    }

    fn stroke_span_dp(self, value: f32, stroke_dp: i32) -> (i32, i32) {
        let anchor = (value * self.extent_dp() as f32).floor() as i32;
        let min_dp = self.start_dp + anchor - stroke_dp / 2;
        (min_dp, min_dp + stroke_dp)
    }

    fn endpoint_dp(self, value: f32) -> i32 {
        if value == 0. {
            self.start_dp
        } else if value == 1. {
            self.end_dp
        } else {
            let extent = self.extent_dp() as f32;
            let raw = (value * extent).clamp(0., extent);
            self.start_dp + raw.floor() as i32
        }
    }

    fn snapped_center_dp(self, value: f32, stroke_dp: i32, clamp_to_cell: bool) -> f32 {
        if value == 0. {
            return self.start_dp as f32;
        }
        if value == 1. {
            return self.end_dp as f32;
        }
        let extent = self.extent_dp() as f32;
        let raw = if clamp_to_cell {
            (value * extent).clamp(0., extent)
        } else {
            value * extent
        };
        let center = if stroke_dp > 0 {
            let min_rel = raw.floor() as i32 - stroke_dp / 2;
            (self.start_dp + min_rel) as f32 + stroke_dp as f32 / 2.
        } else {
            (self.start_dp + raw.floor() as i32) as f32
        };
        if clamp_to_cell {
            center.clamp(self.start_dp as f32, self.end_dp as f32)
        } else {
            center
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AxisDirection {
    Horizontal,
    Vertical,
}

#[allow(clippy::too_many_arguments)]
fn paint_path(
    data: &'static str,
    dynamic: Option<(&'static str, &'static str)>,
    draw: Draw,
    stroke_width: f32,
    area: CellRectDp,
    cell_width_dp: i32,
    left_padding_dp: f32,
    right_padding_dp: f32,
    snap_coordinates: bool,
    color: Hsla,
    scale_factor: f32,
    window: &mut Window,
) {
    let stroke_dp = if draw == Draw::Stroke {
        snapped_stroke_device_pixels(stroke_width, scale_factor)
    } else {
        0
    };
    let transform = PathTransform {
        area,
        left_padding_dp,
        right_padding_dp,
        snap_coordinates,
        clamp_snapped: dynamic.is_some(),
        stroke_dp,
        scale_factor,
    };
    if draw == Draw::Stroke
        && for_each_axis_aligned_stroke_quad(
            data,
            dynamic,
            area,
            cell_width_dp,
            transform,
            stroke_dp,
            |bounds| window.paint_quad(fill(bounds, color)),
        )
    {
        return;
    }
    let builder_stroke_width = if snap_coordinates && stroke_dp > 0 {
        stroke_dp as f32 / scale_factor
    } else {
        stroke_width
    };
    let mut builder = match draw {
        Draw::Fill => PathBuilder::fill(),
        Draw::Stroke => PathBuilder::stroke(px(builder_stroke_width)),
    };
    let mut state = PathState::default();
    for_each_resolved_token(data, dynamic, area, cell_width_dp, |command, values| {
        emit_command(&mut builder, &mut state, command, values, transform);
    });
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn for_each_resolved_token(
    data: &'static str,
    dynamic: Option<(&'static str, &'static str)>,
    area: CellRectDp,
    cell_width_dp: i32,
    mut callback: impl FnMut(u8, &[f32]),
) {
    let mut base_tokens = data.split_ascii_whitespace();
    let mut x_tokens = dynamic.map(|(x, _)| x.split_ascii_whitespace());
    let mut y_tokens = dynamic.map(|(_, y)| y.split_ascii_whitespace());
    let xp = 0.15;
    let yp = if area.height() == 0 {
        0.
    } else {
        0.15 * cell_width_dp as f32 / area.height() as f32
    };

    for token in &mut base_tokens {
        let mut values = [0.; 7];
        let (command, count) = parse_token(token, &mut values);
        if let (Some(x_tokens), Some(y_tokens)) = (&mut x_tokens, &mut y_tokens) {
            let x_token = x_tokens.next().expect("xterm dynamic path shape drift");
            let y_token = y_tokens.next().expect("xterm dynamic path shape drift");
            let mut x_values = [0.; 7];
            let mut y_values = [0.; 7];
            let (x_command, x_count) = parse_token(x_token, &mut x_values);
            let (y_command, y_count) = parse_token(y_token, &mut y_values);
            debug_assert_eq!((command, count), (x_command, x_count));
            debug_assert_eq!((command, count), (y_command, y_count));
            for index in 0..count {
                let base = values[index];
                values[index] =
                    base + xp * (x_values[index] - base) + yp * (y_values[index] - base);
            }
        }
        callback(command, &values[..count]);
    }
    debug_assert!(x_tokens
        .as_mut()
        .is_none_or(|tokens| tokens.next().is_none()));
    debug_assert!(y_tokens
        .as_mut()
        .is_none_or(|tokens| tokens.next().is_none()));
}

fn for_each_axis_aligned_stroke_quad(
    data: &'static str,
    dynamic: Option<(&'static str, &'static str)>,
    area: CellRectDp,
    cell_width_dp: i32,
    transform: PathTransform,
    stroke_dp: i32,
    mut emit: impl FnMut(Bounds<Pixels>),
) -> bool {
    let mut current = (0.0_f32, 0.0_f32);
    let mut valid = true;
    for_each_resolved_token(
        data,
        dynamic,
        area,
        cell_width_dp,
        |command, values| match command {
            b'M' => current = (values[0], values[1]),
            b'L' => {
                let to = (values[0], values[1]);
                valid &= current.0 == to.0 || current.1 == to.1;
                current = to;
            }
            b'H' => current.0 = values[0],
            b'V' => current.1 = values[0],
            _ => valid = false,
        },
    );
    if !valid {
        return false;
    }
    if stroke_dp <= 0 {
        return true;
    }

    let x_axis = transform.x_axis();
    let y_axis = transform.y_axis();
    current = (0.0_f32, 0.0_f32);
    let mut last_direction: Option<AxisDirection> = None;
    for_each_resolved_token(
        data,
        dynamic,
        area,
        cell_width_dp,
        |command, values| match command {
            b'M' => {
                current = (values[0], values[1]);
                last_direction = None;
            }
            b'L' => {
                let to = (values[0], values[1]);
                emit_axis_step(
                    &mut current,
                    to,
                    &mut last_direction,
                    x_axis,
                    y_axis,
                    stroke_dp,
                    transform.scale_factor,
                    &mut emit,
                );
            }
            b'H' => {
                let to = (values[0], current.1);
                emit_axis_step(
                    &mut current,
                    to,
                    &mut last_direction,
                    x_axis,
                    y_axis,
                    stroke_dp,
                    transform.scale_factor,
                    &mut emit,
                );
            }
            b'V' => {
                let to = (current.0, values[0]);
                emit_axis_step(
                    &mut current,
                    to,
                    &mut last_direction,
                    x_axis,
                    y_axis,
                    stroke_dp,
                    transform.scale_factor,
                    &mut emit,
                );
            }
            _ => unreachable!(),
        },
    );
    true
}

#[allow(clippy::too_many_arguments)]
fn emit_axis_step(
    current: &mut (f32, f32),
    to: (f32, f32),
    last_direction: &mut Option<AxisDirection>,
    x_axis: AxisBounds,
    y_axis: AxisBounds,
    stroke_dp: i32,
    scale_factor: f32,
    emit: &mut impl FnMut(Bounds<Pixels>),
) {
    if *current == to {
        return;
    }
    let direction = if current.1 == to.1 {
        AxisDirection::Horizontal
    } else {
        AxisDirection::Vertical
    };
    if last_direction.is_some_and(|previous| previous != direction) {
        emit(miter_join_bounds(
            x_axis,
            y_axis,
            *current,
            stroke_dp,
            scale_factor,
        ));
    }
    emit(axis_segment_bounds(
        *current,
        to,
        x_axis,
        y_axis,
        stroke_dp,
        scale_factor,
    ));
    *last_direction = Some(direction);
    *current = to;
}

fn miter_join_bounds(
    x_axis: AxisBounds,
    y_axis: AxisBounds,
    corner: (f32, f32),
    stroke_dp: i32,
    scale_factor: f32,
) -> Bounds<Pixels> {
    let (left_dp, right_dp) = x_axis.stroke_span_dp(corner.0, stroke_dp);
    let (top_dp, bottom_dp) = y_axis.stroke_span_dp(corner.1, stroke_dp);
    bounds_from_device_pixels(left_dp, top_dp, right_dp, bottom_dp, scale_factor)
}

fn axis_segment_bounds(
    from: (f32, f32),
    to: (f32, f32),
    x_axis: AxisBounds,
    y_axis: AxisBounds,
    stroke_dp: i32,
    scale_factor: f32,
) -> Bounds<Pixels> {
    if from.1 == to.1 {
        let start_x = x_axis.endpoint_dp(from.0);
        let end_x = x_axis.endpoint_dp(to.0);
        let (top_dp, bottom_dp) = y_axis.stroke_span_dp(from.1, stroke_dp);
        bounds_from_device_pixels(
            start_x.min(end_x),
            top_dp,
            start_x.max(end_x),
            bottom_dp,
            scale_factor,
        )
    } else {
        let (left_dp, right_dp) = x_axis.stroke_span_dp(from.0, stroke_dp);
        let start_y = y_axis.endpoint_dp(from.1);
        let end_y = y_axis.endpoint_dp(to.1);
        bounds_from_device_pixels(
            left_dp,
            start_y.min(end_y),
            right_dp,
            start_y.max(end_y),
            scale_factor,
        )
    }
}

fn parse_token(token: &str, values: &mut [f32; 7]) -> (u8, usize) {
    let command = token.as_bytes()[0];
    if command == b'Z' {
        return (command, 0);
    }
    let mut count = 0;
    for value in token[1..].split(',') {
        values[count] = value
            .parse()
            .unwrap_or_else(|_| panic!("valid static xterm path number {value:?} in {token:?}"));
        count += 1;
    }
    (command, count)
}

#[derive(Clone, Copy)]
struct PathTransform {
    area: CellRectDp,
    left_padding_dp: f32,
    right_padding_dp: f32,
    snap_coordinates: bool,
    clamp_snapped: bool,
    stroke_dp: i32,
    scale_factor: f32,
}

impl PathTransform {
    fn x_axis(self) -> AxisBounds {
        AxisBounds::new(
            self.area.left + self.left_padding_dp.floor() as i32,
            self.area.right - self.right_padding_dp.floor() as i32,
        )
    }

    fn y_axis(self) -> AxisBounds {
        AxisBounds::new(self.area.top, self.area.bottom)
    }

    fn x(self, value: f32) -> Pixels {
        if self.snap_coordinates {
            return px(self
                .x_axis()
                .snapped_center_dp(value, self.stroke_dp, self.clamp_snapped)
                / self.scale_factor);
        }
        if value == 0. && self.left_padding_dp == 0. {
            return px(self.area.left as f32 / self.scale_factor);
        }
        if value == 1. && self.right_padding_dp == 0. {
            return px(self.area.right as f32 / self.scale_factor);
        }
        let width_dp = self.area.width() as f32 - self.left_padding_dp - self.right_padding_dp;
        px((self.area.left as f32 + self.left_padding_dp + value * width_dp) / self.scale_factor)
    }

    fn y(self, value: f32) -> Pixels {
        if self.snap_coordinates {
            return px(self
                .y_axis()
                .snapped_center_dp(value, self.stroke_dp, self.clamp_snapped)
                / self.scale_factor);
        }
        if value == 0. {
            return px(self.area.top as f32 / self.scale_factor);
        }
        if value == 1. {
            return px(self.area.bottom as f32 / self.scale_factor);
        }
        px((self.area.top as f32 + value * self.area.height() as f32) / self.scale_factor)
    }
}

#[derive(Clone, Copy)]
struct PathState {
    current: Point<Pixels>,
    quadratic_control: Point<Pixels>,
    last_command: u8,
}

impl Default for PathState {
    fn default() -> Self {
        Self {
            current: point(px(0.), px(0.)),
            quadratic_control: point(px(0.), px(0.)),
            last_command: 0,
        }
    }
}

fn emit_command(
    builder: &mut PathBuilder,
    state: &mut PathState,
    command: u8,
    values: &[f32],
    transform: PathTransform,
) {
    let xy = |x: f32, y: f32| point(transform.x(x), transform.y(y));
    match command {
        b'M' => {
            let to = xy(values[0], values[1]);
            builder.move_to(to);
            state.current = to;
        }
        b'L' => {
            let to = xy(values[0], values[1]);
            builder.line_to(to);
            state.current = to;
        }
        b'H' => {
            let to = point(transform.x(values[0]), state.current.y);
            builder.line_to(to);
            state.current = to;
        }
        b'V' => {
            let to = point(state.current.x, transform.y(values[0]));
            builder.line_to(to);
            state.current = to;
        }
        b'Q' => {
            let control = xy(values[0], values[1]);
            let to = xy(values[2], values[3]);
            builder.curve_to(to, control);
            state.current = to;
            state.quadratic_control = control;
        }
        b'T' => {
            let control = if matches!(state.last_command, b'Q' | b'T') {
                point(
                    state.current.x * 2. - state.quadratic_control.x,
                    state.current.y * 2. - state.quadratic_control.y,
                )
            } else {
                state.current
            };
            let to = xy(values[0], values[1]);
            builder.curve_to(to, control);
            state.current = to;
            state.quadratic_control = control;
        }
        b'C' => {
            let control_a = xy(values[0], values[1]);
            let control_b = xy(values[2], values[3]);
            let to = xy(values[4], values[5]);
            builder.cubic_bezier_to(to, control_a, control_b);
            state.current = to;
        }
        b'A' => {
            let to = xy(values[5], values[6]);
            builder.arc_to(
                point(
                    px(values[0] * transform.area.width() as f32 / transform.scale_factor),
                    px(values[1] * transform.area.height() as f32 / transform.scale_factor),
                ),
                px(values[2]),
                values[3] != 0.,
                values[4] != 0.,
                to,
            );
            state.current = to;
        }
        b'Z' => builder.close(),
        _ => panic!("unsupported static xterm path command {command}"),
    }
    state.last_command = command;
}

#[cfg(test)]
mod tests {
    use super::super::grid::{round_half_toward_zero, DeviceGrid};
    use super::*;

    fn test_bounds(left: f32, top: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(left), px(top)), size(px(width), px(height)))
    }

    fn test_cell_dp(
        terminal_bounds: Bounds<Pixels>,
        cell_width: f32,
        line_height: f32,
        row: usize,
        col: usize,
        scale_factor: f32,
    ) -> CellRectDp {
        let grid = DeviceGrid::from_bounds(
            terminal_bounds,
            cell_width,
            line_height,
            scale_factor,
            80,
            60,
        );
        grid.cell_rect_dp(row, col)
    }

    #[test]
    fn coverage_matches_installed_xterm_table() {
        assert_eq!(data::TABLE_GLYPH_COUNT, 522);
        assert_eq!(data::TABLE_CODEPOINTS.len(), data::TABLE_GLYPH_COUNT);
        assert!(data::TABLE_CODEPOINTS
            .iter()
            .copied()
            .all(|character| glyph(character).is_some()));
        assert!((0x2500..=0x259f).all(|cp| glyph(char::from_u32(cp).unwrap()).is_some()));
        assert!((0x2800..=0x28ff).all(|cp| glyph(char::from_u32(cp).unwrap()).is_some()));
        assert!(glyph('\u{e0a4}').is_none());
        assert!(glyph('\u{1fb93}').is_none());
        assert!(glyph('A').is_none());
    }

    #[test]
    fn mapping_preserves_weights_curves_blocks_and_shades() {
        assert!(matches!(
            glyph('─'),
            Some(Glyph::Parts(&[Part::Path {
                draw: Draw::Stroke,
                stroke_width: 1.,
                ..
            }]))
        ));
        assert!(matches!(
            glyph('━'),
            Some(Glyph::Parts(&[Part::Path {
                draw: Draw::Stroke,
                stroke_width: 3.,
                ..
            }]))
        ));
        assert!(matches!(
            glyph('╭'),
            Some(Glyph::Parts(&[Part::DynamicPath { .. }]))
        ));
        assert!(matches!(
            glyph('═'),
            Some(Glyph::Parts(&[Part::DynamicPath {
                draw: Draw::Stroke,
                stroke_width: 1.,
                ..
            }]))
        ));
        assert!(matches!(
            glyph('╔'),
            Some(Glyph::Parts(&[Part::DynamicPath { .. }]))
        ));
        assert!(matches!(
            glyph('█'),
            Some(Glyph::Parts(&[Part::Octants(&[Octant {
                x: 0,
                y: 0,
                width: 8,
                height: 8
            }])]))
        ));
        assert!(matches!(
            glyph('░'),
            Some(Glyph::Parts(&[Part::Pattern { alpha: 0.25, .. }]))
        ));
        assert_eq!(resolved_stroke_width(Draw::Stroke, 1., px(14.)), 1.);
        assert_eq!(resolved_stroke_width(Draw::Stroke, 3., px(14.)), 3.);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct DeviceRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    impl DeviceRect {
        fn width(self) -> i32 {
            self.right - self.left
        }

        fn height(self) -> i32 {
            self.bottom - self.top
        }
    }

    /// Mirrors GPUI's `round_half_toward_zero` / `Window::snap_bounds` so tests
    /// assert the exact physical device pixels painted for every quad.
    fn gpui_round_half_toward_zero(value: f32) -> f32 {
        round_half_toward_zero(value)
    }

    fn gpui_snap_bounds(bounds: Bounds<Pixels>, scale_factor: f32) -> DeviceRect {
        let left = gpui_round_half_toward_zero(f32::from(bounds.left()) * scale_factor);
        let top = gpui_round_half_toward_zero(f32::from(bounds.top()) * scale_factor);
        let right = gpui_round_half_toward_zero(f32::from(bounds.right()) * scale_factor).max(left);
        let bottom =
            gpui_round_half_toward_zero(f32::from(bounds.bottom()) * scale_factor).max(top);
        DeviceRect {
            left: left as i32,
            top: top as i32,
            right: right as i32,
            bottom: bottom as i32,
        }
    }

    fn collect_axis_quads(
        character: char,
        cell_area: CellRectDp,
        font_size: f32,
        scale_factor: f32,
    ) -> Vec<DeviceRect> {
        let Some(Glyph::Parts(parts)) = glyph(character) else {
            panic!("missing procedural glyph U+{:04X}", character as u32);
        };
        let cell_width_dp = cell_area.width();
        let mut quads = Vec::new();
        for part in parts {
            match *part {
                Part::Path {
                    data,
                    draw,
                    stroke_width,
                    scale,
                    left_padding,
                    right_padding,
                    snap,
                } => {
                    assert_eq!(draw, Draw::Stroke);
                    let area = scale_area(cell_area, scale, font_size, scale_factor);
                    let width = resolved_stroke_width(draw, stroke_width, px(font_size));
                    let stroke_dp = snapped_stroke_device_pixels(width, scale_factor);
                    let padding_unit_dp = (font_size / 24.) * scale_factor;
                    let transform = PathTransform {
                        area,
                        left_padding_dp: left_padding * padding_unit_dp,
                        right_padding_dp: right_padding * padding_unit_dp,
                        snap_coordinates: snap,
                        clamp_snapped: false,
                        stroke_dp,
                        scale_factor,
                    };
                    assert!(
                        for_each_axis_aligned_stroke_quad(
                            data,
                            None,
                            area,
                            cell_width_dp,
                            transform,
                            stroke_dp,
                            |bounds| quads.push(gpui_snap_bounds(bounds, scale_factor)),
                        ),
                        "expected axis-aligned stroke for U+{:04X}",
                        character as u32
                    );
                }
                Part::DynamicPath {
                    base,
                    x,
                    y,
                    draw,
                    stroke_width,
                    scale,
                } => {
                    assert_eq!(draw, Draw::Stroke);
                    let area = scale_area(cell_area, scale, font_size, scale_factor);
                    let width = resolved_stroke_width(draw, stroke_width, px(font_size));
                    let stroke_dp = snapped_stroke_device_pixels(width, scale_factor);
                    let transform = PathTransform {
                        area,
                        left_padding_dp: 0.,
                        right_padding_dp: 0.,
                        snap_coordinates: true,
                        clamp_snapped: true,
                        stroke_dp,
                        scale_factor,
                    };
                    assert!(
                        for_each_axis_aligned_stroke_quad(
                            base,
                            Some((x, y)),
                            area,
                            cell_width_dp,
                            transform,
                            stroke_dp,
                            |bounds| quads.push(gpui_snap_bounds(bounds, scale_factor)),
                        ),
                        "expected axis-aligned dynamic stroke for U+{:04X}",
                        character as u32
                    );
                }
                other => panic!("unexpected part {other:?} in U+{:04X}", character as u32),
            }
        }
        quads
    }

    #[test]
    fn axis_stroke_miter_fills_the_shared_corner() {
        for (scale_factor, expected_light, expected_heavy) in [
            (1.0_f32, 1, 3),
            (1.25, 1, 4),
            (1.5, 2, 5),
            (1.75, 2, 5),
            (2.0, 2, 6),
        ] {
            let terminal = test_bounds(0.3, 0.2, 400., 300.);
            let cell = test_cell_dp(terminal, 9.73, 21.4, 2, 3, scale_factor);
            let cell_dp = gpui_snap_bounds(cell.to_bounds(scale_factor), scale_factor);
            for (character, expected_thickness) in [
                ('┌', expected_light),
                ('┐', expected_light),
                ('└', expected_light),
                ('┘', expected_light),
                ('┏', expected_heavy),
                ('┓', expected_heavy),
                ('┗', expected_heavy),
                ('┛', expected_heavy),
            ] {
                let quads = collect_axis_quads(character, cell, 14., scale_factor);
                // Vertical segment + miter square + horizontal segment.
                assert_eq!(
                    quads.len(),
                    3,
                    "U+{:04X} at {scale_factor}x",
                    character as u32
                );
                let miter = quads[1];
                assert_eq!(miter.width(), expected_thickness);
                assert_eq!(miter.height(), expected_thickness);
                let vertical = quads
                    .iter()
                    .find(|q| **q != miter && q.width() == expected_thickness)
                    .expect("vertical arm");
                let horizontal = quads
                    .iter()
                    .find(|q| **q != miter && q.height() == expected_thickness)
                    .expect("horizontal arm");
                assert_eq!((vertical.left, vertical.right), (miter.left, miter.right));
                assert_eq!(
                    (horizontal.top, horizontal.bottom),
                    (miter.top, miter.bottom)
                );
                assert!(vertical.top <= miter.bottom && vertical.bottom >= miter.top);
                assert!(horizontal.left <= miter.right && horizontal.right >= miter.left);
                assert!(vertical.top >= cell_dp.top && vertical.bottom <= cell_dp.bottom);
                assert!(horizontal.left >= cell_dp.left && horizontal.right <= cell_dp.right);
            }
        }
    }

    #[test]
    fn box_drawing_tiles_without_gaps_and_keeps_expected_thickness_across_scales() {
        let scales = [
            (1.0_f32, 1, 3),
            (1.25, 1, 4),
            (1.5, 2, 5),
            (1.75, 2, 5),
            (2.0, 2, 6),
        ];
        let geometries = [
            (0.0_f32, 0.0_f32, 9.0_f32, 18.0_f32),
            (0.3, 0.2, 8.4, 18.0),
            (0.3, 0.2, 9.36, 20.0),
            (13.7, 29.4, 9.73, 21.4),
            (0.7, 0.4, 10.08, 22.0),
            (0.1, 0.6, 11.125, 24.75),
        ];

        for (scale_factor, expected_light, expected_heavy) in scales {
            if scale_factor >= 1.5 {
                assert!(expected_light >= 2);
            }
            for (origin_x, origin_y, cell_width, line_height) in geometries {
                let terminal = test_bounds(origin_x, origin_y, 800., 600.);

                // Check 40 consecutive horizontal joins for light, heavy, and double rules.
                for (left_ch, mid_ch, right_ch, expected_thickness) in [
                    ('┌', '─', '┐', expected_light),
                    ('└', '─', '┘', expected_light),
                    ('┏', '━', '┓', expected_heavy),
                    ('┗', '━', '┛', expected_heavy),
                    ('╔', '═', '╗', expected_light),
                    ('╚', '═', '╝', expected_light),
                ] {
                    let mut prev_right_edges: Option<Vec<(i32, i32, i32)>> = None;
                    for col in 0..40 {
                        let ch = match col {
                            0 => left_ch,
                            39 => right_ch,
                            _ => mid_ch,
                        };
                        let cell =
                            test_cell_dp(terminal, cell_width, line_height, 3, col, scale_factor);
                        let cell_dp = gpui_snap_bounds(cell.to_bounds(scale_factor), scale_factor);
                        let quads = collect_axis_quads(ch, cell, 14., scale_factor);

                        let mut left_edges: Vec<(i32, i32, i32)> = quads
                            .iter()
                            .filter(|q| q.left == cell_dp.left && q.width() > 0)
                            .map(|q| (q.left, q.top, q.bottom))
                            .collect();
                        left_edges.sort();

                        let mut right_edges: Vec<(i32, i32, i32)> = quads
                            .iter()
                            .filter(|q| q.right == cell_dp.right && q.width() > 0)
                            .map(|q| (q.right, q.top, q.bottom))
                            .collect();
                        right_edges.sort();

                        if col > 0 {
                            assert!(
                                !left_edges.is_empty(),
                                "{ch} col={col} scale={scale_factor} missed left edge {cell_dp:?}: {quads:?}"
                            );
                            for &(_, top, bottom) in &left_edges {
                                assert_eq!(bottom - top, expected_thickness);
                            }
                            assert_eq!(
                                prev_right_edges.as_ref(),
                                Some(&left_edges),
                                "horizontal seam mismatch before {ch} col={col} scale={scale_factor} geom=({cell_width},{line_height})"
                            );
                        }
                        if col < 39 {
                            assert!(
                                !right_edges.is_empty(),
                                "{ch} col={col} scale={scale_factor} missed right edge {cell_dp:?}: {quads:?}"
                            );
                            for &(_, top, bottom) in &right_edges {
                                assert_eq!(bottom - top, expected_thickness);
                            }
                            if matches!(ch, '═' | '╔' | '╚') {
                                assert_eq!(right_edges.len(), 2);
                                assert!(
                                    right_edges[1].1 > right_edges[0].2,
                                    "double horizontal lines merged at scale={scale_factor}: {right_edges:?}"
                                );
                            }
                        }
                        prev_right_edges = Some(right_edges);
                    }
                }

                // Check 40 consecutive vertical joins for light, heavy, and double rules.
                for (top_ch, mid_ch, bot_ch, expected_thickness) in [
                    ('┌', '│', '└', expected_light),
                    ('┐', '│', '┘', expected_light),
                    ('┏', '┃', '┗', expected_heavy),
                    ('┓', '┃', '┛', expected_heavy),
                    ('╔', '║', '╚', expected_light),
                    ('╗', '║', '╝', expected_light),
                ] {
                    let mut prev_bottom_edges: Option<Vec<(i32, i32, i32)>> = None;
                    for row in 0..40 {
                        let ch = match row {
                            0 => top_ch,
                            39 => bot_ch,
                            _ => mid_ch,
                        };
                        let cell =
                            test_cell_dp(terminal, cell_width, line_height, row, 5, scale_factor);
                        let cell_dp = gpui_snap_bounds(cell.to_bounds(scale_factor), scale_factor);
                        let quads = collect_axis_quads(ch, cell, 14., scale_factor);

                        let mut top_edges: Vec<(i32, i32, i32)> = quads
                            .iter()
                            .filter(|q| q.top == cell_dp.top && q.height() > 0)
                            .map(|q| (q.top, q.left, q.right))
                            .collect();
                        top_edges.sort();

                        let mut bottom_edges: Vec<(i32, i32, i32)> = quads
                            .iter()
                            .filter(|q| q.bottom == cell_dp.bottom && q.height() > 0)
                            .map(|q| (q.bottom, q.left, q.right))
                            .collect();
                        bottom_edges.sort();

                        if row > 0 {
                            assert!(
                                !top_edges.is_empty(),
                                "{ch} row={row} scale={scale_factor} missed top edge {cell_dp:?}: {quads:?}"
                            );
                            for &(_, left, right) in &top_edges {
                                assert_eq!(right - left, expected_thickness);
                            }
                            assert_eq!(
                                prev_bottom_edges.as_ref(),
                                Some(&top_edges),
                                "vertical seam mismatch before {ch} row={row} scale={scale_factor} geom=({cell_width},{line_height})"
                            );
                        }
                        if row < 39 {
                            assert!(
                                !bottom_edges.is_empty(),
                                "{ch} row={row} scale={scale_factor} missed bottom edge {cell_dp:?}: {quads:?}"
                            );
                            for &(_, left, right) in &bottom_edges {
                                assert_eq!(right - left, expected_thickness);
                            }
                            if matches!(ch, '║' | '╔' | '╗') {
                                assert_eq!(bottom_edges.len(), 2);
                                assert!(
                                    bottom_edges[1].1 > bottom_edges[0].2,
                                    "double vertical lines merged at scale={scale_factor}: {bottom_edges:?}"
                                );
                            }
                        }
                        prev_bottom_edges = Some(bottom_edges);
                    }
                }
            }
        }
    }

    #[test]
    fn mixed_weight_half_lines_meet_without_center_gaps() {
        for scale_factor in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
            let terminal = test_bounds(0.3, 0.2, 400., 300.);
            for col in 0..10 {
                let cell = test_cell_dp(terminal, 9.73, 21.4, 2, col, scale_factor);
                let cell_dp = gpui_snap_bounds(cell.to_bounds(scale_factor), scale_factor);
                for ch in ['╼', '╾'] {
                    let mut quads = collect_axis_quads(ch, cell, 14., scale_factor);
                    assert_eq!(quads.len(), 2);
                    quads.sort_by_key(|q| q.left);
                    assert_eq!(quads[0].left, cell_dp.left);
                    assert_eq!(quads[1].right, cell_dp.right);
                    assert_eq!(
                        quads[0].right, quads[1].left,
                        "{ch} split at scale={scale_factor} col={col}: {quads:?}"
                    );
                }
                for ch in ['╽', '╿'] {
                    let mut quads = collect_axis_quads(ch, cell, 14., scale_factor);
                    assert_eq!(quads.len(), 2);
                    quads.sort_by_key(|q| q.top);
                    assert_eq!(quads[0].top, cell_dp.top);
                    assert_eq!(quads[1].bottom, cell_dp.bottom);
                    assert_eq!(
                        quads[0].bottom, quads[1].top,
                        "{ch} split at scale={scale_factor} col={col}: {quads:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn rounded_corners_match_adjacent_straight_strokes_at_every_scale() {
        for scale_factor in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
            let terminal = test_bounds(0.3, 0.2, 400., 300.);
            let cell = test_cell_dp(terminal, 9.73, 21.4, 2, 3, scale_factor);
            let right_cell = test_cell_dp(terminal, 9.73, 21.4, 2, 4, scale_factor);
            let below_cell = test_cell_dp(terminal, 9.73, 21.4, 3, 3, scale_factor);

            let right_rule = collect_axis_quads('─', right_cell, 14., scale_factor)[0];
            let below_rule = collect_axis_quads('│', below_cell, 14., scale_factor)[0];

            let Some(Glyph::Parts(
                &[Part::DynamicPath {
                    base,
                    x,
                    y,
                    draw,
                    stroke_width,
                    scale,
                }],
            )) = glyph('╭')
            else {
                panic!("missing rounded corner glyph");
            };
            let area = scale_area(cell, scale, 14., scale_factor);
            let width = resolved_stroke_width(draw, stroke_width, px(14.));
            let stroke_dp = snapped_stroke_device_pixels(width, scale_factor);
            let transform = PathTransform {
                area,
                left_padding_dp: 0.,
                right_padding_dp: 0.,
                snap_coordinates: true,
                clamp_snapped: true,
                stroke_dp,
                scale_factor,
            };

            let mut points = Vec::new();
            for_each_resolved_token(base, Some((x, y)), area, cell.width(), |command, values| {
                match command {
                    b'M' | b'L' => points.push((
                        f32::from(transform.x(values[0])) * scale_factor,
                        f32::from(transform.y(values[1])) * scale_factor,
                    )),
                    b'C' => points.push((
                        f32::from(transform.x(values[4])) * scale_factor,
                        f32::from(transform.y(values[5])) * scale_factor,
                    )),
                    _ => {}
                }
            });

            let start = *points.first().unwrap();
            let end = *points.last().unwrap();
            let half = stroke_dp as f32 / 2.;
            // Vertical tail at bottom edge matches `│` below pixel-for-pixel.
            assert!((start.1 - below_rule.top as f32).abs() < 1e-3);
            assert!(((start.0 - half) - below_rule.left as f32).abs() < 1e-3);
            assert!(((start.0 + half) - below_rule.right as f32).abs() < 1e-3);
            // Horizontal tail at right edge matches `─` to the right pixel-for-pixel.
            assert!((end.0 - right_rule.left as f32).abs() < 1e-3);
            assert!(((end.1 - half) - right_rule.top as f32).abs() < 1e-3);
            assert!(((end.1 + half) - right_rule.bottom as f32).abs() < 1e-3);
        }
    }

    #[test]
    fn canonical_1x_and_2x_retina_parity() {
        let terminal = test_bounds(10., 20., 400., 300.);
        for (scale_factor, h_light, h_heavy, v_light, v_heavy) in [
            (
                1.0_f32,
                DeviceRect {
                    left: 10,
                    top: 29,
                    right: 19,
                    bottom: 30,
                },
                DeviceRect {
                    left: 10,
                    top: 28,
                    right: 19,
                    bottom: 31,
                },
                DeviceRect {
                    left: 14,
                    top: 20,
                    right: 15,
                    bottom: 38,
                },
                DeviceRect {
                    left: 13,
                    top: 20,
                    right: 16,
                    bottom: 38,
                },
            ),
            (
                2.0_f32,
                DeviceRect {
                    left: 20,
                    top: 57,
                    right: 38,
                    bottom: 59,
                },
                DeviceRect {
                    left: 20,
                    top: 55,
                    right: 38,
                    bottom: 61,
                },
                DeviceRect {
                    left: 28,
                    top: 40,
                    right: 30,
                    bottom: 76,
                },
                DeviceRect {
                    left: 26,
                    top: 40,
                    right: 32,
                    bottom: 76,
                },
            ),
        ] {
            let cell = test_cell_dp(terminal, 9., 18., 0, 0, scale_factor);
            assert_eq!(collect_axis_quads('─', cell, 14., scale_factor), [h_light]);
            assert_eq!(collect_axis_quads('━', cell, 14., scale_factor), [h_heavy]);
            assert_eq!(collect_axis_quads('│', cell, 14., scale_factor), [v_light]);
            assert_eq!(collect_axis_quads('┃', cell, 14., scale_factor), [v_heavy]);
        }

        // Preserve 1.0x dashed-stroke placement and lengths (U+2504/U+2505 triple dash on a 9px cell).
        let cell_1x = test_cell_dp(test_bounds(0., 0., 400., 300.), 9., 18., 0, 0, 1.);
        assert_eq!(
            collect_axis_quads('\u{2504}', cell_1x, 14., 1.),
            [
                DeviceRect {
                    left: 0,
                    top: 9,
                    right: 2,
                    bottom: 10,
                },
                DeviceRect {
                    left: 3,
                    top: 9,
                    right: 5,
                    bottom: 10,
                },
                DeviceRect {
                    left: 6,
                    top: 9,
                    right: 8,
                    bottom: 10,
                },
            ]
        );
        assert_eq!(
            collect_axis_quads('\u{2505}', cell_1x, 14., 1.),
            [
                DeviceRect {
                    left: 0,
                    top: 8,
                    right: 2,
                    bottom: 11,
                },
                DeviceRect {
                    left: 3,
                    top: 8,
                    right: 5,
                    bottom: 11,
                },
                DeviceRect {
                    left: 6,
                    top: 8,
                    right: 8,
                    bottom: 11,
                },
            ]
        );

        // Preserve 2.0x placement on odd physical device extents (e.g. 19x43 dp from 9.5x21.5).
        let odd_2x = test_cell_dp(test_bounds(0., 0., 400., 300.), 9.5, 21.5, 0, 0, 2.);
        assert_eq!(
            gpui_snap_bounds(odd_2x.to_bounds(2.), 2.),
            DeviceRect {
                left: 0,
                top: 0,
                right: 19,
                bottom: 43,
            }
        );
        assert_eq!(
            collect_axis_quads('─', odd_2x, 14., 2.),
            [DeviceRect {
                left: 0,
                top: 20,
                right: 19,
                bottom: 22,
            }]
        );
        assert_eq!(
            collect_axis_quads('━', odd_2x, 14., 2.),
            [DeviceRect {
                left: 0,
                top: 18,
                right: 19,
                bottom: 24,
            }]
        );
        assert_eq!(
            collect_axis_quads('│', odd_2x, 14., 2.),
            [DeviceRect {
                left: 8,
                top: 0,
                right: 10,
                bottom: 43,
            }]
        );
        assert_eq!(
            collect_axis_quads('┃', odd_2x, 14., 2.),
            [DeviceRect {
                left: 6,
                top: 0,
                right: 12,
                bottom: 43,
            }]
        );

        // Sweep dashed, solid, corner, and mixed-weight glyphs across 1.0x and 2.0x
        // fractional geometries against the pre-fix half-pixel raster placement.
        let legacy_axis = |origin_dp: f32, extent_dp: f32, value: f32| -> f32 {
            if value == 0. {
                origin_dp
            } else if value == 1. {
                origin_dp + extent_dp
            } else {
                let d = value * extent_dp;
                origin_dp + ((d + 0.5).round() - 0.5).clamp(0., extent_dp)
            }
        };
        for scale_factor in [1.0_f32, 2.0] {
            for (cell_width, line_height) in [(9.0_f32, 18.0_f32), (9.5, 21.5), (9.73, 21.4)] {
                let term = test_bounds(10.3, 20.2, 400., 300.);
                for (row, col) in [(0, 0), (2, 3), (5, 7)] {
                    let cell = test_cell_dp(term, cell_width, line_height, row, col, scale_factor);
                    let cell_dp = gpui_snap_bounds(cell.to_bounds(scale_factor), scale_factor);
                    let w_dp = cell_dp.width() as f32;
                    let h_dp = cell_dp.height() as f32;
                    for ch in [
                        '─', '━', '│', '┃', '┄', '┅', '┆', '┇', '┈', '┉', '╌', '╍', '╎', '╏', '┌',
                        '┏', '┐', '└', '┘', '╼', '╾', '╽', '╿',
                    ] {
                        let actual = collect_axis_quads(ch, cell, 14., scale_factor);
                        let Some(Glyph::Parts(parts)) = glyph(ch) else {
                            unreachable!();
                        };
                        let mut expected = Vec::new();
                        for part in parts {
                            let Part::Path {
                                data, stroke_width, ..
                            } = *part
                            else {
                                unreachable!();
                            };
                            let half_dp = stroke_width * scale_factor / 2.;
                            let mut cur = (0.0_f32, 0.0_f32);
                            let mut has_prev = false;
                            for_each_resolved_token(data, None, cell, cell.width(), |cmd, vals| {
                                let next = match cmd {
                                    b'M' => {
                                        cur = (
                                            legacy_axis(cell_dp.left as f32, w_dp, vals[0]),
                                            legacy_axis(cell_dp.top as f32, h_dp, vals[1]),
                                        );
                                        has_prev = false;
                                        return;
                                    }
                                    b'L' => (
                                        legacy_axis(cell_dp.left as f32, w_dp, vals[0]),
                                        legacy_axis(cell_dp.top as f32, h_dp, vals[1]),
                                    ),
                                    _ => unreachable!(),
                                };
                                let snap_dp = |l: f32, t: f32, r: f32, b: f32| DeviceRect {
                                    left: gpui_round_half_toward_zero(l) as i32,
                                    top: gpui_round_half_toward_zero(t) as i32,
                                    right: gpui_round_half_toward_zero(r) as i32,
                                    bottom: gpui_round_half_toward_zero(b) as i32,
                                };
                                if has_prev {
                                    expected.push(snap_dp(
                                        cur.0 - half_dp,
                                        cur.1 - half_dp,
                                        cur.0 + half_dp,
                                        cur.1 + half_dp,
                                    ));
                                }
                                if cur.1 == next.1 {
                                    expected.push(snap_dp(
                                        cur.0.min(next.0),
                                        cur.1 - half_dp,
                                        cur.0.max(next.0),
                                        cur.1 + half_dp,
                                    ));
                                } else {
                                    expected.push(snap_dp(
                                        cur.0 - half_dp,
                                        cur.1.min(next.1),
                                        cur.0 + half_dp,
                                        cur.1.max(next.1),
                                    ));
                                }
                                has_prev = cur != next;
                                cur = next;
                            });
                        }
                        assert_eq!(
                            actual,
                            expected,
                            "1x/2x parity drift for U+{:04X} at {scale_factor}x geom=({cell_width},{line_height}) cell={cell_dp:?}",
                            ch as u32
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn full_blocks_and_floor_anchored_octants_tile_at_every_scale_and_zoom() {
        for scale_factor in [1., 1.25, 1.5, 1.75, 2.] {
            for (cell_width, line_height) in [(8.4, 18.), (9.73, 21.4), (11.125, 24.75)] {
                let terminal = test_bounds(0.3, 0.2, 400., 300.);
                let first = test_cell_dp(terminal, cell_width, line_height, 2, 3, scale_factor);
                let right = test_cell_dp(terminal, cell_width, line_height, 2, 4, scale_factor);
                let below = test_cell_dp(terminal, cell_width, line_height, 3, 3, scale_factor);
                let full = Octant::new(0, 0, 8, 8);
                let first_fill = octant_bounds(first, full);
                let right_fill = octant_bounds(right, full);
                let below_fill = octant_bounds(below, full);
                assert_eq!(first_fill, first);
                assert_eq!(first_fill.right, right_fill.left);
                assert_eq!(first_fill.bottom, below_fill.top);

                // Floor-anchored sub-octants split cleanly without gaps or overlaps.
                let left_half = octant_bounds(first, Octant::new(0, 0, 4, 8));
                let right_half = octant_bounds(first, Octant::new(4, 0, 4, 8));
                assert_eq!(left_half.left, first.left);
                assert_eq!(left_half.right, first.left + (first.width() * 4) / 8);
                assert_eq!(left_half.right, right_half.left);
                assert_eq!(right_half.right, first.right);

                let top_quarter = octant_bounds(first, Octant::new(0, 0, 8, 2));
                let bot_three_quarters = octant_bounds(first, Octant::new(0, 2, 8, 6));
                assert_eq!(top_quarter.top, first.top);
                assert_eq!(top_quarter.bottom, first.top + (first.height() * 2) / 8);
                assert_eq!(top_quarter.bottom, bot_three_quarters.top);
                assert_eq!(bot_three_quarters.bottom, first.bottom);
            }
        }
    }

    #[test]
    fn procedural_cells_match_background_quads_on_even_and_odd_rows() {
        for scale_factor in [1.25_f32, 1.5, 1.75, 2.0] {
            for (origin_x, origin_y, font_size) in [
                (0.0_f32, 40.0_f32, 13.0_f32),
                (13.25, 40.5, 13.0 * 1.25),
                (29.75, 17.25, 15.0 * 1.2),
            ] {
                let bounds = test_bounds(origin_x, origin_y, 800., 600.);
                let em = font_size * 0.6;
                let lh = font_size * 1.4;
                let grid = DeviceGrid::from_bounds(bounds, em, lh, scale_factor, 80, 24);
                for row in 0..8 {
                    for col in 0..8 {
                        let cell_rect = grid.cell_rect_dp(row, col);
                        let bg_dp = gpui_snap_bounds(grid.cell_bounds(row, col, 1), scale_factor);
                        let full_block = octant_bounds(cell_rect, Octant::new(0, 0, 8, 8))
                            .to_bounds(scale_factor);
                        let block_dp = gpui_snap_bounds(full_block, scale_factor);
                        assert_eq!(
                            block_dp, bg_dp,
                            "procedural full-block diverged from background on row={row} col={col} scale={scale_factor}"
                        );
                        let proc_cell = ProceduralCell::new(
                            '█',
                            cell_rect,
                            scale_factor,
                            gpui::white(),
                            gpui::black(),
                            px(font_size),
                        )
                        .expect("full block is procedural");
                        assert_eq!(
                            gpui_snap_bounds(proc_cell.bounds, scale_factor),
                            bg_dp,
                            "procedural mask diverged from background on row={row} col={col} scale={scale_factor}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn powerline_fills_join_their_cell_edges_at_every_scale() {
        for scale_factor in [1., 1.25, 1.5, 1.75, 2.] {
            let cell = test_cell_dp(
                test_bounds(0.3, 0.2, 400., 300.),
                9.73,
                21.4,
                2,
                3,
                scale_factor,
            );
            let cell_bounds = cell.to_bounds(scale_factor);
            let expected_top = px(cell.top as f32 / scale_factor);
            let expected_bottom = px(cell.bottom as f32 / scale_factor);
            assert_eq!(cell_bounds.top(), expected_top);
            assert_eq!(cell_bounds.bottom(), expected_bottom);
            for (character, expected_x_dp) in [('\u{e0b0}', cell.left), ('\u{e0b2}', cell.right)] {
                let expected_x = px(expected_x_dp as f32 / scale_factor);
                let Some(Glyph::Parts(parts)) = glyph(character) else {
                    panic!("powerline separator missing");
                };
                let Part::Path {
                    data,
                    left_padding,
                    right_padding,
                    ..
                } = parts[0]
                else {
                    panic!("powerline separator is not a path");
                };
                let padding_unit_dp = (14. / 24.) * scale_factor;
                let transform = PathTransform {
                    area: cell,
                    left_padding_dp: left_padding * padding_unit_dp,
                    right_padding_dp: right_padding * padding_unit_dp,
                    snap_coordinates: false,
                    clamp_snapped: false,
                    stroke_dp: 0,
                    scale_factor,
                };
                let mut edge_points = Vec::new();
                for_each_resolved_token(data, None, cell, cell.width(), |command, values| {
                    if matches!(command, b'M' | b'L') {
                        let point = (transform.x(values[0]), transform.y(values[1]));
                        if point.0 == expected_x {
                            edge_points.push(point);
                        }
                    }
                });
                assert!(
                    edge_points.contains(&(expected_x, expected_top)),
                    "missing top join for U+{:04X} at {scale_factor}x: {edge_points:?}",
                    character as u32
                );
                assert!(
                    edge_points.contains(&(expected_x, expected_bottom)),
                    "missing bottom join for U+{:04X} at {scale_factor}x: {edge_points:?}",
                    character as u32
                );
            }
        }
    }

    #[test]
    fn braille_uses_xterm_bit_order() {
        assert!(matches!(
            glyph('\u{2801}'),
            Some(Glyph::Braille(0b0000_0001))
        ));
        assert!(matches!(
            glyph('\u{28ff}'),
            Some(Glyph::Braille(0b1111_1111))
        ));
    }

    #[test]
    fn every_static_path_is_parseable_with_supported_arities() {
        let assert_parseable =
            |character: char, data: &'static str, dynamic: Option<(&'static str, &'static str)>| {
                let mut command_count = 0;
                for_each_resolved_token(
                    data,
                    dynamic,
                    CellRectDp::new(0, 0, 9, 18),
                    9,
                    |command, values| {
                        let expected = match command {
                            b'M' | b'L' | b'T' => 2,
                            b'H' | b'V' => 1,
                            b'Q' => 4,
                            b'C' => 6,
                            b'A' => 7,
                            b'Z' => 0,
                            _ => panic!(
                                "unsupported command in U+{:04X}: {}",
                                character as u32, command as char
                            ),
                        };
                        assert_eq!(
                            values.len(),
                            expected,
                            "wrong arity in U+{:04X} command {}",
                            character as u32,
                            command as char
                        );
                        command_count += 1;
                    },
                );
                assert!(
                    command_count > 0,
                    "empty path in U+{:04X}",
                    character as u32
                );
            };

        for character in data::TABLE_CODEPOINTS {
            let Some(Glyph::Parts(parts)) = glyph(character) else {
                unreachable!();
            };
            for part in parts {
                match part {
                    Part::Path { data, .. } | Part::NegativePath { data, .. } => {
                        assert_parseable(character, data, None)
                    }
                    Part::DynamicPath { base, x, y, .. } => {
                        assert_parseable(character, base, Some((x, y)))
                    }
                    Part::Pattern { clip, .. } if !clip.is_empty() => {
                        assert_parseable(character, clip, None)
                    }
                    Part::Octants(_) | Part::Pattern { .. } => {}
                }
            }
        }
    }
}
