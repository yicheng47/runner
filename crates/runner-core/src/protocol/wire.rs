use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

use super::terminal::{InputEvent, TerminalSnapshot};
use super::{ClientEvent, Request, Response};

pub const MAX_FRAME: usize = 64 * 1024 * 1024;
pub const TERMINAL_CHUNK: usize = 64 * 1024;
pub const HELLO: u8 = 1;
pub const WELCOME: u8 = 2;
pub const MISMATCH: u8 = 3;
pub const SHUTDOWN: u8 = 4;
pub const REQUEST: u8 = 5;
pub const RESPONSE: u8 = 6;
pub const EVENT: u8 = 7;
pub const ATTACH: u8 = 8;
pub const SNAPSHOT: u8 = 9;
pub const OUTPUT: u8 = 10;
pub const RESIZED: u8 = 11;
pub const RESYNC: u8 = 12;
pub const INPUT: u8 = 13;
pub const RESIZE: u8 = 14;
pub const TERMINAL_CLOSED: u8 = 15;
pub const ATTACH_ERROR: u8 = 16;
pub const DETACH: u8 = 17;
pub const SNAPSHOT_DATA: u8 = 18;
pub const REQUEST_ERROR: u8 = 19;
pub const TYPED_INPUT: u8 = 20;
pub const SNAPSHOT_ERROR: u8 = 21;
pub const GRAPHICS_SYNC: u8 = 22;
pub const GRAPHICS_ACK: u8 = 23;
pub const TERMINAL_GRAPHICS: u8 = 24;
pub const PROTOCOL_MISMATCH: &str =
    "Runner CLI and daemon use different client protocols. Restart Runner and retry.";

/// JSON metadata appended to `SNAPSHOT` header frames alongside the binary fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotHeaderMeta {
    #[serde(default)]
    pub graphics_owner: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_graphics: bool,
    pub controller: super::terminal::TerminalController,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub title_stack: Vec<Option<String>>,
}

#[derive(Serialize, Deserialize)]
pub struct RequestError {
    pub id: u64,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hello {
    pub exe_sha256: String,
    pub client: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Welcome {
    pub exe_sha256: String,
    pub pid: u32,
    pub started_at: String,
    #[serde(default)]
    pub app_clients: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shutdown {
    pub stop_sessions: bool,
    /// A replacing app's stop, which runnerd refuses while an app is connected.
    #[serde(default)]
    pub takeover: bool,
}
pub const TAKEOVER_REFUSED: &str = "daemon/takeover-refused";
#[derive(Serialize, Deserialize)]
pub struct Call {
    pub id: u64,
    pub request: Request,
}
#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub id: u64,
    pub response: Response,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Event {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<ClientEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lagged: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct Frame {
    pub kind: u8,
    pub payload: Vec<u8>,
}
impl Frame {
    pub fn json(kind: u8, value: &impl Serialize) -> io::Result<Self> {
        Ok(Self {
            kind,
            payload: serde_json::to_vec(value)?,
        })
    }
    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> io::Result<T> {
        Ok(serde_json::from_slice(&self.payload)?)
    }
    pub fn check_size(&self) -> io::Result<usize> {
        Self::check_len(self.payload.len() + 1)
    }
    fn check_len(len: usize) -> io::Result<usize> {
        if len > MAX_FRAME {
            return Err(invalid(&format!(
                "frame too large ({:.1} MB, limit {} MB)",
                len as f64 / (1024 * 1024) as f64,
                MAX_FRAME / (1024 * 1024)
            )));
        }
        Ok(len)
    }
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let len = self.check_size()?;
        let mut bytes = Vec::with_capacity(len + 4);
        bytes.extend_from_slice(&(len as u32).to_le_bytes());
        bytes.push(self.kind);
        bytes.extend_from_slice(&self.payload);
        Ok(bytes)
    }
    pub fn write(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&self.encode()?)
    }
    pub fn read(reader: &mut impl Read) -> io::Result<Self> {
        let mut header = [0; 4];
        reader.read_exact(&mut header)?;
        let len = u32::from_le_bytes(header) as usize;
        if !(1..=MAX_FRAME).contains(&len) {
            return Err(invalid("invalid frame length"));
        }
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes)?;
        Ok(Self {
            kind: bytes[0],
            payload: bytes[1..].to_vec(),
        })
    }
}
pub fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub struct Binary<'a>(pub &'a [u8]);
impl<'a> Binary<'a> {
    pub fn take(&mut self, count: usize) -> io::Result<&'a [u8]> {
        if self.0.len() < count {
            return Err(invalid("short terminal frame"));
        }
        let (head, tail) = self.0.split_at(count);
        self.0 = tail;
        Ok(head)
    }
    pub fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub fn input_event(&mut self) -> io::Result<&'a [u8]> {
        let len = self.u32()? as usize;
        self.take(len)
    }
    pub fn string(&mut self) -> io::Result<String> {
        let len = self.u16()? as usize;
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| invalid("invalid session id"))
    }
}
pub fn session_payload(id: &str) -> io::Result<Vec<u8>> {
    let len = u16::try_from(id.len()).map_err(|_| invalid("session id too long"))?;
    let mut payload = len.to_le_bytes().to_vec();
    payload.extend_from_slice(id.as_bytes());
    Ok(payload)
}
pub fn typed_input(id: &str, input: &InputEvent, bytes: &[u8]) -> io::Result<Frame> {
    let mut payload = session_payload(id)?;
    let base = Frame::check_len(1 + payload.len() + 4 + bytes.len())?;
    let event = serde_json::to_vec(input)?;
    Frame::check_len(base.saturating_add(event.len()))?;
    let len = u32::try_from(event.len()).map_err(|_| invalid("input event too large"))?;
    payload.reserve(4 + event.len() + bytes.len());
    payload.extend_from_slice(&len.to_le_bytes());
    payload.extend_from_slice(&event);
    payload.extend_from_slice(bytes);
    Ok(Frame {
        kind: TYPED_INPUT,
        payload,
    })
}
pub fn numbered(kind: u8, id: u64) -> Frame {
    Frame {
        kind,
        payload: id.to_le_bytes().to_vec(),
    }
}
pub fn snapshot_header(id: u64, subscriber: u64, snapshot: &TerminalSnapshot) -> Frame {
    let mut frame = numbered(SNAPSHOT, id);
    frame.payload.extend_from_slice(&subscriber.to_le_bytes());
    frame.payload.extend_from_slice(&snapshot.seq.to_le_bytes());
    match snapshot.activity {
        Some(activity) => {
            frame.payload.push(1);
            frame
                .payload
                .extend_from_slice(&activity.output_seq.to_le_bytes());
            frame
                .payload
                .extend_from_slice(&activity.tui_ready_seq.to_le_bytes());
            frame
                .payload
                .extend_from_slice(&activity.first_paint_seq.to_le_bytes());
            frame
                .payload
                .extend_from_slice(&activity.paint_seq.to_le_bytes());
        }
        None => frame.payload.push(0),
    }
    let format_tag = match snapshot.format {
        super::terminal::SnapshotFormat::Vt => 0u8,
        super::terminal::SnapshotFormat::GhosttyBinary => 1u8,
    };
    frame.payload.push(if snapshot.unavailable {
        format_tag | 0x80
    } else {
        format_tag
    });
    frame
        .payload
        .extend_from_slice(&snapshot.cols.to_le_bytes());
    frame
        .payload
        .extend_from_slice(&snapshot.rows.to_le_bytes());
    frame
        .payload
        .extend_from_slice(&snapshot.cell_width.to_le_bytes());
    frame
        .payload
        .extend_from_slice(&snapshot.cell_height.to_le_bytes());
    frame
        .payload
        .extend_from_slice(&(snapshot.unfinished_len as u64).to_le_bytes());
    frame.payload.extend_from_slice(
        &snapshot
            .preceding_char
            .map(u32::from)
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    let meta = SnapshotHeaderMeta {
        graphics_owner: snapshot.graphics_owner,
        remote_graphics: snapshot.remote_graphics,
        controller: snapshot.controller.clone(),
        title_stack: snapshot.title_stack.clone(),
    };
    frame.payload.extend(serde_json::to_vec(&meta).unwrap());
    frame
}

#[derive(Serialize, Deserialize)]
struct TerminalGraphicsMeta {
    screen: crate::companion::TerminalScreen,
    op: TerminalGraphicsMetaOp,
}

#[derive(Serialize, Deserialize)]
enum TerminalGraphicsMetaOp {
    PutImage {
        image_id: u32,
        image_number: u32,
        width: u32,
        height: u32,
        placement: Option<crate::companion::TerminalImagePlacement>,
    },
    Place {
        image_id: u32,
        image_number: u32,
        placement: crate::companion::TerminalImagePlacement,
    },
    Delete {
        selector: crate::companion::TerminalGraphicsDelete,
        free_data: bool,
    },
}

pub fn terminal_graphics(
    id: u64,
    seq: u64,
    graphics: &super::terminal::StaticGraphicsFrame,
) -> io::Result<Frame> {
    use super::terminal::StaticGraphicsOp;
    let (meta_op, png_bytes): (TerminalGraphicsMetaOp, &[u8]) = match &graphics.op {
        StaticGraphicsOp::PutImage {
            image_id,
            image_number,
            width,
            height,
            png,
            placement,
        } => (
            TerminalGraphicsMetaOp::PutImage {
                image_id: *image_id,
                image_number: *image_number,
                width: *width,
                height: *height,
                placement: placement.clone(),
            },
            png.as_slice(),
        ),
        StaticGraphicsOp::Place {
            image_id,
            image_number,
            placement,
        } => (
            TerminalGraphicsMetaOp::Place {
                image_id: *image_id,
                image_number: *image_number,
                placement: placement.clone(),
            },
            &[],
        ),
        StaticGraphicsOp::Delete {
            selector,
            free_data,
        } => (
            TerminalGraphicsMetaOp::Delete {
                selector: selector.clone(),
                free_data: *free_data,
            },
            &[],
        ),
    };
    let meta = serde_json::to_vec(&TerminalGraphicsMeta {
        screen: graphics.screen,
        op: meta_op,
    })?;
    let meta_len = u32::try_from(meta.len()).map_err(|_| invalid("graphics metadata too large"))?;
    let total_payload = 8 + 8 + 4 + meta.len() + png_bytes.len();
    Frame::check_len(1 + total_payload)?;
    let mut payload = Vec::with_capacity(total_payload);
    payload.extend_from_slice(&id.to_le_bytes());
    payload.extend_from_slice(&seq.to_le_bytes());
    payload.extend_from_slice(&meta_len.to_le_bytes());
    payload.extend_from_slice(&meta);
    payload.extend_from_slice(png_bytes);
    Ok(Frame {
        kind: TERMINAL_GRAPHICS,
        payload,
    })
}

pub fn decode_terminal_graphics(
    binary: &mut Binary<'_>,
) -> io::Result<(u64, super::terminal::StaticGraphicsFrame)> {
    use super::terminal::{StaticGraphicsFrame, StaticGraphicsOp};
    let seq = binary.u64()?;
    let meta_len = binary.u32()? as usize;
    let meta_bytes = binary.take(meta_len)?;
    let meta: TerminalGraphicsMeta = serde_json::from_slice(meta_bytes)?;
    let op = match meta.op {
        TerminalGraphicsMetaOp::PutImage {
            image_id,
            image_number,
            width,
            height,
            placement,
        } => {
            if binary.0.len() > crate::companion::REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES {
                return Err(invalid("remote terminal image payload exceeds limit"));
            }
            StaticGraphicsOp::PutImage {
                image_id,
                image_number,
                width,
                height,
                png: binary.0.to_vec().into(),
                placement,
            }
        }
        TerminalGraphicsMetaOp::Place {
            image_id,
            image_number,
            placement,
        } => StaticGraphicsOp::Place {
            image_id,
            image_number,
            placement,
        },
        TerminalGraphicsMetaOp::Delete {
            selector,
            free_data,
        } => StaticGraphicsOp::Delete {
            selector,
            free_data,
        },
    };
    Ok((
        seq,
        StaticGraphicsFrame {
            screen: meta.screen,
            op,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_input_keeps_encoded_bytes_separate_and_rejects_truncation() {
        for bytes in [b"\x1b[200~\x00\xff\x1b[201~".as_slice(), b""] {
            let event = InputEvent::Paste {
                text: "\x1b".into(),
            };
            let frame = typed_input("α", &event, bytes).unwrap();
            assert_eq!(frame.kind, TYPED_INPUT);
            let mut binary = Binary(&frame.payload);
            assert_eq!(binary.string().unwrap(), "α");
            assert_eq!(
                serde_json::from_slice::<InputEvent>(binary.input_event().unwrap()).unwrap(),
                event
            );
            assert_eq!(binary.0, bytes);
            for end in 0..frame.payload.len() - bytes.len() {
                let mut truncated = Binary(&frame.payload[..end]);
                assert!(truncated
                    .string()
                    .and_then(|_| truncated.input_event())
                    .is_err());
            }
        }
    }

    #[test]
    fn typed_input_limit_includes_kind_session_and_event() {
        let event = InputEvent::Paste { text: "x".into() };
        let overhead = typed_input("id", &event, &[]).unwrap().payload.len() + 1;
        let bytes = vec![0; MAX_FRAME - overhead + 1];
        assert_eq!(
            typed_input("id", &event, &bytes[1..])
                .unwrap()
                .check_size()
                .unwrap(),
            MAX_FRAME
        );
        assert!(typed_input("id", &event, &bytes).is_err());
    }

    #[test]
    fn frame_size_limit_includes_kind_and_excludes_length_prefix() {
        let mut frame = Frame {
            kind: REQUEST,
            payload: vec![0; MAX_FRAME],
        };
        frame.payload.pop();
        assert_eq!(frame.check_size().unwrap(), MAX_FRAME);
        assert_eq!(frame.encode().unwrap().len(), MAX_FRAME + 4);
        frame.payload.push(0);
        let error = frame.check_size().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "frame too large (64.0 MB, limit 64 MB)");
        assert_eq!(frame.encode().unwrap_err().to_string(), error.to_string());
    }
    #[test]
    fn stable_handshake_ignores_new_fields_and_frames_round_trip() {
        let hello: Hello =
            serde_json::from_str(r#"{"exe_sha256":"hash","client":"app","future":true}"#).unwrap();
        let frame = Frame::json(HELLO, &hello).unwrap();
        let decoded = Frame::read(&mut frame.encode().unwrap().as_slice()).unwrap();
        assert_eq!(decoded.decode::<Hello>().unwrap().client, "app");
        assert!(Frame::read(&mut [0; 4].as_slice()).is_err());
    }

    #[test]
    fn terminal_graphics_and_snapshot_remote_graphics_flag_round_trip() {
        use super::super::terminal::{StaticGraphicsFrame, StaticGraphicsOp};
        use crate::companion::{TerminalGraphicsDelete, TerminalImagePlacement, TerminalScreen};

        let snapshot = TerminalSnapshot {
            remote_graphics: true,
            cols: 80,
            rows: 24,
            ..Default::default()
        };
        let hdr = snapshot_header(7, 9, &snapshot);
        assert_eq!(hdr.kind, SNAPSHOT);
        let json_start = hdr.payload.iter().position(|&b| b == b'{').unwrap();
        let meta: SnapshotHeaderMeta = serde_json::from_slice(&hdr.payload[json_start..]).unwrap();
        assert!(meta.remote_graphics);
        assert!(!meta.graphics_owner);

        for graphics in [
            StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 49408,
                    image_number: 0,
                    width: 1,
                    height: 1,
                    png: vec![0x89, b'P', b'N', b'G'].into(),
                    placement: Some(TerminalImagePlacement {
                        columns: 6,
                        rows: 3,
                        ..Default::default()
                    }),
                },
            },
            StaticGraphicsFrame {
                screen: TerminalScreen::Alternate,
                op: StaticGraphicsOp::Place {
                    image_id: 0,
                    image_number: 12,
                    placement: TerminalImagePlacement {
                        placement_id: 3,
                        z: -1,
                        ..Default::default()
                    },
                },
            },
            StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::ById {
                        image_id: 49408,
                        placement_id: 0,
                    },
                    free_data: true,
                },
            },
        ] {
            let frame = terminal_graphics(7, 55, &graphics).unwrap();
            assert_eq!(frame.kind, TERMINAL_GRAPHICS);
            let mut bin = Binary(&frame.payload);
            assert_eq!(bin.u64().unwrap(), 7);
            let (seq, decoded) = decode_terminal_graphics(&mut bin).unwrap();
            assert_eq!(seq, 55);
            assert_eq!(decoded, graphics);
        }
    }
}
