use serde::{de::DeserializeOwned, de::Error as _, Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::{
    channel, wire_enum, ErrorCode, ErrorMessage, Extensions, Overview, ProofBytes, SessionStatus,
    TerminalBytes, DEFAULT_HISTORY,
};

#[derive(Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ClientMessage {
    Hello(Hello),
    Overview(OverviewRequest),
    Feed(FeedRequest),
    Follow(MissionRequest),
    Unfollow(MissionRequest),
    Answer(AnswerRequest),
    Post(PostRequest),
    Attach(AttachRequest),
    Input(InputRequest),
    TakeControl(ViewportRequest),
    Viewport(ViewportRequest),
    Detach(SessionRequest),
    StreamPriority(StreamPriorityRequest),
    Ping(PingRequest),
    UploadStart(UploadStartRequest),
    UploadChunk(UploadChunkRequest),
    UploadCancel(UploadCancelRequest),
    TerminalPasteUploads(TerminalPasteUploadsRequest),
    AttachmentFetch(AttachmentFetchRequest),
    InstallationProof(InstallationProofRequest),
    #[serde(untagged)]
    Unknown(UnknownRequest),
    #[serde(untagged)]
    Action(Box<super::ActionRequest>),
}

impl std::fmt::Debug for ClientMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientMessage")
            .field("id", &self.id())
            .finish_non_exhaustive()
    }
}
impl ClientMessage {
    pub fn id(&self) -> Option<u64> {
        Some(match self {
            Self::Hello(_) => return None,
            Self::Overview(r) => r.id,
            Self::Feed(r) => r.id,
            Self::Follow(r) | Self::Unfollow(r) => r.id,
            Self::Answer(r) => r.id,
            Self::Post(r) => r.id,
            Self::Attach(r) => r.id,
            Self::Input(r) => r.id,
            Self::TakeControl(r) | Self::Viewport(r) => r.id,
            Self::Detach(r) => r.id,
            Self::StreamPriority(r) => r.id,
            Self::Ping(r) => r.id,
            Self::UploadStart(r) => r.id,
            Self::UploadChunk(r) => r.id,
            Self::UploadCancel(r) => r.id,
            Self::TerminalPasteUploads(r) => r.id,
            Self::AttachmentFetch(r) => r.id,
            Self::InstallationProof(r) => r.id,
            Self::Unknown(r) => r.id,
            Self::Action(r) => r.id(),
        })
    }
    pub fn set_id(&mut self, value: u64) {
        match self {
            Self::Hello(_) => {}
            Self::Overview(r) => r.id = value,
            Self::Feed(r) => r.id = value,
            Self::Follow(r) | Self::Unfollow(r) => r.id = value,
            Self::Answer(r) => r.id = value,
            Self::Post(r) => r.id = value,
            Self::Attach(r) => r.id = value,
            Self::Input(r) => r.id = value,
            Self::TakeControl(r) | Self::Viewport(r) => r.id = value,
            Self::Detach(r) => r.id = value,
            Self::StreamPriority(r) => r.id = value,
            Self::Ping(r) => r.id = value,
            Self::UploadStart(r) => r.id = value,
            Self::UploadChunk(r) => r.id = value,
            Self::UploadCancel(r) => r.id = value,
            Self::TerminalPasteUploads(r) => r.id = value,
            Self::AttachmentFetch(r) => r.id = value,
            Self::InstallationProof(r) => r.id = value,
            Self::Unknown(r) => r.id = value,
            Self::Action(r) => r.set_id(value),
        }
    }
}

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "type")]
    kind: String,
}

impl ClientMessage {
    /// Decode a browser message, preserving a readable request ID in a `badRequest` error.
    pub fn decode(bytes: &[u8]) -> Result<Self, Box<ErrorMessage>> {
        let value = serde_json::from_slice(bytes)
            .map_err(|_| Self::bad_request(None, "A companion message must be valid JSON."))?;
        Self::decode_value(value)
    }

    fn bad_request(id: Option<u64>, message: &str) -> Box<ErrorMessage> {
        Box::new(ErrorMessage {
            version_gate: None,
            worktree_error: None,
            id,
            code: ErrorCode::BadRequest,
            message: message.into(),
            versions: None,
        })
    }

    fn decode_value(value: Value) -> Result<Self, Box<ErrorMessage>> {
        if !value.is_object() {
            return Err(Self::bad_request(
                None,
                "A companion message must be a JSON object.",
            ));
        }
        let id = value.get("id").and_then(Value::as_u64);
        let header: Header = serde_json::from_value(value.clone())
            .map_err(|_| Self::bad_request(id, "A companion message requires a string type."))?;
        let id = if header.kind == "hello" { None } else { id };
        if header.kind != "hello" && id.is_none() {
            return Err(Self::bad_request(None, "A request requires a numeric id."));
        }
        // Dispatch only after reading the envelope, so malformed known requests cannot become unknown.
        macro_rules! decode {
            ($variant:ident $(, $field:ident: $ty:ty => $expected:literal)* $(,)?) => {{
                let mut body = value;
                body.as_object_mut().unwrap().remove("type");
                Deserialize::deserialize(&body)
                    .map(Self::$variant)
                    .map_err(|_| {
                        let problem: Option<String> = None;
                        $(let problem = problem.or_else(|| field_problem::<$ty>(
                            &body, stringify!($field), $expected,
                        ));)*
                        Self::bad_request(id, &format!("{}: {}", header.kind,
                            problem.unwrap_or_else(|| "invalid request fields.".into())))
                    })
            }};
        }
        match header.kind.as_str() {
            "hello" => decode!(Hello, versions: Vec<u32> => "an array of unsigned 32-bit integers",
                client: String => "a string", build: String => "a string"),
            "overview" => decode!(Overview),
            "feed" => {
                if let Some(include_all) = value.get("includeAll") {
                    if !include_all.is_boolean() {
                        return Err(Self::bad_request(
                            id,
                            "feed: field includeAll must be a boolean.",
                        ));
                    }
                }
                decode!(Feed, mission: String => "a string",
                    before: Option<String> => "a string or null", limit: u32 => "an unsigned 32-bit integer")
            }
            "follow" => decode!(Follow, mission: String => "a string"),
            "unfollow" => decode!(Unfollow, mission: String => "a string"),
            "answer" => {
                if let Some(note) = value.get("note") {
                    if !note.is_null() && !note.is_string() {
                        return Err(Self::bad_request(
                            id,
                            "answer: field note must be a string or null.",
                        ));
                    }
                }
                decode!(Answer, mission: String => "a string",
                    question: String => "a string", text: String => "a string")
            }
            "post" => {
                if let Some(uploads) = value.get("uploads") {
                    if serde_json::from_value::<Vec<String>>(uploads.clone()).is_err() {
                        return Err(Self::bad_request(
                            id,
                            "post: field uploads must be an array of strings.",
                        ));
                    }
                }
                decode!(Post, mission: String => "a string",
                    to: Vec<String> => "an array of strings", text: String => "a string")
            }
            "attach" => decode!(Attach, session: String => "a string",
                cols: u16 => "an unsigned 16-bit integer", rows: u16 => "an unsigned 16-bit integer",
                cellWidth: Option<u16> => "an unsigned 16-bit integer or null",
                cellHeight: Option<u16> => "an unsigned 16-bit integer or null",
                control: ControlMode => "a string", history: Option<u32> => "an unsigned 32-bit integer or null",
                resume: Option<u64> => "an unsigned 64-bit integer or null",
                graphics: Option<TerminalGraphicsMode> => "a string or null"),
            "input" => decode!(Input, session: String => "a string",
                data: TerminalBytes => "standard padded base64"),
            "takeControl" => decode!(TakeControl, session: String => "a string",
                cols: u16 => "an unsigned 16-bit integer", rows: u16 => "an unsigned 16-bit integer",
                cellWidth: Option<u16> => "an unsigned 16-bit integer or null",
                cellHeight: Option<u16> => "an unsigned 16-bit integer or null"),
            "viewport" => decode!(Viewport, session: String => "a string",
                cols: u16 => "an unsigned 16-bit integer", rows: u16 => "an unsigned 16-bit integer",
                cellWidth: Option<u16> => "an unsigned 16-bit integer or null",
                cellHeight: Option<u16> => "an unsigned 16-bit integer or null"),
            "detach" => decode!(Detach, session: String => "a string"),
            "streamPriority" => {
                let message = decode!(StreamPriority,
                    focused: Vec<String> => "an array of strings",
                    visible: Vec<String> => "an array of strings")?;
                if let Self::StreamPriority(ref request) = message {
                    if request.focused.len() > super::STREAM_PRIORITY_MAX_SESSIONS {
                        return Err(Self::bad_request(
                            id,
                            "streamPriority: field focused must contain at most 256 entries.",
                        ));
                    }
                    if request.visible.len() > super::STREAM_PRIORITY_MAX_SESSIONS {
                        return Err(Self::bad_request(
                            id,
                            "streamPriority: field visible must contain at most 256 entries.",
                        ));
                    }
                }
                Ok(message)
            }
            "ping" => decode!(Ping),
            "uploadStart" => decode!(UploadStart, name: String => "a string",
                size: u64 => "an unsigned 64-bit integer",
                mediaType: Option<String> => "a string or null",
                terminalSession: Option<String> => "a string or null"),
            "uploadChunk" => decode!(UploadChunk, uploadId: String => "a string",
                offset: u64 => "an unsigned 64-bit integer",
                data: TerminalBytes => "standard padded base64"),
            "uploadCancel" => decode!(UploadCancel, uploadId: String => "a string"),
            "terminalPasteUploads" => decode!(TerminalPasteUploads,
                session: String => "a string",
                uploads: Vec<String> => "an array of strings"),
            "attachmentFetch" => decode!(AttachmentFetch,
                mission: String => "a string",
                eventId: String => "a string",
                index: u32 => "an unsigned 32-bit integer",
                variant: AttachmentFetchVariant => "thumbnail or original",
                offset: u64 => "an unsigned 64-bit integer",
                maxBytes: Option<u32> => "an unsigned 32-bit integer or null"),
            "installationProof" => {
                let Some(raw_proof) = value.get("proof") else {
                    return Err(Self::bad_request(
                        id,
                        "installationProof: missing field proof.",
                    ));
                };
                let Some(encoded) = raw_proof.as_str() else {
                    return Err(Self::bad_request(
                        id,
                        "installationProof: field proof must be standard padded base64.",
                    ));
                };
                if encoded.len() != channel::INSTALLATION_PROOF_REQUEST_BASE64_LEN {
                    return Err(Self::bad_request(
                        id,
                        "installationProof: field proof must be a 96-byte installation proof.",
                    ));
                }
                decode!(
                    InstallationProof,
                    proof: ProofBytes<{ channel::INSTALLATION_PROOF_REQUEST_LEN }> => "standard padded base64"
                )
            }
            name if super::ActionRequest::NAMES.contains(&name) => {
                serde_json::from_value(value.clone())
                    .map(Self::Action)
                    .map_err(|_| {
                        Self::bad_request(
                            id,
                            &format!(
                                "{}: {}",
                                header.kind,
                                super::ActionRequest::field_problem(name, &value)
                                    .unwrap_or_else(|| "invalid request fields.".into())
                            ),
                        )
                    })
            }
            _ => serde_json::from_value(value)
                .map(Self::Unknown)
                .map_err(|_| Self::bad_request(id, "The unknown request envelope is invalid.")),
        }
    }
}

pub(super) fn field_problem<T: DeserializeOwned>(
    body: &Value,
    field: &str,
    expected: &str,
) -> Option<String> {
    let value = body.get(field);
    if serde_json::from_value::<T>(value.cloned().unwrap_or(Value::Null)).is_ok() {
        None
    } else if value.is_none() {
        Some(format!("missing field {field}."))
    } else {
        Some(format!("field {field} must be {expected}."))
    }
}

impl<'de> Deserialize<'de> for ClientMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::decode_value(Value::deserialize(deserializer)?)
            .map_err(|error| D::Error::custom(error.message))
    }
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum HostMessage {
    Welcome(Welcome),
    Result(ResultMessage),
    Error(ErrorMessage),
    Overview(Overview),
    Status(StatusPush),
    FeedAppended(FeedAppended),
    Snapshot(Snapshot),
    Output(Output),
    Graphics(TerminalGraphics),
    Resized(Resized),
    Closed(Closed),
    Clipboard(ClipboardPush),
    Pong(Pong),
    Closing(Closing),
    #[serde(untagged)]
    Unknown(UnknownPush),
}

impl std::fmt::Debug for HostMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostMessage([redacted])")
    }
}

impl<'de> Deserialize<'de> for HostMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if !value.is_object() {
            return Err(D::Error::custom(
                "A companion message must be a JSON object.",
            ));
        }
        let header: Header = serde_json::from_value(value.clone()).map_err(D::Error::custom)?;
        macro_rules! decode {
            ($variant:ident) => {{
                let mut body = value;
                body.as_object_mut().unwrap().remove("type");
                serde_json::from_value(body)
                    .map(Self::$variant)
                    .map_err(D::Error::custom)
            }};
        }
        match header.kind.as_str() {
            "welcome" => decode!(Welcome),
            "result" => decode!(Result),
            "error" => decode!(Error),
            "overview" => decode!(Overview),
            "status" => decode!(Status),
            "feedAppended" => decode!(FeedAppended),
            "snapshot" => decode!(Snapshot),
            "output" => decode!(Output),
            "graphics" => decode!(Graphics),
            "resized" => decode!(Resized),
            "closed" => decode!(Closed),
            "clipboard" => decode!(Clipboard),
            "pong" => decode!(Pong),
            "closing" => decode!(Closing),
            _ => serde_json::from_value(value)
                .map(Self::Unknown)
                .map_err(D::Error::custom),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub versions: Vec<u32>,
    pub client: String,
    pub build: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    pub version: u32,
    pub name: String,
    pub runner_version: String,
    pub platform: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan: Option<crate::remote::DirectEndpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale: Option<crate::remote::DirectEndpoint>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverviewRequest {
    pub id: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedRequest {
    pub id: u64,
    pub mission: String,
    pub before: Option<String>,
    pub limit: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_all: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissionRequest {
    pub id: u64,
    pub mission: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerRequest {
    pub id: u64,
    pub mission: String,
    pub question: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostRequest {
    pub id: u64,
    pub mission: String,
    pub to: Vec<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uploads: Vec<String>,
}

wire_enum!(ControlMode, IfFree, { Take => "take", IfFree => "ifFree", Observe => "observe" });
wire_enum!(TerminalGraphicsMode, None, { None => "none", Static => "static" });

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachRequest {
    pub id: u64,
    pub session: String,
    pub cols: u16,
    pub rows: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_width: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_height: Option<u16>,
    pub control: ControlMode,
    pub history: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphics: Option<TerminalGraphicsMode>,
}

impl AttachRequest {
    pub fn history_lines(&self) -> u32 {
        self.history.unwrap_or(DEFAULT_HISTORY)
    }

    pub fn clamped_size(&self) -> (u16, u16) {
        (self.cols.clamp(20, 512), self.rows.clamp(8, 256))
    }

    pub fn clamped_cell_size(&self) -> (u16, u16) {
        crate::protocol::terminal::normalize_cell_size(
            self.cell_width.unwrap_or(0),
            self.cell_height.unwrap_or(0),
        )
        .unwrap_or((0, 0))
    }

    pub fn wants_static_graphics(&self) -> bool {
        self.graphics
            .as_ref()
            .is_some_and(|mode| mode.effective() == TerminalGraphicsMode::Static)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputRequest {
    pub id: u64,
    pub session: String,
    pub data: TerminalBytes,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportRequest {
    pub id: u64,
    pub session: String,
    pub cols: u16,
    pub rows: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_width: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_height: Option<u16>,
}

impl ViewportRequest {
    pub fn clamped_size(&self) -> (u16, u16) {
        (self.cols.clamp(20, 512), self.rows.clamp(8, 256))
    }

    pub fn clamped_cell_size(&self) -> (u16, u16) {
        crate::protocol::terminal::normalize_cell_size(
            self.cell_width.unwrap_or(0),
            self.cell_height.unwrap_or(0),
        )
        .unwrap_or((0, 0))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRequest {
    pub id: u64,
    pub session: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamPriorityRequest {
    pub id: u64,
    pub focused: Vec<String>,
    pub visible: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PingRequest {
    pub id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadStartRequest {
    pub id: u64,
    pub name: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_session: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadChunkRequest {
    pub id: u64,
    pub upload_id: String,
    pub offset: u64,
    pub data: TerminalBytes,
}

impl std::fmt::Debug for UploadChunkRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadChunkRequest")
            .field("id", &self.id)
            .field("upload_id", &self.upload_id)
            .field("offset", &self.offset)
            .field("bytes", &self.data.0.len())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadCancelRequest {
    pub id: u64,
    pub upload_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalPasteUploadsRequest {
    pub id: u64,
    pub session: String,
    pub uploads: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadStartResult {
    pub upload_id: String,
    pub chunk_size: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalPasteUploadsResult {
    pub count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AttachmentFetchVariant {
    Thumbnail,
    Original,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentFetchRequest {
    pub id: u64,
    pub mission: String,
    pub event_id: String,
    pub index: u32,
    pub variant: AttachmentFetchVariant,
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u32>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentFetchResult {
    pub total_bytes: u64,
    pub offset: u64,
    pub data: TerminalBytes,
    pub eof: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
}

impl std::fmt::Debug for AttachmentFetchResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentFetchResult")
            .field("total_bytes", &self.total_bytes)
            .field("offset", &self.offset)
            .field("bytes", &self.data.0.len())
            .field("eof", &self.eof)
            .field("media_type", &self.media_type)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationProofRequest {
    pub id: u64,
    pub proof: ProofBytes<{ channel::INSTALLATION_PROOF_REQUEST_LEN }>,
}

impl std::fmt::Debug for InstallationProofRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstallationProofRequest")
            .field("id", &self.id)
            .field("proof", &"[redacted]")
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationProofResult {
    pub reply: ProofBytes<{ channel::INSTALLATION_PROOF_REPLY_LEN }>,
}

impl InstallationProofResult {
    pub fn decode_value(value: &Value) -> Result<Self, &'static str> {
        let Some(encoded) = value.get("reply").and_then(Value::as_str) else {
            return Err("Invalid installation proof reply.");
        };
        if encoded.len() != channel::INSTALLATION_PROOF_REPLY_BASE64_LEN {
            return Err("Invalid installation proof reply.");
        }
        serde_json::from_value(value.clone()).map_err(|_| "Invalid installation proof reply.")
    }
}

impl std::fmt::Debug for InstallationProofResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstallationProofResult")
            .field("reply", &"[redacted]")
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FeedAttachmentKind {
    Image,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedAttachment {
    pub index: u32,
    pub kind: FeedAttachmentKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default)]
    pub missing: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pong {
    pub id: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnknownRequest {
    #[serde(rename = "type")]
    pub request_type: String,
    pub id: u64,
    #[serde(flatten)]
    pub extensions: Extensions,
}

impl UnknownRequest {
    pub fn response(&self) -> HostMessage {
        HostMessage::Error(ErrorMessage {
            version_gate: None,
            worktree_error: None,
            id: Some(self.id),
            code: ErrorCode::UnknownRequest,
            message: "The host does not serve that request.".into(),
            versions: None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnknownPush {
    #[serde(rename = "type")]
    pub push_type: String,
    #[serde(flatten)]
    pub extensions: Extensions,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultMessage {
    pub id: u64,
    pub result: Value,
}

impl std::fmt::Debug for ResultMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResultMessage")
            .field("id", &self.id)
            .field("result", &"[redacted]")
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPush {
    pub session: String,
    #[serde(flatten)]
    pub status: SessionStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedPage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    pub entries: Vec<FeedEntry>,
    pub before: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedAppended {
    pub mission: String,
    pub entries: Vec<FeedEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedEntry {
    pub id: String,
    pub ts: String,
    pub from: String,
    pub to: Vec<String>,
    #[serde(flatten)]
    pub content: FeedContent,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

pub use crate::model::QuestionOutcome;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuestionUpdateStatus {
    Dismissed,
    Reopened,
    Withdrawn,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FeedContent {
    Message {
        text: String,
        #[serde(rename = "attachmentCount", default, skip_serializing_if = "is_zero")]
        attachment_count: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<FeedAttachment>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        question: Option<String>,
    },
    Ask {
        question: String,
        prompt: String,
        choices: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<QuestionOutcome>,
    },
    QuestionUpdate {
        question: String,
        status: QuestionUpdateStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asker: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
    },
    Answer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        question: String,
        text: String,
    },
    Signal {
        signal: String,
        payload: Value,
    },
    #[serde(untagged)]
    Unknown(Value),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub session: String,
    pub seq: u64,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub cell_width: u16,
    #[serde(default)]
    pub cell_height: u16,
    pub data: TerminalBytes,
    pub more: bool,
    #[serde(default)]
    pub preceding_char: Option<char>,
    #[serde(default)]
    pub unfinished_len: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub graphics: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub session: String,
    pub seq: u64,
    pub data: TerminalBytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalScreen {
    Primary,
    Alternate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalImageFormat {
    Png,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalImagePlacement {
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub placement_id: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub source_x: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub source_y: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub source_width: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub source_height: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub cell_x_offset: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub cell_y_offset: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub columns: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub rows: u32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub z: i32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub virtual_placement: bool,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub parent_id: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub parent_placement_id: u32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub horizontal_offset: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub vertical_offset: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TerminalGraphicsDelete {
    All,
    #[serde(rename_all = "camelCase")]
    ById {
        image_id: u32,
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        placement_id: u32,
    },
    #[serde(rename_all = "camelCase")]
    ByNumber {
        image_number: u32,
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        placement_id: u32,
    },
    AtCursor,
    #[serde(rename_all = "camelCase")]
    AtCell {
        x: u32,
        y: u32,
    },
    #[serde(rename_all = "camelCase")]
    AtCellZ {
        x: u32,
        y: u32,
        z: i32,
    },
    #[serde(rename_all = "camelCase")]
    IdRange {
        first: u32,
        last: u32,
    },
    #[serde(rename_all = "camelCase")]
    Column {
        x: u32,
    },
    #[serde(rename_all = "camelCase")]
    Row {
        y: u32,
    },
    #[serde(rename_all = "camelCase")]
    ZIndex {
        z: i32,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum TerminalGraphicsOp {
    #[serde(rename_all = "camelCase")]
    Image {
        transfer_id: u64,
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        image_id: u32,
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        image_number: u32,
        format: TerminalImageFormat,
        width: u32,
        height: u32,
        total_bytes: u32,
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        offset: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        more: bool,
        data: TerminalBytes,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placement: Option<TerminalImagePlacement>,
    },
    #[serde(rename_all = "camelCase")]
    Place {
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        image_id: u32,
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        image_number: u32,
        placement: TerminalImagePlacement,
    },
    #[serde(rename_all = "camelCase")]
    Delete {
        selector: TerminalGraphicsDelete,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        free_data: bool,
    },
}

impl std::fmt::Debug for TerminalGraphicsOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Image {
                transfer_id,
                image_id,
                image_number,
                format,
                width,
                height,
                total_bytes,
                offset,
                more,
                data,
                placement,
            } => f
                .debug_struct("Image")
                .field("transfer_id", transfer_id)
                .field("image_id", image_id)
                .field("image_number", image_number)
                .field("format", format)
                .field("width", width)
                .field("height", height)
                .field("total_bytes", total_bytes)
                .field("offset", offset)
                .field("more", more)
                .field("bytes", &data.0.len())
                .field("placement", placement)
                .finish(),
            Self::Place {
                image_id,
                image_number,
                placement,
            } => f
                .debug_struct("Place")
                .field("image_id", image_id)
                .field("image_number", image_number)
                .field("placement", placement)
                .finish(),
            Self::Delete {
                selector,
                free_data,
            } => f
                .debug_struct("Delete")
                .field("selector", selector)
                .field("free_data", free_data)
                .finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalGraphics {
    pub session: String,
    pub seq: u64,
    pub screen: TerminalScreen,
    #[serde(flatten)]
    pub op: TerminalGraphicsOp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resized {
    pub session: String,
    pub seq: u64,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub cell_width: u16,
    #[serde(default)]
    pub cell_height: u16,
    pub controller: Controller,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Controller {
    You,
    Desktop,
    Browser {
        name: String,
    },
    None,
    #[serde(untagged)]
    Unknown(Value),
}

impl Controller {
    pub fn effective(&self) -> Self {
        match self {
            Self::Unknown(_) => Self::None,
            known => known.clone(),
        }
    }
}

wire_enum!(ClosedReason, Unknown, {
    Exited => "exited", Stopped => "stopped", Archived => "archived", Unknown => "unknown",
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Closed {
    pub session: String,
    pub reason: ClosedReason,
}

wire_enum!(ClosingReason, Unknown, {
    Paused => "paused",
    RouteDisabled => "routeDisabled",
    Unknown => "unknown",
});

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Closing {
    pub reason: ClosingReason,
}

/// A piece of an OSC 52 write by the program in an attached terminal.
/// `target` is `clipboard` or `selection`; `offset` is the byte offset of
/// `text` in the whole write, and `more` is set on every piece but the last.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardPush {
    pub session: String,
    pub target: String,
    pub text: String,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub more: bool,
}

impl std::fmt::Debug for ClipboardPush {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardPush")
            .field("session", &self.session)
            .field("target", &self.target)
            .field("offset", &self.offset)
            .field("more", &self.more)
            .finish_non_exhaustive()
    }
}
