//! Bounded static Kitty graphics extraction, validation, PNG encoding and
//! safe canonical command synthesis for remote desktop terminals (#1918).

use std::fmt::Write as _;
use std::io::{Cursor, Read as _};

use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine as _,
};
use flate2::read::ZlibDecoder;
use runner_core::companion::{
    TerminalGraphicsDelete, TerminalImagePlacement, TerminalScreen,
    REMOTE_GRAPHICS_MAX_DECODED_IMAGE_BYTES, REMOTE_GRAPHICS_MAX_DIMENSION,
    REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES,
};
use runner_core::protocol::terminal::{
    RawStaticCompression, RawStaticGraphicsFrame, RawStaticGraphicsOp, RawStaticImageFormat,
    SharedBytes, StaticGraphicsFrame, StaticGraphicsOp,
};

use super::routing::{Action, KvTable, ParsedHeader};

/// Maximum compressed `o=z` input bytes buffered before bounded inflation.
const MAX_ZLIB_INPUT_BYTES: usize = 4 * 1024 * 1024;

fn screen_from_index(screen: usize) -> TerminalScreen {
    if screen == 0 {
        TerminalScreen::Primary
    } else {
        TerminalScreen::Alternate
    }
}

fn valid_dimensions(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= REMOTE_GRAPHICS_MAX_DIMENSION
        && height <= REMOTE_GRAPHICS_MAX_DIMENSION
        && u64::from(width)
            .saturating_mul(u64::from(height))
            .saturating_mul(4)
            <= REMOTE_GRAPHICS_MAX_DECODED_IMAGE_BYTES as u64
}

pub fn valid_delete_selector(selector: &TerminalGraphicsDelete) -> bool {
    match selector {
        TerminalGraphicsDelete::All
        | TerminalGraphicsDelete::AtCursor
        | TerminalGraphicsDelete::AtCell { .. }
        | TerminalGraphicsDelete::AtCellZ { .. }
        | TerminalGraphicsDelete::Column { .. }
        | TerminalGraphicsDelete::Row { .. }
        | TerminalGraphicsDelete::ZIndex { .. } => true,
        TerminalGraphicsDelete::ById { image_id, .. } => *image_id > 0,
        TerminalGraphicsDelete::ByNumber { image_number, .. } => *image_number > 0,
        TerminalGraphicsDelete::IdRange { first, last } => *last > 0 && *first <= *last,
    }
}

fn decode_kitty_base64(payload: &[u8]) -> Option<Vec<u8>> {
    if payload.is_empty() {
        return Some(Vec::new());
    }
    if payload.ends_with(b"=") {
        STANDARD.decode(payload).ok()
    } else {
        STANDARD_NO_PAD.decode(payload).ok()
    }
}

fn parse_placement(kv: &KvTable) -> TerminalImagePlacement {
    TerminalImagePlacement {
        placement_id: kv.get(b'p').unwrap_or(0),
        source_x: kv.get(b'x').unwrap_or(0),
        source_y: kv.get(b'y').unwrap_or(0),
        source_width: kv.get(b'w').unwrap_or(0),
        source_height: kv.get(b'h').unwrap_or(0),
        cell_x_offset: kv.get(b'X').unwrap_or(0),
        cell_y_offset: kv.get(b'Y').unwrap_or(0),
        columns: kv.get(b'c').unwrap_or(0),
        rows: kv.get(b'r').unwrap_or(0),
        z: kv.get(b'z').unwrap_or(0) as i32,
        virtual_placement: kv.get(b'U').unwrap_or(0) != 0,
        parent_id: kv.get(b'P').unwrap_or(0),
        parent_placement_id: kv.get(b'Q').unwrap_or(0),
        horizontal_offset: kv.get(b'H').unwrap_or(0) as i32,
        vertical_offset: kv.get(b'V').unwrap_or(0) as i32,
    }
}

fn parse_delete(kv: &KvTable) -> Option<(TerminalGraphicsDelete, bool)> {
    let what = match kv.get(b'd') {
        Some(v) => u8::try_from(v).ok()?,
        None => b'a',
    };
    let free_data = what.is_ascii_uppercase();
    let selector = match what.to_ascii_lowercase() {
        b'a' => TerminalGraphicsDelete::All,
        b'i' => TerminalGraphicsDelete::ById {
            image_id: kv.get(b'i').unwrap_or(0),
            placement_id: kv.get(b'p').unwrap_or(0),
        },
        b'n' => TerminalGraphicsDelete::ByNumber {
            image_number: kv.get(b'I').unwrap_or(0),
            placement_id: kv.get(b'p').unwrap_or(0),
        },
        b'c' => TerminalGraphicsDelete::AtCursor,
        b'f' => return None,
        b'p' => TerminalGraphicsDelete::AtCell {
            x: kv.get(b'x').unwrap_or(0),
            y: kv.get(b'y').unwrap_or(0),
        },
        b'q' => TerminalGraphicsDelete::AtCellZ {
            x: kv.get(b'x').unwrap_or(0),
            y: kv.get(b'y').unwrap_or(0),
            z: kv.get(b'z').unwrap_or(0) as i32,
        },
        b'r' => {
            let last = kv.get(b'y').unwrap_or(0);
            let first = kv.get(b'x').unwrap_or(0);
            TerminalGraphicsDelete::IdRange {
                first: if first == 0 && last > 0 { 1 } else { first },
                last,
            }
        }
        b'x' => TerminalGraphicsDelete::Column {
            x: kv.get(b'x').unwrap_or(0),
        },
        b'y' => TerminalGraphicsDelete::Row {
            y: kv.get(b'y').unwrap_or(0),
        },
        b'z' => TerminalGraphicsDelete::ZIndex {
            z: kv.get(b'z').unwrap_or(0) as i32,
        },
        _ => return None,
    };
    valid_delete_selector(&selector).then_some((selector, free_data))
}

enum PendingDirectUpload {
    Active {
        image_id: u32,
        image_number: u32,
        format: RawStaticImageFormat,
        width: u32,
        height: u32,
        compression: RawStaticCompression,
        placement: Option<TerminalImagePlacement>,
        data: Vec<u8>,
        max_bytes: usize,
    },
    /// Tracks an in-progress non-static (`a=f`) or over-limit chunked load so
    /// subsequent `m=1`/`m=0` continuation chunks are swallowed until `m=0`.
    Discard,
}

fn invalidate_explicit_id(screen: TerminalScreen, image_id: u32) -> Option<RawStaticGraphicsFrame> {
    (image_id > 0).then_some(RawStaticGraphicsFrame {
        screen,
        op: RawStaticGraphicsOp::Delete {
            selector: TerminalGraphicsDelete::ById {
                image_id,
                placement_id: 0,
            },
            free_data: true,
        },
    })
}

/// Lightweight per-session static direct (`t=d`) Kitty graphics extractor used
/// on the host `TerminalModel` only while at least one remote graphics
/// subscriber is attached. Performs zero file/shm I/O and zero PNG encoding on
/// the PTY thread.
#[derive(Default)]
pub(crate) struct RemoteGraphicsExtractor {
    pending: [Option<PendingDirectUpload>; 2],
}

impl RemoteGraphicsExtractor {
    pub(crate) fn reset(&mut self) {
        self.pending = [None, None];
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending[0].is_some() || self.pending[1].is_some()
    }

    pub(crate) fn command(&mut self, screen: usize, cmd: &[u8]) -> Option<RawStaticGraphicsFrame> {
        let header = ParsedHeader::parse(cmd)?;
        let get = |k| header.kv.get(k).unwrap_or(0);
        let image_id = get(b'i');
        let image_number = get(b'I');
        // Ghostty rejects mutually exclusive `i=` and `I=` before mutating state.
        if image_id > 0 && image_number > 0 {
            return None;
        }
        let wire_screen = screen_from_index(screen);
        let more = header.medium == 'd' && get(b'm') > 0;
        let pending = &mut self.pending[screen];

        match header.action {
            Action::Query | Action::AnimationControl | Action::AnimationCompose => None,
            Action::Frame => {
                if let Some(PendingDirectUpload::Active {
                    image_id: prev_id, ..
                }) = pending.take()
                {
                    if header.medium == 'd' && more {
                        *pending = Some(PendingDirectUpload::Discard);
                    }
                    return invalidate_explicit_id(wire_screen, prev_id);
                }
                if header.medium != 'd' {
                    *pending = None;
                    return None;
                }
                if pending.is_none() && more {
                    *pending = Some(PendingDirectUpload::Discard);
                } else if !more && matches!(pending, Some(PendingDirectUpload::Discard)) {
                    *pending = None;
                }
                None
            }
            Action::Transmit | Action::TransmitAndDisplay => {
                if header.medium != 'd' {
                    // Non-direct host media (`t=f`, `t=t`, `t=s`) stays strictly with
                    // the local single consumer. Abandon any partial direct upload and
                    // invalidate any stale remote copy sharing an explicit `i=` ID.
                    let prev_id = match pending.take() {
                        Some(PendingDirectUpload::Active { image_id, .. }) => image_id,
                        _ => 0,
                    };
                    if image_id > 0 && prev_id > 0 && prev_id != image_id {
                        return Some(RawStaticGraphicsFrame {
                            screen: wire_screen,
                            op: RawStaticGraphicsOp::Delete {
                                selector: TerminalGraphicsDelete::IdRange {
                                    first: 1,
                                    last: u32::MAX,
                                },
                                free_data: true,
                            },
                        });
                    }
                    return invalidate_explicit_id(
                        wire_screen,
                        if image_id > 0 { image_id } else { prev_id },
                    );
                }

                if let Some(current) = pending.take() {
                    match current {
                        PendingDirectUpload::Discard => {
                            if more {
                                *pending = Some(PendingDirectUpload::Discard);
                            }
                            return None;
                        }
                        PendingDirectUpload::Active {
                            image_id,
                            image_number,
                            format,
                            width,
                            height,
                            compression,
                            placement,
                            mut data,
                            max_bytes,
                        } => {
                            let Some(chunk) = decode_kitty_base64(header.payload.unwrap_or(&[]))
                            else {
                                if more {
                                    *pending = Some(PendingDirectUpload::Discard);
                                }
                                return invalidate_explicit_id(wire_screen, image_id);
                            };
                            if data.len().saturating_add(chunk.len()) > max_bytes {
                                if more {
                                    *pending = Some(PendingDirectUpload::Discard);
                                }
                                return invalidate_explicit_id(wire_screen, image_id);
                            }
                            data.extend_from_slice(&chunk);
                            if more {
                                *pending = Some(PendingDirectUpload::Active {
                                    image_id,
                                    image_number,
                                    format,
                                    width,
                                    height,
                                    compression,
                                    placement,
                                    data,
                                    max_bytes,
                                });
                                return None;
                            }
                            return Some(RawStaticGraphicsFrame {
                                screen: wire_screen,
                                op: RawStaticGraphicsOp::Image {
                                    image_id,
                                    image_number,
                                    format,
                                    width,
                                    height,
                                    compression,
                                    data: data.into(),
                                    placement,
                                },
                            });
                        }
                    }
                }

                let format = match header.kv.get(b'f').unwrap_or(32) {
                    0 | 32 => RawStaticImageFormat::Rgba,
                    24 => RawStaticImageFormat::Rgb,
                    100 => RawStaticImageFormat::Png,
                    _ => {
                        if more {
                            *pending = Some(PendingDirectUpload::Discard);
                        }
                        return invalidate_explicit_id(wire_screen, image_id);
                    }
                };
                let compression = match header.kv.get(b'o') {
                    None => RawStaticCompression::None,
                    Some(v) if v == u32::from(b'z') => RawStaticCompression::Zlib,
                    Some(_) => {
                        if more {
                            *pending = Some(PendingDirectUpload::Discard);
                        }
                        return invalidate_explicit_id(wire_screen, image_id);
                    }
                };
                let width = get(b's');
                let height = get(b'v');
                let max_bytes = match format {
                    RawStaticImageFormat::Png => {
                        if compression == RawStaticCompression::Zlib {
                            MAX_ZLIB_INPUT_BYTES
                        } else {
                            REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES
                        }
                    }
                    RawStaticImageFormat::Rgb | RawStaticImageFormat::Rgba => {
                        if !valid_dimensions(width, height) {
                            if more {
                                *pending = Some(PendingDirectUpload::Discard);
                            }
                            return invalidate_explicit_id(wire_screen, image_id);
                        }
                        if compression == RawStaticCompression::Zlib {
                            MAX_ZLIB_INPUT_BYTES
                        } else {
                            let bpp = if format == RawStaticImageFormat::Rgb {
                                3usize
                            } else {
                                4usize
                            };
                            (width as usize)
                                .saturating_mul(height as usize)
                                .saturating_mul(bpp)
                        }
                    }
                };
                let Some(chunk) = decode_kitty_base64(header.payload.unwrap_or(&[])) else {
                    if more {
                        *pending = Some(PendingDirectUpload::Discard);
                    }
                    return invalidate_explicit_id(wire_screen, image_id);
                };
                if chunk.len() > max_bytes {
                    if more {
                        *pending = Some(PendingDirectUpload::Discard);
                    }
                    return invalidate_explicit_id(wire_screen, image_id);
                }
                let placement = (header.action == Action::TransmitAndDisplay)
                    .then(|| parse_placement(&header.kv));
                if more {
                    *pending = Some(PendingDirectUpload::Active {
                        image_id,
                        image_number,
                        format,
                        width,
                        height,
                        compression,
                        placement,
                        data: chunk,
                        max_bytes,
                    });
                    return None;
                }
                Some(RawStaticGraphicsFrame {
                    screen: wire_screen,
                    op: RawStaticGraphicsOp::Image {
                        image_id,
                        image_number,
                        format,
                        width,
                        height,
                        compression,
                        data: chunk.into(),
                        placement,
                    },
                })
            }
            Action::Display => {
                if image_id == 0 && image_number == 0 {
                    return None;
                }
                Some(RawStaticGraphicsFrame {
                    screen: wire_screen,
                    op: RawStaticGraphicsOp::Place {
                        image_id,
                        image_number,
                        placement: parse_placement(&header.kv),
                    },
                })
            }
            Action::Delete => {
                *pending = None;
                let (selector, free_data) = parse_delete(&header.kv)?;
                Some(RawStaticGraphicsFrame {
                    screen: wire_screen,
                    op: RawStaticGraphicsOp::Delete {
                        selector,
                        free_data,
                    },
                })
            }
        }
    }
}

/// Validates a PNG payload against Companion v1 remote static graphics bounds
/// by parsing and decoding its first frame under strict memory limits.
pub fn validate_remote_png(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.is_empty() || bytes.len() > REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES {
        return None;
    }
    let limits = png::Limits {
        bytes: REMOTE_GRAPHICS_MAX_DECODED_IMAGE_BYTES + 64 * 1024,
    };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), limits);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    if !valid_dimensions(width, height) {
        return None;
    }
    let buf_size = reader.output_buffer_size()?;
    if buf_size == 0 || buf_size > REMOTE_GRAPHICS_MAX_DECODED_IMAGE_BYTES {
        return None;
    }
    let mut buf = vec![0u8; buf_size];
    let frame = reader.next_frame(&mut buf).ok()?;
    if frame.width != width || frame.height != height {
        return None;
    }
    Some((width, height))
}

fn inflate_bounded(data: &[u8], max_bytes: usize) -> Option<Vec<u8>> {
    if data.len() > MAX_ZLIB_INPUT_BYTES {
        return None;
    }
    let mut out = Vec::new();
    let mut decoder = ZlibDecoder::new(data).take((max_bytes as u64).saturating_add(1));
    decoder.read_to_end(&mut out).ok()?;
    if out.len() > max_bytes {
        return None;
    }
    Some(out)
}

fn encode_raw_pixels_as_png(
    width: u32,
    height: u32,
    color_type: png::ColorType,
    pixels: &[u8],
) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color_type);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(pixels).ok()?;
    }
    if out.is_empty() || out.len() > REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES {
        return None;
    }
    Some(out)
}

/// Validates and canonicalizes a host-extracted raw static graphics frame into
/// a wire-safe PNG-backed [`StaticGraphicsFrame`]. Intended to run off the PTY
/// thread (on the companion stream's dedicated reader thread).
pub fn validate_and_encode_static_graphics(
    raw: RawStaticGraphicsFrame,
) -> Option<StaticGraphicsFrame> {
    let screen = raw.screen;
    let op = match raw.op {
        RawStaticGraphicsOp::Image {
            image_id,
            image_number,
            format,
            width,
            height,
            compression,
            data,
            placement,
        } => {
            if image_id > 0 && image_number > 0 {
                return None;
            }
            match format {
                RawStaticImageFormat::Png => {
                    let png_bytes: SharedBytes = match compression {
                        RawStaticCompression::None => data,
                        RawStaticCompression::Zlib => {
                            inflate_bounded(&data, REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES)?.into()
                        }
                    };
                    let (w, h) = validate_remote_png(&png_bytes)?;
                    StaticGraphicsOp::PutImage {
                        image_id,
                        image_number,
                        width: w,
                        height: h,
                        png: png_bytes,
                        placement,
                    }
                }
                RawStaticImageFormat::Rgb | RawStaticImageFormat::Rgba => {
                    if !valid_dimensions(width, height) {
                        return None;
                    }
                    let (bpp, color_type) = match format {
                        RawStaticImageFormat::Rgb => (3usize, png::ColorType::Rgb),
                        RawStaticImageFormat::Rgba => (4usize, png::ColorType::Rgba),
                        RawStaticImageFormat::Png => unreachable!(),
                    };
                    let expected = (width as usize)
                        .checked_mul(height as usize)?
                        .checked_mul(bpp)?;
                    let pixels_owned;
                    let pixels: &[u8] = match compression {
                        RawStaticCompression::None => &data,
                        RawStaticCompression::Zlib => {
                            pixels_owned = inflate_bounded(&data, expected)?;
                            &pixels_owned
                        }
                    };
                    if pixels.len() != expected {
                        return None;
                    }
                    let png = encode_raw_pixels_as_png(width, height, color_type, pixels)?;
                    StaticGraphicsOp::PutImage {
                        image_id,
                        image_number,
                        width,
                        height,
                        png: png.into(),
                        placement,
                    }
                }
            }
        }
        RawStaticGraphicsOp::Place {
            image_id,
            image_number,
            placement,
        } => {
            if (image_id > 0 && image_number > 0) || (image_id == 0 && image_number == 0) {
                return None;
            }
            StaticGraphicsOp::Place {
                image_id,
                image_number,
                placement,
            }
        }
        RawStaticGraphicsOp::Delete {
            selector,
            free_data,
        } => {
            if !valid_delete_selector(&selector) {
                return None;
            }
            StaticGraphicsOp::Delete {
                selector,
                free_data,
            }
        }
    };
    Some(StaticGraphicsFrame { screen, op })
}

fn append_placement_params(hdr: &mut String, placement: &TerminalImagePlacement) {
    if placement.placement_id != 0 {
        let _ = write!(hdr, ",p={}", placement.placement_id);
    }
    if placement.source_x != 0 {
        let _ = write!(hdr, ",x={}", placement.source_x);
    }
    if placement.source_y != 0 {
        let _ = write!(hdr, ",y={}", placement.source_y);
    }
    if placement.source_width != 0 {
        let _ = write!(hdr, ",w={}", placement.source_width);
    }
    if placement.source_height != 0 {
        let _ = write!(hdr, ",h={}", placement.source_height);
    }
    if placement.cell_x_offset != 0 {
        let _ = write!(hdr, ",X={}", placement.cell_x_offset);
    }
    if placement.cell_y_offset != 0 {
        let _ = write!(hdr, ",Y={}", placement.cell_y_offset);
    }
    if placement.columns != 0 {
        let _ = write!(hdr, ",c={}", placement.columns);
    }
    if placement.rows != 0 {
        let _ = write!(hdr, ",r={}", placement.rows);
    }
    if placement.z != 0 {
        let _ = write!(hdr, ",z={}", placement.z);
    }
    if placement.virtual_placement {
        hdr.push_str(",U=1");
    }
    if placement.parent_id != 0 {
        let _ = write!(hdr, ",P={}", placement.parent_id);
    }
    if placement.parent_placement_id != 0 {
        let _ = write!(hdr, ",Q={}", placement.parent_placement_id);
    }
    if placement.horizontal_offset != 0 {
        let _ = write!(hdr, ",H={}", placement.horizontal_offset);
    }
    if placement.vertical_offset != 0 {
        let _ = write!(hdr, ",V={}", placement.vertical_offset);
    }
}

/// Synthesizes a strictly bounded, silent (`q=2`), non-cursor-moving (`C=1`),
/// inline PNG (`t=d,f=100`) internal Kitty APC command for a remote
/// `TerminalMirror`. Never emits media references, queries, replies, cursor
/// movement or animations.
pub(crate) fn encode_safe_static_kitty(op: &StaticGraphicsOp) -> Option<Vec<u8>> {
    match op {
        StaticGraphicsOp::PutImage {
            image_id,
            image_number,
            width,
            height,
            png,
            placement,
        } => {
            if (*image_id > 0 && *image_number > 0)
                || !valid_dimensions(*width, *height)
                || png.is_empty()
                || png.len() > REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES
            {
                return None;
            }
            let mut hdr = String::with_capacity(96);
            if let Some(placement) = placement {
                hdr.push_str("\x1b_Ga=T,t=d,f=100,q=2,C=1");
                if *image_id > 0 {
                    let _ = write!(hdr, ",i={image_id}");
                } else if *image_number > 0 {
                    let _ = write!(hdr, ",I={image_number}");
                }
                append_placement_params(&mut hdr, placement);
            } else {
                hdr.push_str("\x1b_Ga=t,t=d,f=100,q=2");
                if *image_id > 0 {
                    let _ = write!(hdr, ",i={image_id}");
                } else if *image_number > 0 {
                    let _ = write!(hdr, ",I={image_number}");
                }
            }
            hdr.push(';');
            let b64_len = png.len().div_ceil(3) * 4;
            let mut out = Vec::with_capacity(hdr.len() + b64_len + 2);
            out.extend_from_slice(hdr.as_bytes());
            let start = out.len();
            out.resize(start + b64_len, 0);
            let written = STANDARD
                .encode_slice(png.as_slice(), &mut out[start..])
                .ok()?;
            out.truncate(start + written);
            out.extend_from_slice(b"\x1b\\");
            Some(out)
        }
        StaticGraphicsOp::Place {
            image_id,
            image_number,
            placement,
        } => {
            if (*image_id > 0 && *image_number > 0) || (*image_id == 0 && *image_number == 0) {
                return None;
            }
            let mut hdr = String::with_capacity(96);
            hdr.push_str("\x1b_Ga=p,q=2,C=1");
            if *image_id > 0 {
                let _ = write!(hdr, ",i={image_id}");
            } else {
                let _ = write!(hdr, ",I={image_number}");
            }
            append_placement_params(&mut hdr, placement);
            hdr.push_str("\x1b\\");
            Some(hdr.into_bytes())
        }
        StaticGraphicsOp::Delete {
            selector,
            free_data,
        } => {
            if !valid_delete_selector(selector) {
                return None;
            }
            let code = |lower: char| {
                if *free_data {
                    lower.to_ascii_uppercase()
                } else {
                    lower
                }
            };
            let mut hdr = String::with_capacity(64);
            match selector {
                TerminalGraphicsDelete::All => {
                    let _ = write!(hdr, "\x1b_Ga=d,d={},q=2\x1b\\", code('a'));
                }
                TerminalGraphicsDelete::ById {
                    image_id,
                    placement_id,
                } => {
                    let _ = write!(hdr, "\x1b_Ga=d,d={},i={image_id},q=2", code('i'));
                    if *placement_id != 0 {
                        let _ = write!(hdr, ",p={placement_id}");
                    }
                    hdr.push_str("\x1b\\");
                }
                TerminalGraphicsDelete::ByNumber {
                    image_number,
                    placement_id,
                } => {
                    let _ = write!(hdr, "\x1b_Ga=d,d={},I={image_number},q=2", code('n'));
                    if *placement_id != 0 {
                        let _ = write!(hdr, ",p={placement_id}");
                    }
                    hdr.push_str("\x1b\\");
                }
                TerminalGraphicsDelete::AtCursor => {
                    let _ = write!(hdr, "\x1b_Ga=d,d={},q=2\x1b\\", code('c'));
                }
                TerminalGraphicsDelete::AtCell { x, y } => {
                    let _ = write!(hdr, "\x1b_Ga=d,d={},x={x},y={y},q=2\x1b\\", code('p'));
                }
                TerminalGraphicsDelete::AtCellZ { x, y, z } => {
                    let _ = write!(hdr, "\x1b_Ga=d,d={},x={x},y={y},z={z},q=2\x1b\\", code('q'));
                }
                TerminalGraphicsDelete::IdRange { first, last } => {
                    let _ = write!(
                        hdr,
                        "\x1b_Ga=d,d={},x={first},y={last},q=2\x1b\\",
                        code('r')
                    );
                }
                TerminalGraphicsDelete::Column { x } => {
                    let _ = write!(hdr, "\x1b_Ga=d,d={},x={x},q=2\x1b\\", code('x'));
                }
                TerminalGraphicsDelete::Row { y } => {
                    let _ = write!(hdr, "\x1b_Ga=d,d={},y={y},q=2\x1b\\", code('y'));
                }
                TerminalGraphicsDelete::ZIndex { z } => {
                    let _ = write!(hdr, "\x1b_Ga=d,d={},z={z},q=2\x1b\\", code('z'));
                }
            }
            Some(hdr.into_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write as _;

    fn sample_png_2x2() -> Vec<u8> {
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 255, //
            0, 0, 255, 255, 255, 255, 0, 255,
        ];
        encode_raw_pixels_as_png(2, 2, png::ColorType::Rgba, &pixels).unwrap()
    }

    #[test]
    fn extracts_and_validates_real_codex_single_chunk_chunked_replace_and_delete_sequence() {
        let mut extractor = RemoteGraphicsExtractor::default();
        let png = sample_png_2x2();
        let b64 = STANDARD.encode(&png);

        // Chunked Codex `a=T,t=d,f=100,c=6,r=3,q=2,i=49408,m=1,C=1` + `m=0,q=2`
        // Kitty protocol requires non-final chunks to be multiples of 4 base64 chars.
        let split = ((b64.len() / 2) & !3).max(4);
        let c1 = format!(
            "a=T,t=d,f=100,c=6,r=3,q=2,i=49408,m=1,C=1;{}",
            &b64[..split]
        );
        let c2 = format!("m=0,q=2;{}", &b64[split..]);
        assert!(extractor.command(0, c1.as_bytes()).is_none());
        let raw = extractor
            .command(0, c2.as_bytes())
            .expect("final chunk emits image");
        let validated = validate_and_encode_static_graphics(raw).expect("valid codex png");
        assert_eq!(validated.screen, TerminalScreen::Primary);
        let StaticGraphicsOp::PutImage {
            image_id,
            width,
            height,
            png: out_png,
            placement,
            ..
        } = &validated.op
        else {
            panic!("expected PutImage");
        };
        assert_eq!((*image_id, *width, *height), (49408, 2, 2));
        // Validated PNG is forwarded verbatim without re-encoding.
        assert_eq!(out_png.as_slice(), png.as_slice());
        assert_eq!(
            placement.as_ref().map(|p| (p.columns, p.rows)),
            Some((6, 3))
        );

        // Codex resize/wrap re-placement: `a=d,d=i,i=49408,q=2` then `a=p,i=49408,c=6,r=3,C=1,q=2`
        let del_place = validate_and_encode_static_graphics(
            extractor.command(0, b"a=d,d=i,i=49408,q=2").unwrap(),
        )
        .unwrap();
        assert!(matches!(
            del_place.op,
            StaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::ById {
                    image_id: 49408,
                    placement_id: 0
                },
                free_data: false
            }
        ));
        let re_place = validate_and_encode_static_graphics(
            extractor
                .command(0, b"a=p,i=49408,c=6,r=3,C=1,q=2")
                .unwrap(),
        )
        .unwrap();
        assert!(matches!(
            re_place.op,
            StaticGraphicsOp::Place {
                image_id: 49408,
                image_number: 0,
                placement: TerminalImagePlacement {
                    columns: 6,
                    rows: 3,
                    ..
                }
            }
        ));

        // Codex Ctrl+U / backspace removal: `a=d,d=I,i=49408,q=2`
        let del_full = validate_and_encode_static_graphics(
            extractor.command(0, b"a=d,d=I,i=49408,q=2").unwrap(),
        )
        .unwrap();
        assert!(matches!(
            del_full.op,
            StaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::ById {
                    image_id: 49408,
                    placement_id: 0
                },
                free_data: true
            }
        ));

        // Canonical synthesis always emits q=2, C=1, t=d, f=100.
        let synth = encode_safe_static_kitty(&validated.op).unwrap();
        let synth_str = std::str::from_utf8(&synth).unwrap();
        assert!(synth_str.starts_with("\x1b_Ga=T,t=d,f=100,q=2,C=1,i=49408,c=6,r=3;"));
        assert!(synth_str.ends_with("\x1b\\"));
    }

    #[test]
    fn converts_raw_rgb_rgba_and_zlib_to_png_and_rejects_oversize_corrupt_and_host_media() {
        let mut extractor = RemoteGraphicsExtractor::default();
        // Raw RGB (`f=24`) with `o=z` zlib compression
        let rgb = [10u8, 20, 30, 40, 50, 60];
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(&rgb).unwrap();
        let compressed = z.finish().unwrap();
        let cmd = format!(
            "a=T,t=d,f=24,s=2,v=1,o=z,i=7,z=-5;{}",
            STANDARD_NO_PAD.encode(&compressed)
        );
        let validated =
            validate_and_encode_static_graphics(extractor.command(1, cmd.as_bytes()).unwrap())
                .unwrap();
        assert_eq!(validated.screen, TerminalScreen::Alternate);
        let StaticGraphicsOp::PutImage {
            width,
            height,
            png,
            placement,
            ..
        } = &validated.op
        else {
            panic!("expected PutImage");
        };
        assert_eq!((*width, *height), (2, 1));
        assert_eq!(validate_remote_png(png), Some((2, 1)));
        assert_eq!(placement.as_ref().unwrap().z, -5);

        // Non-direct host media (`t=f`, `t=t`, `t=s`) never reads files/shm and invalidates stale ID.
        for medium in ["f", "t", "s"] {
            let cmd = format!(
                "a=T,t={medium},f=32,s=1,v=1,i=7;{}",
                STANDARD.encode(b"/etc/passwd")
            );
            let op = extractor.command(0, cmd.as_bytes()).unwrap();
            assert!(matches!(
                op.op,
                RawStaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::ById { image_id: 7, .. },
                    free_data: true
                }
            ));
        }

        // Queries and animations are ignored, and chunked `a=f` continuation chunks are swallowed.
        assert!(extractor.command(0, b"a=q,i=1,s=1,v=1,f=24;AAAA").is_none());
        assert!(extractor.command(0, b"a=f,i=1,m=1;AAAA").is_none());
        assert!(extractor.command(0, b"m=0;AAAA").is_none());
        assert!(extractor.command(0, b"a=a,i=1,s=3").is_none());
        assert!(extractor.command(0, b"a=c,i=1,c=1,r=2").is_none());
        assert!(extractor.command(0, b"a=d,d=f,i=1").is_none());

        // Oversized dimensions invalidate a reused explicit `i=`, while omitting `i=`
        // (or using `I=`, which never replaces an existing image in Ghostty) returns None.
        let oversized_explicit = extractor
            .command(0, b"a=T,t=d,f=32,s=5000,v=1,i=9;AAAA")
            .expect("oversized replacement for explicit i=9 must invalidate");
        assert!(matches!(
            oversized_explicit.op,
            RawStaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::ById {
                    image_id: 9,
                    placement_id: 0
                },
                free_data: true
            }
        ));
        assert!(extractor
            .command(0, b"a=T,t=d,f=32,s=5000,v=1,I=9;AAAA")
            .is_none());

        // Over-limit single-chunk AND multi-chunk PNG replacements invalidate explicit `i=`
        // once, then swallow trailing continuation chunks cleanly.
        let over_limit_b64 =
            STANDARD.encode(vec![0xABu8; REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES + 16]);
        let single_over = format!("a=T,t=d,f=100,i=11;{over_limit_b64}");
        assert!(matches!(
            extractor.command(0, single_over.as_bytes()),
            Some(RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::ById {
                        image_id: 11,
                        placement_id: 0
                    },
                    free_data: true
                }
            })
        ));
        let half_chunk = STANDARD.encode(vec![
            0xCDu8;
            (REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES / 2) + 32
        ]);
        let ch1 = format!("a=t,t=d,f=100,i=12,m=1;{half_chunk}");
        let ch2 = format!("m=1;{half_chunk}");
        let ch3 = "m=0;AAAA";
        assert!(extractor.command(0, ch1.as_bytes()).is_none());
        assert!(matches!(
            extractor.command(0, ch2.as_bytes()),
            Some(RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::ById {
                        image_id: 12,
                        placement_id: 0
                    },
                    free_data: true
                }
            })
        ));
        assert!(
            extractor.command(0, ch3.as_bytes()).is_none(),
            "trailing chunk after discard must not emit duplicate delete"
        );
        assert!(!extractor.has_pending());

        let corrupt = extractor
            .command(0, b"a=T,t=d,f=100,i=10;bm90LWEtcG5n")
            .unwrap();
        assert!(validate_and_encode_static_graphics(corrupt).is_none());

        // `d=R,y=7` omits `x` (default 0 in Ghostty) and clears IDs 1..=7 including unplaced data.
        let range_omitted_x = extractor
            .command(0, b"a=d,d=R,y=7,q=2")
            .expect("d=R,y=7 must be accepted");
        assert!(matches!(
            range_omitted_x.op,
            RawStaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::IdRange { first: 1, last: 7 },
                free_data: true
            }
        ));
        assert!(valid_delete_selector(&TerminalGraphicsDelete::IdRange {
            first: 0,
            last: 7,
        }));
        assert!(!valid_delete_selector(&TerminalGraphicsDelete::IdRange {
            first: 0,
            last: 0,
        }));
        assert!(extractor.command(0, b"a=d,d=R,y=0,q=2").is_none());
        assert!(extractor.command(0, b"a=d,d=R,x=5,y=2,q=2").is_none());
    }
}
