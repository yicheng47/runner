use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

mod actions;
pub mod channel;
mod messages;
mod overview;
mod status;
pub use actions::*;
pub use messages::*;
pub use overview::*;
pub use status::*;

pub const VERSION: u32 = 1;
pub const TERMINAL_RESUME_FEATURE: &str = "terminalResume";
pub const TERMINAL_OBSERVE_FEATURE: &str = "terminalObserve";
pub const CREWLESS_MISSION_START_FEATURE: &str = "crewlessMissionStart";
pub const START_CHAT_PROMPT_FEATURE: &str = "startChatPrompt";
pub const CREATE_TAB_FEATURE: &str = "createTab";
pub const ARCHIVE_WITH_MISSIONS_FEATURE: &str = "archiveWithMissions";
pub const FEED_INCLUDE_ALL_FEATURE: &str = "feedIncludeAll";
pub const ANSWER_NOTE_FEATURE: &str = "answerNote";
pub const UPLOAD_FEATURE: &str = "upload";
pub const TERMINAL_PASTE_UPLOADS_FEATURE: &str = "terminalPasteUploads";
pub const POST_ATTACHMENTS_FEATURE: &str = "postAttachments";
pub const TERMINAL_PRIORITY_FEATURE: &str = "terminalPriority";
pub const TERMINAL_GRAPHICS_FEATURE: &str = "terminalGraphics";
pub const INSTALLATION_PROOF_FEATURE: &str = "installationProofV1";
pub const MAX_MESSAGE_SIZE: usize = 1024 * 1024;
pub const TERMINAL_CHUNK_SIZE: usize = 32 * 1024;
pub const STREAM_PRIORITY_MAX_SESSIONS: usize = 256;
pub const DEFAULT_HISTORY: u32 = 1_000;

/// Maximum width or height (in pixels) of a static image carried over Companion v1.
pub const REMOTE_GRAPHICS_MAX_DIMENSION: u32 = 4096;
/// Maximum decoded RGBA byte size per static image (16 MiB).
pub const REMOTE_GRAPHICS_MAX_DECODED_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum encoded PNG payload size per static image (2 MiB).
pub const REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum retained decoded image memory per screen on a remote mirror (32 MiB).
pub const REMOTE_GRAPHICS_MAX_RETAINED_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum queued graphics bytes per remote terminal stream (4 MiB).
pub const REMOTE_GRAPHICS_QUEUE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Steady per-stream transfer budget for remote static graphics (4 MiB/s).
pub const REMOTE_GRAPHICS_RATE_BYTES_PER_SEC: usize = 4 * 1024 * 1024;
/// Maximum retained static images per screen on a remote mirror.
pub const REMOTE_GRAPHICS_MAX_IMAGES: usize = 64;
/// Maximum active static placements per screen on a remote mirror.
pub const REMOTE_GRAPHICS_MAX_PLACEMENTS: usize = 256;

pub type Extensions = Map<String, Value>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalBytes(pub Vec<u8>);

impl Serialize for TerminalBytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for TerminalBytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        STANDARD
            .decode(String::deserialize(deserializer)?)
            .map(Self)
            .map_err(D::Error::custom)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProofBytes<const N: usize>(pub [u8; N]);

impl<const N: usize> std::fmt::Debug for ProofBytes<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

impl<const N: usize> Serialize for ProofBytes<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(self.0))
    }
}

impl<'de, const N: usize> Deserialize<'de> for ProofBytes<N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        let expected_len = N.div_ceil(3) * 4;
        if encoded.len() != expected_len {
            return Err(D::Error::custom("invalid proof length"));
        }
        let decoded = STANDARD
            .decode(&encoded)
            .map_err(|_| D::Error::custom("invalid proof base64"))?;
        let bytes: [u8; N] = decoded
            .try_into()
            .map_err(|_| D::Error::custom("invalid proof length"))?;
        if STANDARD.encode(bytes) != encoded {
            return Err(D::Error::custom("non-canonical proof base64"));
        }
        Ok(Self(bytes))
    }
}

pub fn terminal_chunks(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.chunks(TERMINAL_CHUNK_SIZE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionRange {
    pub min: u32,
    pub max: u32,
}

impl VersionRange {
    pub fn negotiate(self, offered: &[u32]) -> Result<u32, Box<ErrorMessage>> {
        offered
            .iter()
            .copied()
            .filter(|version| (self.min..=self.max).contains(version))
            .max()
            .ok_or_else(|| {
                Box::new(ErrorMessage {
                    version_gate: None,
                    worktree_error: None,
                    id: None,
                    code: ErrorCode::UnsupportedVersion,
                    message: "No supported companion protocol version in common.".into(),
                    versions: Some(self),
                })
            })
    }
}

// Preserve future enum values on the wire while giving consumers an explicit fallback.
macro_rules! wire_enum {
    ($name:ident, $fallback:ident, {$($variant:ident => $wire:literal),+ $(,)?}) => {
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $wire)] $variant,)+
            #[serde(untagged)]
            Unrecognized(String),
        }

        impl $name {
            pub fn effective(&self) -> Self {
                match self {
                    Self::Unrecognized(_) => Self::$fallback,
                    known => known.clone(),
                }
            }
        }
    };
}
pub(crate) use wire_enum;

wire_enum!(ErrorCode, Failed, {
    UnsupportedVersion => "unsupportedVersion", BadRequest => "badRequest",
    UnknownRequest => "unknownRequest", NotFound => "notFound",
    NotRunning => "notRunning", Failed => "failed",
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorMessage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_gate: Option<crate::protocol::RuntimeVersionGate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_error: Option<crate::protocol::WorktreeError>,
    pub id: Option<u64>,
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub versions: Option<VersionRange>,
}

#[cfg(test)]
mod tests;
