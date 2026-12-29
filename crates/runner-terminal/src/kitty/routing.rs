use super::{ScanItem, MAX_RELAY_FRAME_BYTES};
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine as _,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Transmit,
    TransmitAndDisplay,
    Query,
    Display,
    Delete,
    Frame,
    AnimationControl,
    AnimationCompose,
}

#[derive(Debug)]
pub(super) struct ParsedHeader<'a> {
    pub(super) payload: Option<&'a [u8]>,
    pub(super) action: Action,
    pub(super) medium: char,
    pub(super) kv: KvTable,
}

#[derive(Clone, Debug)]
pub(super) struct KvTable {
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

    pub(super) fn get(&self, key: u8) -> Option<u32> {
        Self::index(key).and_then(|idx| self.values[idx])
    }

    fn put(&mut self, key: u8, value: u32) {
        if let Some(idx) = Self::index(key) {
            self.values[idx] = Some(value);
        }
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
    pub(super) fn parse(raw_cmd: &'a [u8]) -> Option<Self> {
        let mut parsed = Self {
            payload: None,
            action: Action::Transmit,
            medium: 'd',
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
                        let val = parse_kv_value(current_key, &val_buf[..val_len])?;
                        parsed.kv.put(current_key, val);
                        val_len = 0;
                        key_len = 0;
                        state = KvState::Key;
                    }
                    b';' => {
                        let val = parse_kv_value(current_key, &val_buf[..val_len])?;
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
            KvState::Key | KvState::KeyIgnore => return None,
            KvState::Value => {
                let val = parse_kv_value(current_key, &val_buf[..val_len])?;
                parsed.kv.put(current_key, val);
            }
            KvState::ValueIgnore | KvState::Data => {}
        }

        let action = parsed.kv.get(b'a').unwrap_or(u32::from(b't'));
        parsed.action = match u8::try_from(action).ok()? {
            b't' => Action::Transmit,
            b'T' => Action::TransmitAndDisplay,
            b'q' => Action::Query,
            b'p' => Action::Display,
            b'd' => {
                if let Some(selector) = parsed.kv.get(b'd') {
                    let selector = u8::try_from(selector).ok()?.to_ascii_lowercase();
                    if !b"aincfpqrxyz".contains(&selector) {
                        return None;
                    }
                }
                Action::Delete
            }
            b'f' => Action::Frame,
            b'a' => Action::AnimationControl,
            b'c' => Action::AnimationCompose,
            _ => return None,
        };

        if matches!(
            parsed.action,
            Action::Transmit | Action::TransmitAndDisplay | Action::Frame | Action::Query
        ) {
            if let Some(v) = parsed.kv.get(b't') {
                match u8::try_from(v) {
                    Ok(c @ (b'd' | b'f' | b't' | b's')) => parsed.medium = c as char,
                    _ => return None,
                }
            }
            if parsed.kv.get(b'o').is_some_and(|v| v != u32::from(b'z')) {
                return None;
            }
        }

        Some(parsed)
    }

    fn cleanup(&self) {
        if !matches!(self.medium, 's' | 't') {
            return;
        }
        let Some(payload) = self.payload.filter(|data| data.len() <= 8192) else {
            return;
        };
        let decoder = if payload.ends_with(b"=") {
            STANDARD
        } else {
            STANDARD_NO_PAD
        };
        let Ok(name) = decoder.decode(payload) else {
            return;
        };
        if self.medium == 's' {
            #[cfg(unix)]
            if !name.is_empty() && name.len() <= 255 && name != b"/" {
                if let Ok(name) = std::ffi::CString::new(name) {
                    unsafe {
                        libc::shm_unlink(name.as_ptr());
                    }
                }
            }
            return;
        }
        #[cfg(unix)]
        let path = std::path::Path::new(
            <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&name),
        );
        #[cfg(not(unix))]
        let path = match std::str::from_utf8(&name) {
            Ok(s) => std::path::Path::new(s),
            Err(_) => return,
        };
        if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return;
        }
        let Ok(path) = path.canonicalize() else {
            return;
        };
        if !path
            .file_name()
            .is_some_and(|f| f.to_string_lossy().contains("tty-graphics-protocol"))
        {
            return;
        }
        let dirs = [
            std::env::temp_dir(),
            #[cfg(unix)]
            "/tmp".into(),
            #[cfg(unix)]
            "/dev/shm".into(),
        ];
        if dirs
            .iter()
            .any(|dir| dir.canonicalize().is_ok_and(|dir| path.starts_with(dir)))
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub enum RemoteBatchItem {
    Text(Vec<u8>),
    Graphics(runner_core::protocol::terminal::RawStaticGraphicsFrame),
}

#[derive(Default)]
pub struct GraphicsBatch {
    pub owner: Vec<Vec<u8>>,
    pub text: Vec<u8>,
    pub remote: Vec<RemoteBatchItem>,
    pub fence: Option<bool>,
    pub remaining: std::vec::IntoIter<ScanItem>,
}

impl GraphicsBatch {
    pub(crate) fn append(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if self
                .owner
                .last()
                .is_none_or(|v| v.len() == MAX_RELAY_FRAME_BYTES)
            {
                self.owner.push(Vec::new());
            }
            let frame = self.owner.last_mut().unwrap();
            let count = bytes.len().min(MAX_RELAY_FRAME_BYTES - frame.len());
            frame.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
        }
    }

    pub(crate) fn append_remote_text(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let need_new = match self.remote.last() {
                Some(RemoteBatchItem::Text(buf)) => buf.len() == MAX_RELAY_FRAME_BYTES,
                _ => true,
            };
            if need_new {
                self.remote.push(RemoteBatchItem::Text(Vec::new()));
            }
            let Some(RemoteBatchItem::Text(buf)) = self.remote.last_mut() else {
                unreachable!()
            };
            let count = bytes.len().min(MAX_RELAY_FRAME_BYTES - buf.len());
            buf.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
        }
    }

    pub(crate) fn append_remote_graphics(
        &mut self,
        frame: runner_core::protocol::terminal::RawStaticGraphicsFrame,
    ) {
        self.remote.push(RemoteBatchItem::Graphics(frame));
    }
}

#[derive(Default)]
pub(crate) struct GraphicsRouting {
    owner: Option<u64>,
    pending_load_moves_cursor: [Option<bool>; 2],
}

impl GraphicsRouting {
    pub(crate) fn command(
        &mut self,
        owner: Option<u64>,
        screen: usize,
        cmd: &[u8],
    ) -> Option<bool> {
        if self.owner != owner {
            self.owner = owner;
            self.pending_load_moves_cursor = [None; 2];
        }
        let header = ParsedHeader::parse(cmd)?;
        if owner.is_none() {
            header.cleanup();
            return None;
        }
        let get = |k| header.kv.get(k).unwrap_or(0);
        let may_reply = get(b'q') < 2;
        let intermediate = header.medium == 'd'
            && get(b'm') > 0
            && matches!(
                header.action,
                Action::Transmit | Action::TransmitAndDisplay | Action::Frame
            );
        // Ghostty rejects conflicting IDs before dispatch, leaving any upload intact.
        if get(b'i') > 0 && get(b'I') > 0 {
            return (may_reply && !intermediate).then_some(false);
        }
        let moves = get(b'C') != 1 && get(b'U') == 0 && get(b'P') == 0;
        let pending = &mut self.pending_load_moves_cursor[screen];
        let report_cursor = match header.action {
            Action::Transmit | Action::TransmitAndDisplay | Action::Frame => {
                if header.medium != 'd' {
                    *pending = None;
                }
                let advance = pending
                    .take()
                    .unwrap_or(header.action == Action::TransmitAndDisplay && moves);
                if intermediate {
                    *pending = Some(advance);
                    return None;
                }
                advance
            }
            Action::Display => moves,
            Action::Delete => {
                *pending = None;
                false
            }
            _ => false,
        };
        (report_cursor || may_reply).then_some(report_cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitty_fences_follow_load_screen_and_placement_flags() {
        let mut routing = GraphicsRouting::default();
        let owner = Some(1);
        for cmd in [
            b"a=T,q=2,C=1".as_slice(),
            b"a=p,q=2,U=1",
            b"a=p,q=2,P=10",
            b"a=f,q=2",
            b"a=c,q=2",
            b"a=a,q=2",
            b"a=T,C=1,q=2,t=s",
        ] {
            assert_eq!(routing.command(owner, 0, cmd), None);
        }
        assert_eq!(routing.command(owner, 0, b"a=q,q=1"), Some(false));
        assert_eq!(routing.command(owner, 0, b"a=T,m=1"), None);
        assert_eq!(routing.command(owner, 1, b"m=0,q=2"), None);
        assert_eq!(routing.command(owner, 0, b"m=1,q=2"), None);
        assert_eq!(routing.command(owner, 0, b"m=0,q=2"), Some(true));
        for reset in [b"a=d,q=2".as_slice(), b"a=t,t=f,q=2"] {
            assert_eq!(routing.command(owner, 0, b"a=T,m=1"), None);
            assert_eq!(routing.command(owner, 0, reset), None);
            assert_eq!(routing.command(owner, 0, b"m=0,q=2"), None);
        }
        assert_eq!(routing.command(owner, 0, b"a=T,m=1"), None);
        assert_eq!(routing.command(Some(2), 0, b"m=0,q=2"), None);
        assert_eq!(routing.command(Some(2), 0, b"a=T,t=t,m=1,q=2"), Some(true));
        assert_eq!(routing.command(None, 0, b"a=q"), None);
    }

    #[test]
    fn kitty_invalid_headers_preserve_chunked_cursor_movement() {
        let mut routing = GraphicsRouting::default();
        let mut command = |cmd: &[u8]| routing.command(Some(1), 0, cmd);
        assert_eq!(command(b"a=T,m=2"), None);
        for invalid in [
            b"garbage".as_slice(),
            b"a=t,t=x",
            b"a=d,d=9",
            b"a=d,d=353",
            b"a=d,d=b",
            b"a=t,o=x",
            b"a=x",
            b"a=T,i=1,I=2,q=2",
        ] {
            assert_eq!(command(invalid), None, "{invalid:?}");
        }
        assert_eq!(command(b"m=0,q=3"), Some(true));
        assert_eq!(command(b"a=q,q=3"), None);
        for selector in b"aAiInNcCfFpPqQrRxXyYzZ" {
            assert_eq!(command(b"a=T,m=1"), None);
            assert_eq!(
                command(&[b'a', b'=', b'd', b',', b'd', b'=', *selector]),
                Some(false)
            );
            assert_eq!(command(b"m=0,q=2"), None);
        }
    }

    #[test]
    fn kitty_detached_cleanup_validates_one_shot_media() {
        let mut routing = GraphicsRouting::default();
        let mut send = |medium: &str, bytes: &[u8]| {
            let raw = format!("a=T,f=32,i=1,s=1,v=1,t={medium};{}", STANDARD.encode(bytes));
            assert_eq!(routing.command(None, 0, raw.as_bytes()), None);
        };
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("tty-graphics-protocol-ok");
        let ordinary = temp.path().join("keep");
        std::fs::write(&file, b"test").unwrap();
        std::fs::write(&ordinary, b"test").unwrap();
        send("t", ordinary.as_os_str().as_encoded_bytes());
        send("f", file.as_os_str().as_encoded_bytes());
        send("t,t=f", file.as_os_str().as_encoded_bytes());
        assert!(ordinary.exists() && file.exists());
        #[cfg(unix)]
        {
            let link = temp.path().join("tty-graphics-protocol-symlink");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            send("t", link.as_os_str().as_encoded_bytes());
            assert!(link.exists() && file.exists());
            let name = crate::kitty::transport::write_shm_object(b"test").unwrap();
            send("s", format!("{name}\0ignored").as_bytes());
            send("s", name.as_bytes());
            assert!(crate::kitty::transport::shm_consumed(&name));
        }
        send("t", file.as_os_str().as_encoded_bytes());
        assert!(!file.exists());

        // kitten icat omits base64 padding in its media probes.
        for path in [file.clone(), file.with_extension("x")] {
            std::fs::write(&path, b"test").unwrap();
            let encoded = STANDARD_NO_PAD.encode(path.as_os_str().as_encoded_bytes());
            let raw = format!("a=q,f=24,t=t,s=1,v=1,i=2;{encoded}");
            assert_eq!(routing.command(None, 0, raw.as_bytes()), None);
            assert!(!path.exists());
        }
    }
}
