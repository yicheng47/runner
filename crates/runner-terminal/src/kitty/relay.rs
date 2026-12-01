//! Daemon-to-mirror Kitty graphics relay.
//!
//! `runnerd` executes every Kitty graphics command in its authoritative
//! `vt::Terminal` and produces a relayed byte stream for local mirrors:
//! - Text passes through unchanged.
//! - Completed transmissions (`a=t`, `a=T`) and animation frames (`a=f`,
//!   including non-current frames read via Patch #5) become a single command
//!   naming the image by concrete `i=` and pointing to a pixel handoff object.
//! - `a=p`, `a=d`, `a=a`, and `a=c` resolve `I=` image numbers to concrete
//!   `i=` IDs (converting `d=n`/`d=N` to `d=i`/`d=I`) and force `q=2`.
//! - Queries (`a=q`), failed commands, and unfinished chunks relay nothing.
//! - Explicit `a=d,d=I,i=<id>,q=2` deletes are emitted only for evictions and
//!   failed/abandoned replacements (never for successful same-ID replacements).

use std::collections::HashMap;
use std::fmt::Write as _;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;

use super::transport::{normalize_relay_pixels, RelayStore};
use super::MAX_RELAY_FRAME_BYTES;
use crate::vt::{ActiveScreen, KittyImageInfo, Terminal};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Transmit,
    TransmitAndDisplay,
    Query,
    Display,
    Delete,
    Frame,
    AnimationControl,
    AnimationCompose,
    Unknown,
}

#[derive(Debug)]
struct ParsedHeader<'a> {
    valid_syntax: bool,
    payload: Option<&'a [u8]>,
    action: Action,
    image_id: u32,
    image_number: u32,
    medium: char,
    delete_action: char,
    edit_frame: u32,
    anim_placement: Option<u32>,
    anim_action: Option<u32>,
    anim_frame: Option<u32>,
    anim_gap: Option<i32>,
    anim_current_frame: Option<u32>,
    anim_loops: Option<u32>,
    kv: KvTable,
}

#[derive(Clone, Debug)]
struct KvTable {
    values: [Option<u32>; 52],
}

impl Default for KvTable {
    fn default() -> Self {
        Self { values: [None; 52] }
    }
}

impl KvTable {
    fn index(key: u8) -> Option<usize> {
        match key {
            b'a'..=b'z' => Some((key - b'a') as usize),
            b'A'..=b'Z' => Some(26 + (key - b'A') as usize),
            _ => None,
        }
    }

    fn get(&self, key: u8) -> Option<u32> {
        Self::index(key).and_then(|idx| self.values[idx])
    }

    fn put(&mut self, key: u8, value: u32) {
        if let Some(idx) = Self::index(key) {
            self.values[idx] = Some(value);
        }
    }
}

fn is_valid_base64_payload(payload: &[u8]) -> bool {
    if payload.is_empty() {
        return true;
    }
    if payload.len() > super::scanner::MAX_COMMAND_BYTES {
        return false;
    }
    let mut data_count = 0usize;
    let mut pad_count = 0usize;
    for &b in payload {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        if b == b'=' {
            pad_count += 1;
            if pad_count > 2 {
                return false;
            }
            continue;
        }
        if pad_count > 0 {
            return false;
        }
        if !(b.is_ascii_alphanumeric() || b == b'+' || b == b'/') {
            return false;
        }
        data_count += 1;
    }
    if data_count == 0 {
        return pad_count == 0;
    }
    if pad_count > 0 {
        (data_count + pad_count).is_multiple_of(4)
    } else {
        data_count % 4 != 1
    }
}

/// Matches Zig 0.17 `std.fmt.parseInt` in base 10: accepts optional leading
/// `+`/`-` and interior `_` separators (rejecting leading/trailing `_`), with
/// checked overflow for `i32` (`signed = true`) or `u32` (`signed = false`).
fn parse_zig_int(raw: &[u8], signed: bool) -> Option<u32> {
    if raw.is_empty() {
        return None;
    }
    let (neg, digits) = match raw[0] {
        b'+' => (false, &raw[1..]),
        b'-' => (true, &raw[1..]),
        _ => (false, raw),
    };
    if digits.is_empty() || digits[0] == b'_' || digits[digits.len() - 1] == b'_' {
        return None;
    }
    if signed {
        let mut acc: i32 = 0;
        for &c in digits {
            if c == b'_' {
                continue;
            }
            if !c.is_ascii_digit() {
                return None;
            }
            let d = i32::from(c - b'0');
            if acc != 0 {
                acc = acc.checked_mul(10)?;
            } else if neg {
                acc = -d;
                continue;
            }
            acc = if neg {
                acc.checked_sub(d)?
            } else {
                acc.checked_add(d)?
            };
        }
        Some(acc as u32)
    } else {
        let mut acc: u32 = 0;
        for &c in digits {
            if c == b'_' {
                continue;
            }
            if !c.is_ascii_digit() {
                return None;
            }
            let d = u32::from(c - b'0');
            if neg {
                if d != 0 {
                    return None;
                }
                continue;
            }
            acc = acc.checked_mul(10)?.checked_add(d)?;
        }
        Some(acc)
    }
}

fn parse_kv_value(key: u8, raw: &[u8]) -> Option<u32> {
    if raw.is_empty() {
        return None;
    }
    if raw.len() == 1 && !raw[0].is_ascii_digit() {
        return Some(u32::from(raw[0]));
    }
    parse_zig_int(raw, matches!(key, b'z' | b'H' | b'V'))
}

impl<'a> ParsedHeader<'a> {
    fn parse(raw_cmd: &'a [u8]) -> Self {
        let mut parsed = Self {
            valid_syntax: true,
            payload: None,
            action: Action::Transmit,
            image_id: 0,
            image_number: 0,
            medium: 'd',
            delete_action: 'a',
            edit_frame: 0,
            anim_placement: None,
            anim_action: None,
            anim_frame: None,
            anim_gap: None,
            anim_current_frame: None,
            anim_loops: None,
            kv: KvTable::default(),
        };

        // Match `vendor/libghostty-vt/src/terminal/kitty/graphics_command.zig`'s
        // `Parser` state machine directly over `raw_cmd` so `;` only starts
        // payload data in states where Ghostty recognizes it (not `KeyIgnore`).
        #[derive(Clone, Copy, Eq, PartialEq)]
        enum KvState {
            Key,
            KeyIgnore,
            Value,
            ValueIgnore,
            Data,
        }

        let mut state = KvState::Key;
        let mut key_len = 0usize;
        let mut current_key = 0u8;
        let mut val_buf = [0u8; 11];
        let mut val_len = 0usize;

        for (idx, &c) in raw_cmd.iter().enumerate() {
            match state {
                KvState::Key => match c {
                    b'=' => {
                        if key_len != 1 {
                            state = KvState::ValueIgnore;
                        } else {
                            state = KvState::Value;
                        }
                        key_len = 0;
                        val_len = 0;
                    }
                    b';' => {
                        parsed.payload = Some(&raw_cmd[idx + 1..]);
                        state = KvState::Data;
                        break;
                    }
                    _ => {
                        if key_len == 0 {
                            current_key = c;
                        }
                        key_len += 1;
                        if key_len > 11 {
                            state = KvState::KeyIgnore;
                            key_len = 0;
                        }
                    }
                },
                KvState::KeyIgnore => {
                    if c == b'=' {
                        state = KvState::ValueIgnore;
                    }
                }
                KvState::Value => match c {
                    b',' => {
                        let Some(val) = parse_kv_value(current_key, &val_buf[..val_len]) else {
                            parsed.valid_syntax = false;
                            return parsed;
                        };
                        parsed.kv.put(current_key, val);
                        val_len = 0;
                        key_len = 0;
                        state = KvState::Key;
                    }
                    b';' => {
                        let Some(val) = parse_kv_value(current_key, &val_buf[..val_len]) else {
                            parsed.valid_syntax = false;
                            return parsed;
                        };
                        parsed.kv.put(current_key, val);
                        parsed.payload = Some(&raw_cmd[idx + 1..]);
                        state = KvState::Data;
                        break;
                    }
                    _ => {
                        if val_len >= val_buf.len() {
                            val_len = 0;
                            state = KvState::ValueIgnore;
                        } else {
                            val_buf[val_len] = c;
                            val_len += 1;
                        }
                    }
                },
                KvState::ValueIgnore => match c {
                    b',' => {
                        state = KvState::KeyIgnore;
                    }
                    b';' => {
                        parsed.payload = Some(&raw_cmd[idx + 1..]);
                        state = KvState::Data;
                        break;
                    }
                    _ => {}
                },
                KvState::Data => break,
            }
        }

        match state {
            KvState::Key | KvState::KeyIgnore => {
                parsed.valid_syntax = false;
                return parsed;
            }
            KvState::Value => {
                let Some(val) = parse_kv_value(current_key, &val_buf[..val_len]) else {
                    parsed.valid_syntax = false;
                    return parsed;
                };
                parsed.kv.put(current_key, val);
            }
            KvState::ValueIgnore | KvState::Data => {}
        }

        let action_byte = match parsed.kv.get(b'a') {
            None => b't',
            Some(v) => match u8::try_from(v) {
                Ok(c) => c,
                Err(_) => {
                    parsed.valid_syntax = false;
                    return parsed;
                }
            },
        };
        parsed.action = match action_byte {
            b't' => Action::Transmit,
            b'T' => Action::TransmitAndDisplay,
            b'q' => Action::Query,
            b'p' => Action::Display,
            b'd' => Action::Delete,
            b'f' => Action::Frame,
            b'a' => Action::AnimationControl,
            b'c' => Action::AnimationCompose,
            _ => {
                parsed.valid_syntax = false;
                parsed.action = Action::Unknown;
                return parsed;
            }
        };

        parsed.image_id = parsed.kv.get(b'i').unwrap_or(0);
        parsed.image_number = parsed.kv.get(b'I').unwrap_or(0);
        parsed.edit_frame = parsed.kv.get(b'r').unwrap_or(0);

        if matches!(
            parsed.action,
            Action::Transmit | Action::TransmitAndDisplay | Action::Frame | Action::Query
        ) {
            if let Some(v) = parsed.kv.get(b't') {
                match u8::try_from(v) {
                    Ok(c @ (b'd' | b'f' | b't' | b's')) => parsed.medium = c as char,
                    _ => {
                        parsed.valid_syntax = false;
                        return parsed;
                    }
                }
            }
            if let Some(v) = parsed.kv.get(b'o') {
                if v != u32::from(b'z') {
                    parsed.valid_syntax = false;
                    return parsed;
                }
            }
        }

        if parsed.action == Action::Delete {
            if let Some(v) = parsed.kv.get(b'd') {
                match u8::try_from(v) {
                    Ok(
                        c @ (b'a' | b'A' | b'i' | b'I' | b'n' | b'N' | b'c' | b'C' | b'f' | b'F'
                        | b'p' | b'P' | b'q' | b'Q' | b'r' | b'R' | b'x' | b'X' | b'y' | b'Y'
                        | b'z' | b'Z'),
                    ) => parsed.delete_action = c as char,
                    _ => {
                        parsed.valid_syntax = false;
                        return parsed;
                    }
                }
            }
        }

        if parsed.action == Action::AnimationControl {
            parsed.anim_placement = parsed.kv.get(b'p');
            parsed.anim_action = parsed.kv.get(b's');
            parsed.anim_frame = parsed.kv.get(b'r');
            parsed.anim_gap = parsed.kv.get(b'z').map(|v| v as i32);
            parsed.anim_current_frame = parsed.kv.get(b'c');
            parsed.anim_loops = parsed.kv.get(b'v');
        }

        parsed
    }

    fn has_valid_payload(&self) -> bool {
        self.payload.is_none_or(is_valid_base64_payload)
    }

    fn display_tokens(&self) -> Vec<(u8, u32)> {
        const DISPLAY_KEYS: &[u8] = b"pxywhXYcrCUPQHVz";
        DISPLAY_KEYS
            .iter()
            .filter_map(|&k| self.kv.get(k).map(|v| (k, v)))
            .collect()
    }

    fn has_mutating_anim_control(&self, frame_count: u32) -> bool {
        let valid_state = matches!(self.anim_action, Some(1..=3));
        let valid_loops = self.anim_loops.is_some_and(|v| v != 0);
        let valid_gap = self.anim_frame.is_some_and(|r| r != 0 && r <= frame_count)
            && self.anim_gap.is_some_and(|z| z != 0);
        valid_state || valid_loops || valid_gap
    }
}

#[derive(Clone, Debug)]
enum PendingKind {
    Transmit {
        is_display: bool,
        display_tokens: Vec<(u8, u32)>,
    },
    Frame {
        target_id: Option<u32>,
        edit_frame: u32,
    },
}

#[derive(Clone, Debug)]
struct PendingLoad {
    kind: PendingKind,
    replacing_id: Option<u32>,
}

/// One atomic piece of relayed output produced from a burst with graphics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RelayedPiece {
    Text(Vec<u8>),
    /// One complete relayed `ESC _ G ... ESC \` command. Never split across frames.
    Command(Vec<u8>),
}

/// Stateful per-session relay tracking in-progress chunked loads per screen.
#[derive(Default)]
pub struct KittyRelay {
    pending_load: [Option<PendingLoad>; 2],
    abandon_before_next_cmd: [bool; 2],
}

impl KittyRelay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.pending_load = [None, None];
        self.abandon_before_next_cmd = [false, false];
    }

    /// Resets relay metadata for a process rebind on `active_screen_idx`.
    /// The caller abandons any active-screen pending load immediately; the
    /// inactive screen is marked so its first subsequent graphics command
    /// abandons any leftover load from the prior process before executing.
    pub fn reset_for_rebind(&mut self, active_screen_idx: usize) {
        self.pending_load = [None, None];
        self.abandon_before_next_cmd = [true, true];
        if let Some(slot) = self.abandon_before_next_cmd.get_mut(active_screen_idx) {
            *slot = false;
        }
    }

    /// Executes one complete Kitty graphics command (`raw_cmd` is the slice
    /// between `ESC _ G` and `ESC \`) against `term` and appends any resulting
    /// relayed pieces to `out`.
    ///
    /// Returns `true` when `runnerd` updated its image storage but pixel
    /// handoff persistence failed, so callers must signal local mirrors to
    /// resync via snapshot.
    pub(crate) fn process_command(
        &mut self,
        term: &mut Terminal,
        session_id: &str,
        raw_cmd: &[u8],
        store: &RelayStore,
        out: &mut Vec<RelayedPiece>,
    ) -> bool {
        let parsed = ParsedHeader::parse(raw_cmd);
        let screen_idx = usize::from(term.active_screen() == ActiveScreen::Alternate);
        let screen_u8 = screen_idx as u8;

        // Preserve the VT cancellation boundary whenever an APC interrupts an
        // unfinished VT sequence (e.g. `CSI 2` + `a=q` + `CY`), so local,
        // hidden, and companion subscribers never glue text across the APC.
        if !term.vt_ground() {
            out.push(RelayedPiece::Text(b"\x1b\\".to_vec()));
        }

        // If a prior process left an incomplete chunked upload on this screen
        // before a rebind occurred on the other screen, abandon it before the
        // new process's command executes.
        if std::mem::take(&mut self.abandon_before_next_cmd[screen_idx])
            && term.kitty_graphics_has_loading()
        {
            let pre_abandon: HashMap<u32, KittyImageInfo> = term
                .kitty_graphics_images()
                .into_iter()
                .map(|info| (info.id, info))
                .collect();
            term.vt_write(b"\x1b_Ga=d,d=i,i=0,q=2\x1b\\");
            let _ = term.take_effects();
            let post_abandon: HashMap<u32, KittyImageInfo> = term
                .kitty_graphics_images()
                .into_iter()
                .map(|info| (info.id, info))
                .collect();
            let mut abandoned_vanished: Vec<u32> = pre_abandon
                .keys()
                .copied()
                .filter(|id| !post_abandon.contains_key(id))
                .collect();
            abandoned_vanished.sort_unstable();
            let orphan_drop = post_abandon.values().any(|after_img| {
                after_img.placement_count == 0
                    && pre_abandon
                        .get(&after_img.id)
                        .is_some_and(|before_img| before_img.placement_count > 0)
            });
            for &id in &abandoned_vanished {
                store.retire_image(session_id, screen_u8, id);
            }
            emit_vanished_deletes(out, &abandoned_vanished, orphan_drop);
        }

        let before_storage_gen = term.kitty_graphics_generation();
        let before_has_loading = term.kitty_graphics_has_loading();
        if !before_has_loading {
            self.pending_load[screen_idx] = None;
        }
        let before_images: HashMap<u32, KittyImageInfo> = term
            .kitty_graphics_images()
            .into_iter()
            .map(|info| (info.id, info))
            .collect();

        let is_transmit_like = matches!(
            parsed.action,
            Action::Transmit | Action::TransmitAndDisplay | Action::Frame
        );
        let mutually_exclusive_ids = parsed.image_id > 0 && parsed.image_number > 0;
        let continues_existing = before_has_loading
            && is_transmit_like
            && parsed.medium == 'd'
            && parsed.valid_syntax
            && !mutually_exclusive_ids;
        let abandons_existing_for_delete = before_has_loading
            && parsed.action == Action::Delete
            && parsed.valid_syntax
            && !mutually_exclusive_ids
            && parsed.has_valid_payload();
        let abandoned_replacing_id = if abandons_existing_for_delete {
            self.pending_load[screen_idx]
                .as_ref()
                .and_then(|p| p.replacing_id)
        } else {
            None
        };

        // Pre-resolve `I=` via Patch #5 before execution so deletes/edits know
        // the exact image ID Ghostty targeted (excluding any image `abandonLoad`
        // deletes right before `storage.delete` runs).
        let pre_resolved_id =
            if parsed.valid_syntax && !(parsed.image_id > 0 && parsed.image_number > 0) {
                let (id_key, num_key) = match (parsed.action, parsed.delete_action) {
                    (Action::Delete, 'n' | 'N') => (0, parsed.image_number),
                    _ => (parsed.image_id, parsed.image_number),
                };
                if id_key == 0 && num_key == 0 {
                    None
                } else {
                    let direct = term
                        .kitty_image_by_id_or_number(id_key, num_key)
                        .map(|info| info.id);
                    if parsed.action == Action::Delete
                        && abandoned_replacing_id.is_some()
                        && direct == abandoned_replacing_id
                    {
                        if num_key > 0 {
                            before_images
                                .values()
                                .filter(|img| {
                                    img.number == num_key && Some(img.id) != abandoned_replacing_id
                                })
                                .max_by_key(|img| img.transmission)
                                .map(|img| img.id)
                        } else {
                            None
                        }
                    } else {
                        direct
                    }
                }
            } else {
                None
            };

        // Execute the exact command in `runnerd`'s authoritative engine.
        term.vt_write(b"\x1b_G");
        term.vt_write(raw_cmd);
        term.vt_write(b"\x1b\\");

        let after_storage_gen = term.kitty_graphics_generation();
        let after_has_loading = term.kitty_graphics_has_loading();
        let after_images: HashMap<u32, KittyImageInfo> = term
            .kitty_graphics_images()
            .into_iter()
            .map(|info| (info.id, info))
            .collect();

        let mut vanished: Vec<u32> = before_images
            .keys()
            .copied()
            .filter(|id| !after_images.contains_key(id))
            .collect();
        vanished.sort_unstable();

        let has_surviving_orphan_drop = after_images.values().any(|after_img| {
            after_img.placement_count == 0
                && before_images
                    .get(&after_img.id)
                    .is_some_and(|before_img| before_img.placement_count > 0)
        });

        for &id in &vanished {
            store.retire_image(session_id, screen_u8, id);
        }

        if after_storage_gen != before_storage_gen {
            let live_map: HashMap<u32, (u64, u32)> = after_images
                .values()
                .map(|img| (img.id, (img.transmission, img.frame_count)))
                .collect();
            store.reconcile_screen(session_id, screen_u8, &live_map);
        }

        // Ghostty only starts a new `storage.loading` on a direct (`m=1`)
        // transmission/frame when no load is already active (`graphics_command.zig`
        // ignores `m` for non-direct media). If a load was already active and
        // remains active, either this command continued it or Ghostty rejected
        // it before dispatch (e.g. `i`+`I` mutual exclusion or malformed base64),
        // so the existing `pending_load` metadata must stay untouched.
        if is_transmit_like && after_has_loading {
            if !before_has_loading && parsed.valid_syntax {
                self.pending_load[screen_idx] = Some(match parsed.action {
                    Action::Frame => PendingLoad {
                        kind: PendingKind::Frame {
                            target_id: pre_resolved_id,
                            edit_frame: parsed.edit_frame,
                        },
                        replacing_id: None,
                    },
                    Action::Transmit | Action::TransmitAndDisplay => PendingLoad {
                        kind: PendingKind::Transmit {
                            is_display: parsed.action == Action::TransmitAndDisplay,
                            display_tokens: parsed.display_tokens(),
                        },
                        replacing_id: (parsed.image_id > 0
                            && before_images.contains_key(&parsed.image_id))
                        .then_some(parsed.image_id),
                    },
                    _ => return false,
                });
            } else if !vanished.is_empty() {
                emit_vanished_deletes(out, &vanished, has_surviving_orphan_drop);
            }
            return false;
        }

        let finished_pending = if !after_has_loading {
            self.pending_load[screen_idx].take()
        } else {
            None
        };

        if !parsed.valid_syntax {
            emit_vanished_deletes(out, &vanished, has_surviving_orphan_drop);
            return false;
        }

        match parsed.action {
            Action::Query | Action::Unknown => {
                // Queries and unknown actions relay nothing.
            }
            Action::Delete => {
                // If an in-progress replacement load was abandoned by this
                // delete, delete that replaced image first on mirrors.
                if let Some(abandoned_id) = abandoned_replacing_id {
                    if !after_has_loading && vanished.contains(&abandoned_id) {
                        out.push(RelayedPiece::Command(format_delete_id(abandoned_id, true)));
                    }
                }
                if parsed.image_id > 0 && parsed.image_number > 0 {
                    return false;
                }
                if matches!(parsed.delete_action, 'f' | 'F')
                    && after_storage_gen != before_storage_gen
                {
                    if let Some(rid) = pre_resolved_id {
                        store.retire_image_frames(session_id, screen_u8, rid);
                    }
                }
                if !after_has_loading && after_storage_gen != before_storage_gen {
                    if let Some(cmd) = format_relayed_delete(&parsed, pre_resolved_id) {
                        out.push(RelayedPiece::Command(cmd));
                    }
                }
            }
            Action::Display => {
                if after_storage_gen != before_storage_gen {
                    if let Some(rid) = pre_resolved_id {
                        out.push(RelayedPiece::Command(format_relayed_display(
                            rid,
                            &parsed.display_tokens(),
                        )));
                    }
                }
            }
            Action::AnimationControl => {
                if let Some(rid) = pre_resolved_id {
                    if after_storage_gen != before_storage_gen {
                        out.push(RelayedPiece::Command(format_relayed_anim_control(
                            rid, &parsed,
                        )));
                    } else if parsed.has_valid_payload() {
                        // `runnerd` never ticks animations, so `a=a,i=1,c=1` may
                        // not change `runnerd`'s `current_frame` while a ticking
                        // mirror must still seek back. Only relay without a
                        // generation bump when payload is valid, no mutating key
                        // was rejected, and `c=` targets the current frame.
                        if let Some(after_img) = after_images.get(&rid) {
                            let seek_current = parsed.anim_current_frame.is_some_and(|c| {
                                c >= 1 && c <= after_img.frame_count && c == after_img.current_frame
                            });
                            if seek_current
                                && !parsed.has_mutating_anim_control(after_img.frame_count)
                            {
                                out.push(RelayedPiece::Command(format_relayed_anim_control(
                                    rid, &parsed,
                                )));
                            }
                        }
                    }
                }
            }
            Action::AnimationCompose => {
                if after_storage_gen != before_storage_gen {
                    if let Some(rid) = pre_resolved_id {
                        out.push(RelayedPiece::Command(format_relayed_anim_compose(
                            rid, &parsed,
                        )));
                    }
                }
            }
            Action::Transmit | Action::TransmitAndDisplay | Action::Frame => {
                // Emit explicit deletes for evicted or failed-replacement images
                // before relaying the new image or frame.
                emit_vanished_deletes(out, &vanished, has_surviving_orphan_drop);

                let frame_meta = if continues_existing {
                    match &finished_pending {
                        Some(PendingLoad {
                            kind:
                                PendingKind::Frame {
                                    target_id,
                                    edit_frame,
                                },
                            ..
                        }) => Some((*target_id, *edit_frame)),
                        _ => None,
                    }
                } else if parsed.action == Action::Frame {
                    Some((pre_resolved_id, parsed.edit_frame))
                } else {
                    None
                };

                if let Some((target_id, edit_frame)) = frame_meta {
                    let Some(tid) = target_id else {
                        return false;
                    };
                    let (Some(before_img), Some(after_img)) =
                        (before_images.get(&tid), after_images.get(&tid))
                    else {
                        return false;
                    };
                    let relayed_frame = if after_img.frame_count > before_img.frame_count {
                        Some(after_img.frame_count)
                    } else if edit_frame >= 1
                        && edit_frame <= before_img.frame_count
                        && after_storage_gen != before_storage_gen
                    {
                        Some(edit_frame)
                    } else {
                        None
                    };
                    let Some(frame_num) = relayed_frame else {
                        return false;
                    };
                    let Some(pixels) = term.kitty_image_frame_pixels(tid, frame_num) else {
                        return false;
                    };
                    let gap_ms = term.kitty_image_frame_gap_ms(tid, frame_num).unwrap_or(0);
                    let handoff = match store.write_handoff_for_screen(
                        session_id,
                        screen_u8,
                        tid,
                        after_img.transmission,
                        after_img.generation,
                        frame_num,
                        &pixels,
                    ) {
                        Ok(handoff) => handoff,
                        Err(err) => {
                            log::warn!(
                                "kitty relay handoff write failed for session {session_id} image {tid} frame {frame_num}: {err}"
                            );
                            return true;
                        }
                    };
                    let gap_param: i32 = if gap_ms > 0 {
                        i32::try_from(gap_ms).unwrap_or(i32::MAX)
                    } else {
                        -1
                    };
                    let b64 = BASE64.encode(handoff.payload.as_bytes());
                    let mut cmd = String::with_capacity(96 + b64.len());
                    let _ = write!(
                        cmd,
                        "\x1b_Ga=f,i={tid},r={frame_num},X=1,f=32,s={},v={},z={gap_param},t={},q=2;{b64}\x1b\\",
                        after_img.width, after_img.height, handoff.medium
                    );
                    out.push(RelayedPiece::Command(cmd.into_bytes()));
                    return false;
                }

                // Completed image transmission (`a=t` or `a=T`).
                let changed_img = after_images.values().find(|after_img| {
                    before_images
                        .get(&after_img.id)
                        .is_none_or(|before_img| after_img.transmission > before_img.transmission)
                });
                let Some(img) = changed_img else {
                    return false;
                };
                let (is_display, display_tokens) = if continues_existing {
                    match finished_pending {
                        Some(PendingLoad {
                            kind:
                                PendingKind::Transmit {
                                    is_display,
                                    display_tokens,
                                },
                            ..
                        }) => (is_display, display_tokens),
                        _ => (
                            parsed.action == Action::TransmitAndDisplay,
                            parsed.display_tokens(),
                        ),
                    }
                } else {
                    (
                        parsed.action == Action::TransmitAndDisplay,
                        parsed.display_tokens(),
                    )
                };

                let Some(raw_pixels) = term.kitty_image_pixels(img.id) else {
                    return false;
                };
                let (fmt_code, relay_pixels) = normalize_relay_pixels(&raw_pixels);
                let handoff = match store.write_handoff_for_screen(
                    session_id,
                    screen_u8,
                    img.id,
                    img.transmission,
                    img.generation,
                    0,
                    &relay_pixels,
                ) {
                    Ok(handoff) => handoff,
                    Err(err) => {
                        log::warn!(
                            "kitty relay handoff write failed for session {session_id} image {}: {err}",
                            img.id
                        );
                        return true;
                    }
                };
                let b64 = BASE64.encode(handoff.payload.as_bytes());
                let action_char = if is_display { 'T' } else { 't' };
                let mut cmd = String::with_capacity(128 + b64.len());
                let _ = write!(
                    cmd,
                    "\x1b_Ga={action_char},i={},f={fmt_code},s={},v={},t={},q=2",
                    img.id, img.width, img.height, handoff.medium
                );
                if is_display {
                    for &(k, v) in &display_tokens {
                        format_kv_param(&mut cmd, k, v);
                    }
                }
                cmd.push(';');
                cmd.push_str(&b64);
                cmd.push_str("\x1b\\");
                out.push(RelayedPiece::Command(cmd.into_bytes()));
            }
        }
        false
    }
}

/// Packs relayed text and whole graphics commands into frames of at most
/// `max_bytes` (1 MiB in production), never splitting a graphics command across
/// frame boundaries.
pub fn split_relayed_frames(pieces: Vec<RelayedPiece>, max_bytes: usize) -> Vec<Vec<u8>> {
    let limit = max_bytes.max(1);
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();

    for piece in pieces {
        match piece {
            RelayedPiece::Text(bytes) => {
                let mut offset = 0;
                while offset < bytes.len() {
                    if current.len() >= limit {
                        frames.push(std::mem::take(&mut current));
                    }
                    let space = limit - current.len();
                    let take = space.min(bytes.len() - offset);
                    current.extend_from_slice(&bytes[offset..offset + take]);
                    offset += take;
                }
            }
            RelayedPiece::Command(cmd) => {
                if cmd.is_empty() {
                    continue;
                }
                if !current.is_empty() && current.len() + cmd.len() > limit {
                    frames.push(std::mem::take(&mut current));
                }
                current.extend_from_slice(&cmd);
                if current.len() >= limit {
                    frames.push(std::mem::take(&mut current));
                }
            }
        }
    }

    if !current.is_empty() {
        frames.push(current);
    }
    frames
}

pub fn split_relayed_frames_default(pieces: Vec<RelayedPiece>) -> Vec<Vec<u8>> {
    split_relayed_frames(pieces, MAX_RELAY_FRAME_BYTES)
}

fn emit_vanished_deletes(
    out: &mut Vec<RelayedPiece>,
    vanished: &[u32],
    has_surviving_orphan_drop: bool,
) {
    for &id in vanished {
        if has_surviving_orphan_drop {
            // Evicting a parent removes relative child placements without
            // deleting the child image; lowercase `d=i` mirrors that before
            // uppercase `d=I` frees the evicted image itself.
            out.push(RelayedPiece::Command(format_delete_id(id, false)));
        }
        out.push(RelayedPiece::Command(format_delete_id(id, true)));
    }
}

fn format_kv_param(cmd: &mut String, key: u8, value: u32) {
    cmd.push(',');
    cmd.push(key as char);
    cmd.push('=');
    if matches!(key, b'z' | b'H' | b'V') {
        let _ = write!(cmd, "{}", value as i32);
    } else {
        let _ = write!(cmd, "{value}");
    }
}

fn format_delete_id(image_id: u32, delete_data: bool) -> Vec<u8> {
    let d = if delete_data { 'I' } else { 'i' };
    format!("\x1b_Ga=d,d={d},i={image_id},q=2\x1b\\").into_bytes()
}

fn format_relayed_delete(parsed: &ParsedHeader<'_>, resolved_id: Option<u32>) -> Option<Vec<u8>> {
    let mut cmd = String::from("\x1b_Ga=d");
    match parsed.delete_action {
        'n' | 'N' => {
            let rid = resolved_id?;
            let d = if parsed.delete_action == 'N' {
                'I'
            } else {
                'i'
            };
            let _ = write!(cmd, ",d={d},i={rid}");
            if let Some(p) = parsed.kv.get(b'p') {
                format_kv_param(&mut cmd, b'p', p);
            }
        }
        'f' | 'F' => {
            let rid = resolved_id?;
            let _ = write!(cmd, ",d={},i={rid}", parsed.delete_action);
            if let Some(r) = parsed.kv.get(b'r') {
                format_kv_param(&mut cmd, b'r', r);
            }
        }
        _ => {
            let _ = write!(cmd, ",d={}", parsed.delete_action);
            for &k in b"ipxyz" {
                if let Some(v) = parsed.kv.get(k) {
                    format_kv_param(&mut cmd, k, v);
                }
            }
        }
    }
    cmd.push_str(",q=2\x1b\\");
    Some(cmd.into_bytes())
}

fn format_relayed_display(image_id: u32, display_tokens: &[(u8, u32)]) -> Vec<u8> {
    let mut cmd = format!("\x1b_Ga=p,i={image_id}");
    for &(k, v) in display_tokens {
        format_kv_param(&mut cmd, k, v);
    }
    cmd.push_str(",q=2\x1b\\");
    cmd.into_bytes()
}

fn format_relayed_anim_control(image_id: u32, parsed: &ParsedHeader<'_>) -> Vec<u8> {
    let mut cmd = format!("\x1b_Ga=a,i={image_id}");
    if let Some(p) = parsed.anim_placement {
        let _ = write!(cmd, ",p={p}");
    }
    if let Some(s) = parsed.anim_action {
        let _ = write!(cmd, ",s={s}");
    }
    if let Some(r) = parsed.anim_frame {
        let _ = write!(cmd, ",r={r}");
    }
    if let Some(z) = parsed.anim_gap {
        let _ = write!(cmd, ",z={z}");
    }
    if let Some(c) = parsed.anim_current_frame {
        let _ = write!(cmd, ",c={c}");
    }
    if let Some(v) = parsed.anim_loops {
        let _ = write!(cmd, ",v={v}");
    }
    cmd.push_str(",q=2\x1b\\");
    cmd.into_bytes()
}

fn format_relayed_anim_compose(image_id: u32, parsed: &ParsedHeader<'_>) -> Vec<u8> {
    const KEYS: &[u8] = b"pcrxywhXYC";
    let mut cmd = format!("\x1b_Ga=c,i={image_id}");
    for &k in KEYS {
        if let Some(v) = parsed.kv.get(k) {
            format_kv_param(&mut cmd, k, v);
        }
    }
    cmd.push_str(",q=2\x1b\\");
    cmd.into_bytes()
}

/// Inspects a relayed graphics command arriving at a local mirror to determine
/// whether it expects an image transmission or animation frame load via a
/// handoff medium (`t=f` or `t=s`), returning `(is_frame, image_id)`.
pub(crate) fn inspect_mirror_handoff(raw_cmd: &[u8]) -> Option<(bool, u32)> {
    let parsed = ParsedHeader::parse(raw_cmd);
    if !parsed.valid_syntax || parsed.image_id == 0 {
        return None;
    }
    if parsed.medium == 'd' {
        return None;
    }
    match parsed.action {
        Action::Transmit | Action::TransmitAndDisplay => Some((false, parsed.image_id)),
        Action::Frame => Some((true, parsed.image_id)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kitty::scanner::{ScanItem, ScanOutput, Scanner};
    use crate::kitty::{KITTY_PER_SCREEN_LIMIT, MIRROR_KITTY_PER_SCREEN_LIMIT};
    use crate::vt::{RenderState, TerminalConfig};

    fn daemon_term(limit: u64) -> Terminal {
        Terminal::new(&TerminalConfig {
            cols: 40,
            rows: 12,
            cell_size_px: (10, 20),
            kitty_image_storage_limit: limit,
            kitty_image_medium_file: true,
            kitty_image_medium_temp_dir: Some(std::env::temp_dir()),
            kitty_image_medium_shared_mem: true,
            ..TerminalConfig::default()
        })
        .unwrap()
    }

    fn mirror_term() -> Terminal {
        Terminal::new(&TerminalConfig {
            cols: 40,
            rows: 12,
            cell_size_px: (10, 20),
            kitty_image_storage_limit: MIRROR_KITTY_PER_SCREEN_LIMIT,
            kitty_image_medium_file: true,
            kitty_image_medium_temp_dir: None,
            kitty_image_medium_shared_mem: false,
            enable_host_callbacks: false,
            ..TerminalConfig::default()
        })
        .unwrap()
    }

    fn relay_stream(
        daemon: &mut Terminal,
        relay: &mut KittyRelay,
        scanner: &mut Scanner,
        store: &RelayStore,
        input: &[u8],
    ) -> Vec<u8> {
        let mut pieces = Vec::new();
        match scanner.scan(input) {
            ScanOutput::Plain(bytes) => {
                daemon.vt_write(bytes);
                pieces.push(RelayedPiece::Text(bytes.to_vec()));
            }
            ScanOutput::Items(items) => {
                for item in items {
                    match item {
                        ScanItem::Text(text) => {
                            daemon.vt_write(&text);
                            pieces.push(RelayedPiece::Text(text));
                        }
                        ScanItem::Command(cmd) => {
                            relay.process_command(daemon, "sess-1", &cmd, store, &mut pieces);
                        }
                        ScanItem::Discarded => {}
                    }
                }
            }
        }
        let mut flat = Vec::new();
        for frame in split_relayed_frames_default(pieces) {
            flat.extend_from_slice(&frame);
        }
        flat
    }

    fn assert_images_match(daemon: &Terminal, mirror: &Terminal) {
        let mut d_imgs = daemon.kitty_graphics_images();
        let mut m_imgs = mirror.kitty_graphics_images();
        d_imgs.sort_by_key(|i| i.id);
        m_imgs.sort_by_key(|i| i.id);
        assert_eq!(d_imgs.len(), m_imgs.len(), "image count mismatch");
        for (d, m) in d_imgs.iter().zip(m_imgs.iter()) {
            assert_eq!(d.id, m.id);
            assert_eq!(d.width, m.width);
            assert_eq!(d.height, m.height);
            assert_eq!(d.frame_count, m.frame_count);
            assert_eq!(d.placement_count, m.placement_count);
            assert_eq!(m.number, 0, "mirror must never receive I= image numbers");
            for frame in 1..=d.frame_count {
                assert_eq!(
                    daemon.kitty_image_frame_pixels(d.id, frame),
                    mirror.kitty_image_frame_pixels(m.id, frame),
                    "frame {frame} pixels mismatch for image {}",
                    d.id
                );
                assert_eq!(
                    daemon.kitty_image_frame_gap_ms(d.id, frame),
                    mirror.kitty_image_frame_gap_ms(m.id, frame),
                    "frame {frame} gap mismatch for image {}",
                    d.id
                );
            }
        }

        let mut d_rs = RenderState::new().unwrap();
        let mut m_rs = RenderState::new().unwrap();
        d_rs.update(daemon).unwrap();
        m_rs.update(mirror).unwrap();
        let mut d_pl = d_rs.collect_image_placements().unwrap();
        let mut m_pl = m_rs.collect_image_placements().unwrap();
        d_pl.sort_by_key(|p| {
            (
                p.z,
                p.image_id,
                p.placement_id,
                p.viewport_row,
                p.viewport_col,
            )
        });
        m_pl.sort_by_key(|p| {
            (
                p.z,
                p.image_id,
                p.placement_id,
                p.viewport_row,
                p.viewport_col,
            )
        });
        assert_eq!(d_pl.len(), m_pl.len(), "placement count mismatch");
        for (dp, mp) in d_pl.iter().zip(m_pl.iter()) {
            assert_eq!(dp.image_id, mp.image_id);
            assert_eq!(dp.placement_id, mp.placement_id);
            assert_eq!(dp.z, mp.z);
            assert_eq!(dp.viewport_col, mp.viewport_col);
            assert_eq!(dp.viewport_row, mp.viewport_row);
            assert_eq!(dp.pixel_width, mp.pixel_width);
            assert_eq!(dp.pixel_height, mp.pixel_height);
            assert_eq!(dp.source_x, mp.source_x);
            assert_eq!(dp.source_y, mp.source_y);
            assert_eq!(dp.source_width, mp.source_width);
            assert_eq!(dp.source_height, mp.source_height);
        }
    }

    #[test]
    fn relay_covers_transmit_replace_display_query_failures_and_chunks() {
        let store = RelayStore::ephemeral().unwrap();
        let mut daemon = daemon_term(KITTY_PER_SCREEN_LIMIT);
        let mut mirror = mirror_term();
        let mut relay = KittyRelay::new();
        let mut scanner = Scanner::new();

        // Query relays nothing.
        let q = format!(
            "\x1b_Ga=q,i=99,s=1,v=1,f=24;{}\x1b\\",
            BASE64.encode([1u8, 2, 3])
        );
        let out = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, q.as_bytes());
        assert!(out.is_empty(), "query must relay nothing");

        // Chunked a=T with m=1 relays nothing until m=0.
        let p1 = BASE64.encode([255u8, 0, 0, 255]);
        let p2 = BASE64.encode([0u8, 255, 0, 255]);
        let chunk1 = format!("\x1b_Ga=T,i=7,f=32,s=2,v=1,c=2,r=1,m=1;{p1}\x1b\\");
        let out1 = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            chunk1.as_bytes(),
        );
        assert!(out1.is_empty(), "unfinished m=1 chunk must relay nothing");

        let chunk2 = format!("\x1b_Gm=0;{p2}\x1b\\");
        let out2 = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            chunk2.as_bytes(),
        );
        assert!(!out2.is_empty());
        mirror.vt_write(&out2);
        assert_images_match(&daemon, &mirror);

        // Replacing image i=7 by ID must NOT emit a delete command.
        let replace = format!(
            "\x1b_Ga=T,i=7,f=32,s=1,v=1;{}\x1b\\",
            BASE64.encode([10u8, 20, 30, 255])
        );
        let out3 = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            replace.as_bytes(),
        );
        let out3_str = String::from_utf8_lossy(&out3);
        assert!(
            !out3_str.contains("a=d"),
            "replacing by ID must not emit a delete: {out3_str}"
        );
        mirror.vt_write(&out3);
        assert_images_match(&daemon, &mirror);

        // Failed chunked replacement deletes old image 7 and must emit a=d,d=I,i=7,q=2.
        let bad_start = format!("\x1b_Ga=t,i=7,f=32,s=2,v=2,m=1;{p1}\x1b\\");
        assert!(relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            bad_start.as_bytes()
        )
        .is_empty());
        // Too few bytes for 2x2 RGBA -> fails and deletes image 7.
        let bad_end = b"\x1b_Gm=0;\x1b\\";
        let out4 = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, bad_end);
        assert_eq!(
            String::from_utf8_lossy(&out4),
            "\x1b_Ga=d,d=I,i=7,q=2\x1b\\"
        );
        mirror.vt_write(&out4);
        assert_images_match(&daemon, &mirror);

        // Failed command on nonexistent image relays nothing.
        let bad_display = b"\x1b_Ga=p,i=999\x1b\\";
        assert!(
            relay_stream(&mut daemon, &mut relay, &mut scanner, &store, bad_display).is_empty()
        );
    }

    #[test]
    fn relay_resolves_image_numbers_and_non_current_animation_frames() {
        let store = RelayStore::ephemeral().unwrap();
        let mut daemon = daemon_term(KITTY_PER_SCREEN_LIMIT);
        let mut mirror = mirror_term();
        let mut relay = KittyRelay::new();
        let mut scanner = Scanner::new();

        // Upload with I=42 (no i=).
        let upload = format!(
            "\x1b_Ga=t,I=42,f=32,s=2,v=1;{}\x1b\\",
            BASE64.encode([10u8, 20, 30, 255, 40, 50, 60, 255])
        );
        let out = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            upload.as_bytes(),
        );
        assert!(!String::from_utf8_lossy(&out).contains("I="));
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);

        // Display via I=42.
        let disp = b"\x1b_Ga=p,I=42,p=3,z=5\x1b\\";
        let out = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, disp);
        assert!(!String::from_utf8_lossy(&out).contains("I="));
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);

        // Add non-current animation frame 2 via I=42 with explicit gap z=120.
        let frame2 = format!(
            "\x1b_Ga=f,I=42,f=32,s=2,v=1,z=120;{}\x1b\\",
            BASE64.encode([1u8, 2, 3, 255, 4, 5, 6, 255])
        );
        let out = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            frame2.as_bytes(),
        );
        assert!(!String::from_utf8_lossy(&out).contains("I="));
        assert!(String::from_utf8_lossy(&out).contains("a=f,"));
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);

        // Add gapless frame 3 via I=42 (z=-1) in chunks.
        let f3a = format!(
            "\x1b_Ga=f,I=42,f=32,s=2,v=1,z=-1,m=1;{}\x1b\\",
            BASE64.encode([7u8, 8, 9, 255])
        );
        let f3b = format!("\x1b_Gm=0;{}\x1b\\", BASE64.encode([11u8, 12, 13, 255]));
        assert!(relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            f3a.as_bytes()
        )
        .is_empty());
        let out = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            f3b.as_bytes(),
        );
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);

        // Compose frame 2 onto frame 3 via a=c,I=42.
        let compose = b"\x1b_Ga=c,I=42,r=2,c=3,w=1,h=1,C=1\x1b\\";
        let out = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, compose);
        assert!(!String::from_utf8_lossy(&out).contains("I="));
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);

        // Animation control a=a,I=42,c=1 (no-op on runnerd's current_index=0, must still relay!).
        let ctrl = b"\x1b_Ga=a,I=42,c=1,s=3,r=1,z=80\x1b\\";
        let out = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, ctrl);
        let ctrl_str = String::from_utf8_lossy(&out);
        assert!(ctrl_str.contains("a=a,i="), "a=a must relay: {ctrl_str}");
        assert!(!ctrl_str.contains("I="));
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);

        // Delete animation frame via a=d,d=f,I=42,r=3.
        let del_f = b"\x1b_Ga=d,d=f,I=42,r=3\x1b\\";
        let out = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, del_f);
        assert!(!String::from_utf8_lossy(&out).contains("I="));
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);

        // Delete placement via a=d,d=n,I=42,p=3 and then data via d=N.
        let del_n = b"\x1b_Ga=d,d=n,I=42,p=3\x1b\\";
        let out = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, del_n);
        assert!(String::from_utf8_lossy(&out).contains("d=i,i="));
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);

        let del_big_n = b"\x1b_Ga=d,d=N,I=42\x1b\\";
        let out = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, del_big_n);
        assert!(String::from_utf8_lossy(&out).contains("d=I,i="));
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);
        assert!(mirror.kitty_graphics_images().is_empty());
    }

    #[test]
    fn relay_emits_eviction_deletes_and_splits_frames_under_one_mib() {
        let store = RelayStore::ephemeral().unwrap();
        // Tiny 24-byte storage limit so a second 16-byte image evicts the first.
        let mut daemon = daemon_term(24);
        let mut mirror = mirror_term();
        let mut relay = KittyRelay::new();
        let mut scanner = Scanner::new();

        let img1 = format!(
            "\x1b_Ga=T,i=1,f=32,s=2,v=2;{}\x1b\\",
            BASE64.encode([1u8; 16])
        );
        let out1 = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            img1.as_bytes(),
        );
        mirror.vt_write(&out1);

        let img2 = format!(
            "\x1b_Ga=T,i=2,f=32,s=2,v=2;{}\x1b\\",
            BASE64.encode([2u8; 16])
        );
        let out2 = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            img2.as_bytes(),
        );
        let out2_str = String::from_utf8_lossy(&out2);
        assert!(
            out2_str.starts_with("\x1b_Ga=d,d=I,i=1,q=2\x1b\\"),
            "evicted image 1 must be deleted before image 2: {out2_str}"
        );
        mirror.vt_write(&out2);
        assert_images_match(&daemon, &mirror);

        // Frame splitter respects limit and never splits a graphics command.
        let pieces = vec![
            RelayedPiece::Text(vec![b'a'; 100]),
            RelayedPiece::Command(b"\x1b_Ga=d,d=I,i=1,q=2\x1b\\".to_vec()),
            RelayedPiece::Text(vec![b'b'; 120]),
        ];
        let frames = split_relayed_frames(pieces, 110);
        assert_eq!(frames.len(), 3);
        assert!(frames.iter().all(|f| f.len() <= 110));
        assert!(frames[1].starts_with(b"\x1b_Ga=d,d=I,i=1,q=2\x1b\\"));
    }

    #[test]
    fn relay_interleaves_display_and_anim_during_chunked_upload_and_rejects_malformed_anim() {
        let store = RelayStore::ephemeral().unwrap();
        let mut daemon = daemon_term(KITTY_PER_SCREEN_LIMIT);
        let mut mirror = mirror_term();
        let mut relay = KittyRelay::new();
        let mut scanner = Scanner::new();

        // Seed stored animated image 1 (2 frames, 1x1 RGBA).
        let red = BASE64.encode([255u8, 0, 0, 255]);
        let blue = BASE64.encode([0u8, 0, 255, 255]);
        let seed = format!(
            "\x1b_Ga=t,i=1,f=32,s=1,v=1;{red}\x1b\\\
             \x1b_Ga=f,i=1,f=32,s=1,v=1,z=50;{blue}\x1b\\\
             \x1b_Ga=a,i=1,r=1,z=50\x1b\\"
        );
        let out = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            seed.as_bytes(),
        );
        mirror.vt_write(&out);
        assert_images_match(&daemon, &mirror);

        // Start a 2-chunk upload of image 2 (1x2 RGBA = 8 bytes -> two 4-byte base64 chunks).
        let chunk1_b64 = BASE64.encode([10u8, 20, 30, 255]);
        let chunk2_b64 = BASE64.encode([40u8, 50, 60, 255]);
        let start_upload = format!("\x1b_Ga=T,i=2,f=32,s=1,v=2,c=2,r=1,m=1;{chunk1_b64}\x1b\\");
        let out_start = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            start_upload.as_bytes(),
        );
        assert!(out_start.is_empty(), "m=1 chunk must not relay yet");
        assert!(daemon.kitty_graphics_has_loading());

        // While image 2 is still uploading, place image 1 and seek/start its animation!
        let interleaved = b"\x1b_Ga=p,i=1,p=9,c=1,r=1\x1b\\\x1b_Ga=a,i=1,c=2\x1b\\";
        let out_interleaved =
            relay_stream(&mut daemon, &mut relay, &mut scanner, &store, interleaved);
        let inter_str = String::from_utf8_lossy(&out_interleaved);
        assert!(
            inter_str.contains("a=p,i=1,p=9"),
            "interleaved a=p must relay while chunked upload is pending: {inter_str}"
        );
        assert!(
            inter_str.contains("a=a,i=1,c=2"),
            "interleaved a=a must relay while chunked upload is pending: {inter_str}"
        );
        assert!(
            daemon.kitty_graphics_has_loading(),
            "interleaved a=p/a=a must leave pending upload intact"
        );
        mirror.vt_write(&out_interleaved);
        assert_images_match(&daemon, &mirror);

        // Malformed/rejected animation controls must relay NOTHING (must not drop bad payload and
        // turn into a valid command on the mirror).
        for bad in [
            &b"\x1b_Ga=a,i=1,s=1;!!!not-base64!!!\x1b\\"[..],
            &b"\x1b_Ga=a,i=1,c=1;!!!not-base64!!!\x1b\\"[..],
            &b"\x1b_Ga=a,i=1,c=2;!!!not-base64!!!\x1b\\"[..],
            &b"\x1b_Ga=a,i=1,s=1,badkey\x1b\\"[..],
            &b"\x1b_Ga=a,i=1,c=notanint\x1b\\"[..],
            &b"\x1b_Ga=a,i=1,s=\x1b\\"[..],
            &b"\x1b_Ga=a,i=1,I=1,c=1\x1b\\"[..],
        ] {
            let out_bad = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, bad);
            assert!(
                out_bad.is_empty(),
                "rejected animation command {:?} must relay nothing, got {:?}",
                String::from_utf8_lossy(bad),
                String::from_utf8_lossy(&out_bad)
            );
        }
        assert_images_match(&daemon, &mirror);

        // Finish image 2's chunked upload; pending display tokens (`a=T,c=2,r=1`) must still apply.
        let finish_upload = format!("\x1b_Gm=0;{chunk2_b64}\x1b\\");
        let out_finish = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            finish_upload.as_bytes(),
        );
        assert!(!daemon.kitty_graphics_has_loading());
        assert!(
            String::from_utf8_lossy(&out_finish).contains("a=T,i=2"),
            "completed chunked upload must retain original a=T display state"
        );
        mirror.vt_write(&out_finish);
        assert_images_match(&daemon, &mirror);
        assert_eq!(
            mirror.kitty_image_pixels(2).map(|p| p.data),
            Some(vec![10, 20, 30, 255, 40, 50, 60, 255])
        );
    }

    #[test]
    fn relay_and_strip_preserve_vt_cancellation_boundary_across_apcs() {
        let store = RelayStore::ephemeral().unwrap();
        let mut daemon = daemon_term(KITTY_PER_SCREEN_LIMIT);
        let mut visible_mirror = mirror_term();
        let mut stripped_mirror = mirror_term();
        let mut relay = KittyRelay::new();
        let mut scanner = Scanner::new();

        // 1. Single burst: `CSI 2` + omitted graphics query + `CY` must print `CY`, not `Y`.
        let single = b"\x1b[2\x1b_Ga=q,i=1,f=32,s=1,v=1;AAAAAA==\x1b\\CY\r\n";
        let relayed = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, single);
        visible_mirror.vt_write(&relayed);
        let stripped = crate::kitty::strip_graphics_commands(&relayed).unwrap_or(relayed.clone());
        stripped_mirror.vt_write(&stripped);

        // 2. Split bursts across omitted query and relayed image transmission.
        let img_b64 = BASE64.encode([255u8, 0, 0, 255]);
        let img_cmd = format!("\x1b_Ga=t,i=5,f=32,s=1,v=1;{img_b64}\x1b\\");
        for burst in [
            &b"\x1b[2"[..],
            &b"\x1b_Ga=q,i=2,f=32,s=1,v=1;AAAAAA==\x1b\\"[..],
            &b"CY\r\n"[..],
            &b"\x1b[2"[..],
            img_cmd.as_bytes(),
            &b"CY\r\n"[..],
            // Unfinished OSC interrupted by an omitted query must still dispatch on all sides.
            &b"\x1b]0;boundary-title"[..],
            &b"\x1b_Ga=q,i=3,f=32,s=1,v=1;AAAAAA==\x1b\\OK"[..],
        ] {
            let out = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, burst);
            visible_mirror.vt_write(&out);
            let s = crate::kitty::strip_graphics_commands(&out).unwrap_or(out);
            stripped_mirror.vt_write(&s);
        }

        let fmt = crate::vt::FormatOptions::default();
        let host_text = String::from_utf8(daemon.format(fmt).unwrap()).unwrap();
        let visible_text = String::from_utf8(visible_mirror.format(fmt).unwrap()).unwrap();
        let stripped_text = String::from_utf8(stripped_mirror.format(fmt).unwrap()).unwrap();
        assert_eq!(host_text, "CY\nCY\nCY\nOK");
        assert_eq!(visible_text, host_text);
        assert_eq!(stripped_text, host_text);
        assert_eq!(daemon.title(), "boundary-title");
        assert_eq!(visible_mirror.title(), "boundary-title");
        assert_eq!(stripped_mirror.title(), "boundary-title");

        // Standalone `strip_graphics_commands` also preserves cancellation boundary.
        let raw_with_img = format!("\x1b[2{img_cmd}CY");
        let solo_stripped = crate::kitty::strip_graphics_commands(raw_with_img.as_bytes()).unwrap();
        let mut solo_term = mirror_term();
        solo_term.vt_write(&solo_stripped);
        assert_eq!(
            String::from_utf8(solo_term.format(fmt).unwrap()).unwrap(),
            "CY"
        );
    }

    #[test]
    fn rejected_interleaved_file_commands_preserve_chunked_display_and_frame_metadata() {
        let store = RelayStore::ephemeral().unwrap();
        let mut daemon = daemon_term(KITTY_PER_SCREEN_LIMIT);
        let mut mirror = mirror_term();
        let mut relay = KittyRelay::new();
        let mut scanner = Scanner::new();

        // Start a chunked a=T upload for image 2 (with display geometry and default C=0 cursor move).
        let c1 = BASE64.encode([255u8, 0, 0]);
        let c2 = BASE64.encode([255u8]);
        let fake_path_b64 = BASE64.encode(b"/nonexistent/ignored-by-rejection");
        let start = format!("\x1b_Ga=T,i=2,f=32,s=1,v=1,c=3,r=2,z=-4,m=1;{c1}\x1b\\");
        // Interleave 1: t=f with mutually exclusive i= and I= (rejected before dispatch in graphics_exec.zig:49).
        let reject_exclusive = format!("\x1b_Ga=t,t=f,i=2,I=3,f=32,s=1,v=1;{fake_path_b64}\x1b\\");
        // Interleave 2: t=f with malformed base64 payload (rejected in Parser.complete).
        let reject_bad_b64 = "\x1b_Ga=t,t=f,i=3,f=32,s=1,v=1;!!!not-base64!!!\x1b\\";
        // Final chunk completes the original a=T for image 2.
        let finish = format!("\x1b_Gm=0;{c2}\x1b\\");

        for burst in [
            start.as_bytes(),
            reject_exclusive.as_bytes(),
            reject_bad_b64.as_bytes(),
            finish.as_bytes(),
        ] {
            let relayed = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, burst);
            mirror.vt_write(&relayed);
        }

        assert_images_match(&daemon, &mirror);
        assert_eq!(
            daemon.cursor_pos(),
            mirror.cursor_pos(),
            "cursor must match after chunked a=T survives rejected interleaved file commands"
        );
        let mut m_rs = RenderState::new().unwrap();
        m_rs.update(&mirror).unwrap();
        let placements = m_rs.collect_image_placements().unwrap();
        assert_eq!(placements.len(), 1);
        assert_eq!(placements[0].image_id, 2);
        assert_eq!(placements[0].grid_cols, 3);
        assert_eq!(placements[0].grid_rows, 2);
        assert_eq!(placements[0].z, -4);

        // Also verify a chunked a=f animation frame upload survives both rejected t=f interleavings.
        let fc1 = BASE64.encode([0u8, 255, 0]);
        let fc2 = BASE64.encode([255u8]);
        let f_start = format!("\x1b_Ga=f,i=2,f=32,s=1,v=1,z=90,X=1,m=1;{fc1}\x1b\\");
        let f_finish = format!("\x1b_Gm=0;{fc2}\x1b\\");
        for burst in [
            f_start.as_bytes(),
            reject_exclusive.as_bytes(),
            reject_bad_b64.as_bytes(),
            f_finish.as_bytes(),
        ] {
            let relayed = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, burst);
            mirror.vt_write(&relayed);
        }
        assert_images_match(&daemon, &mirror);
        assert_eq!(daemon.cursor_pos(), mirror.cursor_pos());
    }

    #[test]
    fn repeated_header_keys_canonicalize_to_last_value_within_frame_cap() {
        let store = RelayStore::ephemeral().unwrap();
        let mut daemon = daemon_term(KITTY_PER_SCREEN_LIMIT);
        let mut mirror = mirror_term();
        let mut relay = KittyRelay::new();
        let mut scanner = Scanner::new();

        // Upload image 1.
        let px = BASE64.encode([10u8, 20, 30, 255]);
        let upload = format!("\x1b_Ga=t,i=1,f=32,s=1,v=1;{px}\x1b\\");
        let out = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            upload.as_bytes(),
        );
        mirror.vt_write(&out);

        // Build a valid placement command > 1.2 MiB with ~300,000 repeated placement keys,
        // ending with the effective values c=4, r=3, z=-7, C=1.
        let mut giant_place = Vec::with_capacity(1_300_000);
        giant_place.extend_from_slice(b"\x1b_Ga=p,i=1");
        for _ in 0..300_000 {
            giant_place.extend_from_slice(b",c=1");
        }
        giant_place.extend_from_slice(b",c=4,r=3,z=-7,C=1\x1b\\");
        assert!(giant_place.len() > MAX_RELAY_FRAME_BYTES);

        let mut pieces = Vec::new();
        match scanner.scan(&giant_place) {
            ScanOutput::Items(items) => {
                for item in items {
                    if let ScanItem::Command(cmd) = item {
                        relay.process_command(&mut daemon, "sess-1", &cmd, &store, &mut pieces);
                    }
                }
            }
            ScanOutput::Plain(_) => panic!("expected graphics items"),
        }
        let frames = split_relayed_frames_default(pieces);
        assert_eq!(frames.len(), 1);
        assert!(
            frames[0].len() <= MAX_RELAY_FRAME_BYTES,
            "canonicalized frame must stay within 1 MiB cap, got {} bytes",
            frames[0].len()
        );
        assert!(
            frames[0].len() < 128,
            "canonicalized placement command should drop duplicate keys, got {} bytes",
            frames[0].len()
        );
        mirror.vt_write(&frames[0]);

        assert_images_match(&daemon, &mirror);
        assert_eq!(daemon.cursor_pos(), mirror.cursor_pos());
        let mut m_rs = RenderState::new().unwrap();
        m_rs.update(&mirror).unwrap();
        let placements = m_rs.collect_image_placements().unwrap();
        assert_eq!(placements.len(), 1);
        assert_eq!(placements[0].grid_cols, 4);
        assert_eq!(placements[0].grid_rows, 3);
        assert_eq!(placements[0].z, -7);

        // Also verify repeated delete keys canonicalize to one effective command under 1 MiB.
        let mut giant_del = Vec::with_capacity(1_200_000);
        giant_del.extend_from_slice(b"\x1b_Ga=d,d=i,i=999");
        for _ in 0..260_000 {
            giant_del.extend_from_slice(b",i=999");
        }
        giant_del.extend_from_slice(b",i=1,d=I\x1b\\");
        assert!(giant_del.len() > MAX_RELAY_FRAME_BYTES);
        let mut del_pieces = Vec::new();
        if let ScanOutput::Items(items) = scanner.scan(&giant_del) {
            for item in items {
                if let ScanItem::Command(cmd) = item {
                    relay.process_command(&mut daemon, "sess-1", &cmd, &store, &mut del_pieces);
                }
            }
        }
        let del_frames = split_relayed_frames_default(del_pieces);
        assert_eq!(del_frames.len(), 1);
        assert!(del_frames[0].len() < 128);
        mirror.vt_write(&del_frames[0]);
        assert_images_match(&daemon, &mirror);
        assert!(mirror.kitty_graphics_images().is_empty());
    }

    #[test]
    fn parser_matches_ghostty_underscores_and_state_dependent_semicolons() {
        let store = RelayStore::ephemeral().unwrap();
        let mut daemon = daemon_term(KITTY_PER_SCREEN_LIMIT);
        let mut mirror = mirror_term();
        let mut relay = KittyRelay::new();
        let mut scanner = Scanner::new();

        // Store two-frame animation on image 10.
        let red = BASE64.encode([255u8, 0, 0, 255]);
        let blue = BASE64.encode([0u8, 0, 255, 255]);
        let setup = format!(
            "\x1b_Ga=t,i=10,f=32,s=1,v=1;{red}\x1b\\\
             \x1b_Ga=f,i=10,f=32,s=1,v=1,z=50,X=1;{blue}\x1b\\"
        );
        let out = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            setup.as_bytes(),
        );
        mirror.vt_write(&out);

        // 1. Interior underscores (Zig 0.17 std.fmt.parseInt) must parse and relay identically.
        let underscore_place = b"\x1b_Ga=p,i=1_0,p=7,c=+2,z=-1_0,C=1\x1b\\";
        let relayed = relay_stream(
            &mut daemon,
            &mut relay,
            &mut scanner,
            &store,
            underscore_place,
        );
        assert!(
            !relayed.is_empty(),
            "a=p,i=1_0,p=7 must relay to mirror when Ghostty accepts it"
        );
        mirror.vt_write(&relayed);
        assert_images_match(&daemon, &mirror);
        let mut m_rs = RenderState::new().unwrap();
        m_rs.update(&mirror).unwrap();
        let placements = m_rs.collect_image_placements().unwrap();
        assert_eq!(placements.len(), 1);
        assert_eq!(placements[0].image_id, 10);
        assert_eq!(placements[0].placement_id, 7);
        assert_eq!(placements[0].grid_cols, 2);
        assert_eq!(placements[0].z, -10);

        // Leading/trailing underscores remain rejected by both Ghostty and the relay.
        for bad in [
            &b"\x1b_Ga=p,i=_10,p=8\x1b\\"[..],
            &b"\x1b_Ga=p,i=10_,p=9\x1b\\"[..],
        ] {
            let relayed_bad = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, bad);
            assert!(relayed_bad.is_empty());
            assert_images_match(&daemon, &mirror);
        }

        // 2. Overlong trailing key (`abcdefghijkl`) enters `control_key_ignore`, where `;` is
        //    ignored and Ghostty rejects the command in `complete()`. When host is on frame 1 and
        //    mirror has ticked to frame 2, the relay must NOT synthesize a seek back to frame 1.
        let run_anim = b"\x1b_Ga=a,i=10,r=1,z=50,v=1,s=3\x1b\\";
        let out_run = relay_stream(&mut daemon, &mut relay, &mut scanner, &store, run_anim);
        mirror.vt_write(&out_run);
        let _ = mirror.kitty_graphics_animation_tick(0);
        let _ = mirror.kitty_graphics_animation_tick(60);
        assert_eq!(
            daemon
                .kitty_image_by_id_or_number(10, 0)
                .unwrap()
                .current_frame,
            1
        );
        assert_eq!(
            mirror
                .kitty_image_by_id_or_number(10, 0)
                .unwrap()
                .current_frame,
            2
        );

        let rejected_seek = b"\x1b_Ga=a,i=10,c=1,abcdefghijkl;\x1b\\";
        let relayed_rejected =
            relay_stream(&mut daemon, &mut relay, &mut scanner, &store, rejected_seek);
        assert!(
            relayed_rejected.is_empty(),
            "rejected overlong-key command must not synthesize an a=a seek: {:?}",
            String::from_utf8_lossy(&relayed_rejected)
        );
        mirror.vt_write(&relayed_rejected);
        assert_eq!(
            mirror
                .kitty_image_by_id_or_number(10, 0)
                .unwrap()
                .current_frame,
            2,
            "mirror frame must stay at 2 after rejected seek command"
        );

        // Contrast: `abcdefghijkl=1;` transitions KeyIgnore -> ValueIgnore -> Data, so Ghostty
        // accepts it and the relay DOES forward the seek to frame 1.
        let accepted_seek = b"\x1b_Ga=a,i=10,c=1,abcdefghijkl=1;\x1b\\";
        let relayed_accepted =
            relay_stream(&mut daemon, &mut relay, &mut scanner, &store, accepted_seek);
        assert!(
            !relayed_accepted.is_empty(),
            "valid ValueIgnore->Data seek command must relay"
        );
        mirror.vt_write(&relayed_accepted);
        assert_eq!(
            mirror
                .kitty_image_by_id_or_number(10, 0)
                .unwrap()
                .current_frame,
            1
        );
    }
}
