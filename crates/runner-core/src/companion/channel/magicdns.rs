use super::{
    body, frame,
    handshake::{derive_public_key, HandshakeContext, HandshakeOperation, NoiseKeys},
    Kind, Reject, MAX_FRAME,
};
use serde::{Deserialize, Serialize};
use snow::{Builder, HandshakeState, TransportState};
use std::fmt;

pub const TAILSCALE_PAIR_PATTERN: &str = "Noise_XX_25519_ChaChaPoly_SHA256";
pub const TAILSCALE_PAIR_DOMAIN: &[u8] = b"runner-tailscale-pair";
pub const TAILSCALE_PAIR_VERSION: u8 = 1;

pub const PRE_HELLO_REJECT_MAGIC: [u8; 2] = [b'X', 0x01];

const MAX_PROLOGUE_ID_LEN: usize = 1024;
const MAX_POLICY_REVISION_JSON_LEN: usize = 256;
const MAX_BOOT_EPOCH_LEN: usize = 64;
const MAX_PREVIEW_PAYLOAD_LEN: usize = 2048;
const MAX_HOST_NAME_LEN: usize = 128;
const MAX_DEVICE_NAME_LEN: usize = 64;
const NOISE_XX_MSG1_LEN: usize = 32;
// Preview never writes message 3 (the initiator static key is never used or sent),
// so snow's builder only needs a placeholder static key to initialize Noise_XX.
const PREVIEW_UNUSED_INITIATOR_STATIC: [u8; 32] = [0x42; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TailscalePairOp {
    Preview = 1,
    Confirm = 2,
}

impl TailscalePairOp {
    pub fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Preview),
            2 => Some(Self::Confirm),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailscaleRejectReason {
    Disabled,
    Revoked,
    PolicyChanged,
    Unavailable,
    BadHandshake,
}

impl TailscaleRejectReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Revoked => "revoked",
            Self::PolicyChanged => "policyChanged",
            Self::Unavailable => "unavailable",
            Self::BadHandshake => "badHandshake",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "disabled" => Some(Self::Disabled),
            "revoked" => Some(Self::Revoked),
            "policyChanged" => Some(Self::PolicyChanged),
            "unavailable" => Some(Self::Unavailable),
            "badHandshake" => Some(Self::BadHandshake),
            _ => None,
        }
    }

    pub fn frame(self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(1 + self.as_str().len());
        payload.push(TAILSCALE_PAIR_VERSION);
        payload.extend_from_slice(self.as_str().as_bytes());
        frame(Kind::TailscalePairReject, &payload)
    }

    pub fn parse_frame(bytes: &[u8]) -> Option<Self> {
        let payload = body(bytes, Kind::TailscalePairReject).ok()?;
        if payload.first().copied() != Some(TAILSCALE_PAIR_VERSION) {
            return None;
        }
        let reason = std::str::from_utf8(&payload[1..]).ok()?;
        Self::parse(reason)
    }
}

pub fn encode_pre_hello_reject(reason: TailscaleRejectReason) -> Vec<u8> {
    let raw = reason.as_str().as_bytes();
    let mut out = Vec::with_capacity(2 + raw.len());
    out.extend_from_slice(&PRE_HELLO_REJECT_MAGIC);
    out.extend_from_slice(raw);
    out
}

pub fn decode_pre_hello_reject(bytes: &[u8]) -> Option<TailscaleRejectReason> {
    if bytes.len() < 3 || bytes[..2] != PRE_HELLO_REJECT_MAGIC {
        return None;
    }
    let reason = std::str::from_utf8(&bytes[2..]).ok()?;
    TailscaleRejectReason::parse(reason)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscalePolicyRevision {
    pub boot_epoch: String,
    pub generation: u64,
}

impl TailscalePolicyRevision {
    pub fn validate(&self) -> Result<(), Reject> {
        if self.boot_epoch.is_empty()
            || self.boot_epoch.len() > MAX_BOOT_EPOCH_LEN
            || !self
                .boot_epoch
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || self.generation == 0
        {
            return Err(Reject::BadHandshake);
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct TailscalePairPrologue {
    pub operation: TailscalePairOp,
    pub tailnet_stable_id: String,
    pub host_node_id: String,
    pub client_node_id: String,
    pub owner_user_id: u64,
}

impl TailscalePairPrologue {
    pub fn encode(&self) -> Result<Vec<u8>, Reject> {
        validate_prologue_id(&self.tailnet_stable_id)?;
        validate_prologue_id(&self.host_node_id)?;
        validate_prologue_id(&self.client_node_id)?;
        if self.owner_user_id == 0 || self.host_node_id == self.client_node_id {
            return Err(Reject::BadHandshake);
        }
        let total = TAILSCALE_PAIR_DOMAIN.len()
            + 2
            + (2 + self.tailnet_stable_id.len())
            + (2 + self.host_node_id.len())
            + (2 + self.client_node_id.len())
            + 8;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(TAILSCALE_PAIR_DOMAIN);
        out.push(TAILSCALE_PAIR_VERSION);
        out.push(self.operation as u8);
        push_u16_str(&mut out, &self.tailnet_stable_id)?;
        push_u16_str(&mut out, &self.host_node_id)?;
        push_u16_str(&mut out, &self.client_node_id)?;
        out.extend_from_slice(&self.owner_user_id.to_be_bytes());
        Ok(out)
    }
}

fn validate_prologue_id(value: &str) -> Result<(), Reject> {
    if value.is_empty()
        || value.len() > MAX_PROLOGUE_ID_LEN
        || value.len() > u16::MAX as usize
        || value.chars().any(|c| c.is_control())
    {
        return Err(Reject::BadHandshake);
    }
    Ok(())
}

fn push_u16_str(out: &mut Vec<u8>, value: &str) -> Result<(), Reject> {
    let len = u16::try_from(value.len()).map_err(|_| Reject::BadHandshake)?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscalePreviewPayload {
    pub host_name: String,
    pub platform: String,
    pub runner_version: String,
    pub policy_revision: TailscalePolicyRevision,
}

impl TailscalePreviewPayload {
    fn sanitized(mut self) -> Result<Self, Reject> {
        self.policy_revision.validate()?;
        self.host_name = sanitize_display_string(&self.host_name, MAX_HOST_NAME_LEN)?;
        self.platform = sanitize_display_string(&self.platform, 32)?;
        self.runner_version = sanitize_display_string(&self.runner_version, 64)?;
        Ok(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleConfirmReplyPayload {
    pub host_name: String,
    pub policy_revision: TailscalePolicyRevision,
}

impl TailscaleConfirmReplyPayload {
    fn sanitized(mut self) -> Result<Self, Reject> {
        self.policy_revision.validate()?;
        self.host_name = sanitize_display_string(&self.host_name, MAX_HOST_NAME_LEN)?;
        Ok(self)
    }
}

#[derive(Serialize, Deserialize)]
struct TailscaleConfirmClientPayload {
    name: String,
}

fn sanitize_display_string(raw: &str, max_len: usize) -> Result<String, Reject> {
    if raw.len() > max_len {
        return Err(Reject::BadHandshake);
    }
    let clean: String = raw.chars().filter(|c| !c.is_control()).collect();
    if clean.trim().is_empty() || clean.len() > max_len {
        return Err(Reject::BadHandshake);
    }
    Ok(clean)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailscalePairOpen<'a> {
    Preview {
        noise_msg1: &'a [u8],
    },
    Confirm {
        expected_revision: TailscalePolicyRevision,
        noise_msg1: &'a [u8],
    },
}

/// Inspects a `Kind::TailscalePair` opener frame without allocating Noise state.
pub fn parse_tailscale_pair_open(bytes: &[u8]) -> Result<TailscalePairOpen<'_>, Reject> {
    let payload = body(bytes, Kind::TailscalePair)?;
    if payload.len() < 2 {
        return Err(Reject::BadHandshake);
    }
    if payload[0] != TAILSCALE_PAIR_VERSION {
        return Err(Reject::BadHandshake);
    }
    match TailscalePairOp::from_byte(payload[1]).ok_or(Reject::BadHandshake)? {
        TailscalePairOp::Preview => {
            let noise_msg1 = &payload[2..];
            if noise_msg1.len() != NOISE_XX_MSG1_LEN {
                return Err(Reject::BadHandshake);
            }
            Ok(TailscalePairOpen::Preview { noise_msg1 })
        }
        TailscalePairOp::Confirm => {
            if payload.len() < 4 {
                return Err(Reject::BadHandshake);
            }
            let rev_len = u16::from_be_bytes([payload[2], payload[3]]) as usize;
            if rev_len == 0 || rev_len > MAX_POLICY_REVISION_JSON_LEN {
                return Err(Reject::BadHandshake);
            }
            let rev_end = 4 + rev_len;
            if payload.len() != rev_end + NOISE_XX_MSG1_LEN {
                return Err(Reject::BadHandshake);
            }
            let expected_revision: TailscalePolicyRevision =
                serde_json::from_slice(&payload[4..rev_end]).map_err(|_| Reject::BadHandshake)?;
            expected_revision.validate()?;
            Ok(TailscalePairOpen::Confirm {
                expected_revision,
                noise_msg1: &payload[rev_end..],
            })
        }
    }
}

fn build_noise_xx(
    private_key: &[u8],
    fixed_ephemeral: Option<&[u8]>,
    prologue: &[u8],
    initiator: bool,
) -> Result<HandshakeState, Reject> {
    let mut builder = Builder::new(
        TAILSCALE_PAIR_PATTERN
            .parse()
            .map_err(|_| Reject::BadHandshake)?,
    )
    .local_private_key(private_key)
    .prologue(prologue);
    if let Some(ephemeral) = fixed_ephemeral {
        builder = builder.fixed_ephemeral_key_for_testing_only(ephemeral);
    }
    if initiator {
        builder.build_initiator()
    } else {
        builder.build_responder()
    }
    .map_err(|_| Reject::BadHandshake)
}

fn noise_write(state: &mut HandshakeState, payload: &[u8]) -> Result<Vec<u8>, Reject> {
    let mut out = vec![0u8; MAX_FRAME - 4];
    let n = state
        .write_message(payload, &mut out)
        .map_err(|_| Reject::BadHandshake)?;
    out.truncate(n);
    Ok(out)
}

fn noise_read(
    state: &mut HandshakeState,
    message: &[u8],
    max_plain: usize,
) -> Result<Vec<u8>, Reject> {
    if message.len() > MAX_FRAME {
        return Err(Reject::BadHandshake);
    }
    let mut plain = vec![0u8; message.len()];
    let n = state
        .read_message(message, &mut plain)
        .map_err(|_| Reject::BadHandshake)?;
    if n > max_plain {
        return Err(Reject::BadHandshake);
    }
    plain.truncate(n);
    Ok(plain)
}

fn handshake_hash(state: &HandshakeState) -> Result<[u8; 32], Reject> {
    state
        .get_handshake_hash()
        .try_into()
        .map_err(|_| Reject::BadHandshake)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailscalePreviewResult {
    pub host_public_key: [u8; 32],
    pub payload: TailscalePreviewPayload,
}

/// Client-side preview handshake (Noise XX messages 1–2 only; sends no static key or installation ID).
pub struct TailscalePreviewClient {
    noise: HandshakeState,
}

impl TailscalePreviewClient {
    pub fn start(
        fixed_ephemeral: Option<&[u8]>,
        prologue: &TailscalePairPrologue,
    ) -> Result<(Self, Vec<u8>), Reject> {
        if prologue.operation != TailscalePairOp::Preview {
            return Err(Reject::BadHandshake);
        }
        let prologue_bytes = prologue.encode()?;
        let mut noise = build_noise_xx(
            &PREVIEW_UNUSED_INITIATOR_STATIC,
            fixed_ephemeral,
            &prologue_bytes,
            true,
        )?;
        let msg1 = noise_write(&mut noise, &[])?;
        if msg1.len() != NOISE_XX_MSG1_LEN {
            return Err(Reject::BadHandshake);
        }
        let mut payload = Vec::with_capacity(2 + msg1.len());
        payload.push(TAILSCALE_PAIR_VERSION);
        payload.push(TailscalePairOp::Preview as u8);
        payload.extend_from_slice(&msg1);
        Ok((Self { noise }, frame(Kind::TailscalePair, &payload)))
    }

    pub fn finish(mut self, reply_frame: &[u8]) -> Result<TailscalePreviewResult, Reject> {
        let payload = body(reply_frame, Kind::TailscalePairReply)?;
        if payload.len() < 2
            || payload[0] != TAILSCALE_PAIR_VERSION
            || payload[1] != TailscalePairOp::Preview as u8
        {
            return Err(Reject::BadHandshake);
        }
        let plain = noise_read(&mut self.noise, &payload[2..], MAX_PREVIEW_PAYLOAD_LEN)?;
        let host_public_key: [u8; 32] = self
            .noise
            .get_remote_static()
            .ok_or(Reject::BadHandshake)?
            .try_into()
            .map_err(|_| Reject::BadHandshake)?;
        if host_public_key == [0; 32] {
            return Err(Reject::BadHandshake);
        }
        let parsed: TailscalePreviewPayload =
            serde_json::from_slice(&plain).map_err(|_| Reject::BadHandshake)?;
        let parsed = parsed.sanitized()?;
        // Drop Noise state immediately; preview never sends message 3 or enters transport mode.
        Ok(TailscalePreviewResult {
            host_public_key,
            payload: parsed,
        })
    }
}

/// Host-side preview reply (Noise XX messages 1–2 only; commits no state).
pub fn host_tailscale_preview(
    host_keys: NoiseKeys<'_>,
    prologue: &TailscalePairPrologue,
    input_frame: &[u8],
    payload: &TailscalePreviewPayload,
) -> Result<Vec<u8>, Reject> {
    if prologue.operation != TailscalePairOp::Preview {
        return Err(Reject::BadHandshake);
    }
    let TailscalePairOpen::Preview { noise_msg1 } = parse_tailscale_pair_open(input_frame)? else {
        return Err(Reject::BadHandshake);
    };
    let clean = payload.clone().sanitized()?;
    let payload_bytes = serde_json::to_vec(&clean).map_err(|_| Reject::BadHandshake)?;
    if payload_bytes.len() > MAX_PREVIEW_PAYLOAD_LEN {
        return Err(Reject::BadHandshake);
    }
    let _ = derive_public_key(host_keys.private)?;
    let prologue_bytes = prologue.encode()?;
    let mut noise = build_noise_xx(
        host_keys.private,
        host_keys.fixed_ephemeral,
        &prologue_bytes,
        false,
    )?;
    let plain = noise_read(&mut noise, noise_msg1, 0)?;
    if !plain.is_empty() {
        return Err(Reject::BadHandshake);
    }
    let msg2 = noise_write(&mut noise, &payload_bytes)?;
    let mut out = Vec::with_capacity(2 + msg2.len());
    out.push(TAILSCALE_PAIR_VERSION);
    out.push(TailscalePairOp::Preview as u8);
    out.extend_from_slice(&msg2);
    Ok(frame(Kind::TailscalePairReply, &out))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailscaleConfirmError {
    BadHandshake,
    PolicyChanged,
    HostKeyMismatch,
}

/// Client-side MagicDNS confirm handshake (Noise XX messages 1–3, producing `HandshakeContext`
/// with `HandshakeOperation::MagicDnsConfirm` for the mandatory pre-`Hello` installation proof).
pub struct TailscaleConfirmClient {
    noise: HandshakeState,
    local_public_key: [u8; 32],
    expected_host_public_key: [u8; 32],
    expected_revision: TailscalePolicyRevision,
}

impl TailscaleConfirmClient {
    pub fn start(
        client_pairing_keys: NoiseKeys<'_>,
        prologue: &TailscalePairPrologue,
        expected_host_public_key: [u8; 32],
        expected_revision: TailscalePolicyRevision,
    ) -> Result<(Self, Vec<u8>), Reject> {
        if prologue.operation != TailscalePairOp::Confirm || expected_host_public_key == [0; 32] {
            return Err(Reject::BadHandshake);
        }
        expected_revision.validate()?;
        let local_public_key = derive_public_key(client_pairing_keys.private)?;
        if local_public_key == [0; 32] || local_public_key == expected_host_public_key {
            return Err(Reject::BadHandshake);
        }
        let rev_bytes = serde_json::to_vec(&expected_revision).map_err(|_| Reject::BadHandshake)?;
        if rev_bytes.is_empty() || rev_bytes.len() > MAX_POLICY_REVISION_JSON_LEN {
            return Err(Reject::BadHandshake);
        }
        let rev_len = u16::try_from(rev_bytes.len()).map_err(|_| Reject::BadHandshake)?;
        let prologue_bytes = prologue.encode()?;
        let mut noise = build_noise_xx(
            client_pairing_keys.private,
            client_pairing_keys.fixed_ephemeral,
            &prologue_bytes,
            true,
        )?;
        let msg1 = noise_write(&mut noise, &[])?;
        if msg1.len() != NOISE_XX_MSG1_LEN {
            return Err(Reject::BadHandshake);
        }
        let mut out = Vec::with_capacity(4 + rev_bytes.len() + msg1.len());
        out.push(TAILSCALE_PAIR_VERSION);
        out.push(TailscalePairOp::Confirm as u8);
        out.extend_from_slice(&rev_len.to_be_bytes());
        out.extend_from_slice(&rev_bytes);
        out.extend_from_slice(&msg1);
        Ok((
            Self {
                noise,
                local_public_key,
                expected_host_public_key,
                expected_revision,
            },
            frame(Kind::TailscalePair, &out),
        ))
    }

    pub fn finish(
        mut self,
        reply_frame: &[u8],
        device_name: &str,
    ) -> Result<(TransportState, Vec<u8>, String, HandshakeContext), TailscaleConfirmError> {
        let payload = body(reply_frame, Kind::TailscalePairReply)
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        if payload.len() < 2
            || payload[0] != TAILSCALE_PAIR_VERSION
            || payload[1] != TailscalePairOp::Confirm as u8
        {
            return Err(TailscaleConfirmError::BadHandshake);
        }
        let plain = noise_read(&mut self.noise, &payload[2..], MAX_PREVIEW_PAYLOAD_LEN)
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let host_public_key: [u8; 32] = self
            .noise
            .get_remote_static()
            .ok_or(TailscaleConfirmError::BadHandshake)?
            .try_into()
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        if host_public_key != self.expected_host_public_key {
            return Err(TailscaleConfirmError::HostKeyMismatch);
        }
        let parsed = serde_json::from_slice::<TailscaleConfirmReplyPayload>(&plain)
            .map_err(|_| TailscaleConfirmError::BadHandshake)?
            .sanitized()
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        if parsed.policy_revision != self.expected_revision {
            return Err(TailscaleConfirmError::PolicyChanged);
        }

        let clean_name = sanitize_display_string(device_name, MAX_DEVICE_NAME_LEN)
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let msg3_payload = serde_json::to_vec(&TailscaleConfirmClientPayload { name: clean_name })
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let msg3 = noise_write(&mut self.noise, &msg3_payload)
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let context = HandshakeContext {
            operation: HandshakeOperation::MagicDnsConfirm,
            host_public_key,
            client_pairing_public_key: self.local_public_key,
            handshake_hash: handshake_hash(&self.noise)
                .map_err(|_| TailscaleConfirmError::BadHandshake)?,
        };
        let transport = self
            .noise
            .into_transport_mode()
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let mut finish_body = Vec::with_capacity(1 + msg3.len());
        finish_body.push(TAILSCALE_PAIR_VERSION);
        finish_body.extend_from_slice(&msg3);
        Ok((
            transport,
            frame(Kind::TailscalePairFinish, &finish_body),
            parsed.host_name,
            context,
        ))
    }
}

/// Host-side MagicDNS confirm handshake (Noise XX messages 1–3, producing `HandshakeContext`
/// for the mandatory pre-`Hello` installation proof before any trust write).
pub struct TailscaleConfirmHost {
    noise: HandshakeState,
    local_public_key: [u8; 32],
}

impl TailscaleConfirmHost {
    pub fn start(
        host_keys: NoiseKeys<'_>,
        prologue: &TailscalePairPrologue,
        input_frame: &[u8],
        host_name: &str,
        current_revision: &TailscalePolicyRevision,
    ) -> Result<(Self, Vec<u8>), TailscaleConfirmError> {
        if prologue.operation != TailscalePairOp::Confirm {
            return Err(TailscaleConfirmError::BadHandshake);
        }
        current_revision
            .validate()
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let TailscalePairOpen::Confirm {
            expected_revision,
            noise_msg1,
        } = parse_tailscale_pair_open(input_frame)
            .map_err(|_| TailscaleConfirmError::BadHandshake)?
        else {
            return Err(TailscaleConfirmError::BadHandshake);
        };
        if &expected_revision != current_revision {
            return Err(TailscaleConfirmError::PolicyChanged);
        }
        let local_public_key = derive_public_key(host_keys.private)
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let reply_payload = TailscaleConfirmReplyPayload {
            host_name: host_name.to_owned(),
            policy_revision: current_revision.clone(),
        }
        .sanitized()
        .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let reply_bytes =
            serde_json::to_vec(&reply_payload).map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let prologue_bytes = prologue
            .encode()
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let mut noise = build_noise_xx(
            host_keys.private,
            host_keys.fixed_ephemeral,
            &prologue_bytes,
            false,
        )
        .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let plain = noise_read(&mut noise, noise_msg1, 0)
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        if !plain.is_empty() {
            return Err(TailscaleConfirmError::BadHandshake);
        }
        let msg2 = noise_write(&mut noise, &reply_bytes)
            .map_err(|_| TailscaleConfirmError::BadHandshake)?;
        let mut out = Vec::with_capacity(2 + msg2.len());
        out.push(TAILSCALE_PAIR_VERSION);
        out.push(TailscalePairOp::Confirm as u8);
        out.extend_from_slice(&msg2);
        Ok((
            Self {
                noise,
                local_public_key,
            },
            frame(Kind::TailscalePairReply, &out),
        ))
    }

    pub fn finish(
        mut self,
        finish_frame: &[u8],
    ) -> Result<(TransportState, super::Identity, HandshakeContext), Reject> {
        let payload = body(finish_frame, Kind::TailscalePairFinish)?;
        if payload.len() < 65 || payload[0] != TAILSCALE_PAIR_VERSION {
            return Err(Reject::BadHandshake);
        }
        let plain = noise_read(&mut self.noise, &payload[1..], MAX_PREVIEW_PAYLOAD_LEN)?;
        let parsed: TailscaleConfirmClientPayload =
            serde_json::from_slice(&plain).map_err(|_| Reject::BadHandshake)?;
        let name = sanitize_display_string(&parsed.name, MAX_DEVICE_NAME_LEN)?;
        let client_pairing_public_key: [u8; 32] = self
            .noise
            .get_remote_static()
            .ok_or(Reject::BadHandshake)?
            .try_into()
            .map_err(|_| Reject::BadHandshake)?;
        if client_pairing_public_key == [0; 32]
            || client_pairing_public_key == self.local_public_key
        {
            return Err(Reject::BadHandshake);
        }
        let identity = super::Identity {
            name,
            public_key: client_pairing_public_key.to_vec(),
        };
        let context = HandshakeContext {
            operation: HandshakeOperation::MagicDnsConfirm,
            host_public_key: self.local_public_key,
            client_pairing_public_key,
            handshake_hash: handshake_hash(&self.noise)?,
        };
        let transport = self
            .noise
            .into_transport_mode()
            .map_err(|_| Reject::BadHandshake)?;
        Ok((transport, identity, context))
    }
}

macro_rules! redacted_magicdns {
    ($($ty:ty),*) => {
        $(
            impl fmt::Debug for $ty {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str(concat!(stringify!($ty), "([redacted])"))
                }
            }
        )*
    };
}

redacted_magicdns!(
    TailscalePairPrologue,
    TailscalePreviewClient,
    TailscaleConfirmClient,
    TailscaleConfirmHost
);
