use super::handshake::{derive_public_key, HandshakeContext, NoiseKeys};
use snow::{Builder, HandshakeState};
use std::fmt;

pub const INSTALLATION_PROOF_PATTERN: &str = "Noise_IK_25519_ChaChaPoly_SHA256";
pub const INSTALLATION_PROOF_PURPOSE: &[u8] = b"runner-installation-proof-v1";
pub const INSTALLATION_PROOF_REQUEST_LEN: usize = 96;
pub const INSTALLATION_PROOF_REPLY_LEN: usize = 48;
pub const INSTALLATION_PROOF_REQUEST_BASE64_LEN: usize = 128;
pub const INSTALLATION_PROOF_REPLY_BASE64_LEN: usize = 64;

pub const PRE_HELLO_PROOF_REQUEST_MAGIC: [u8; 2] = [b'P', 0x01];
pub const PRE_HELLO_PROOF_REPLY_MAGIC: [u8; 2] = [b'R', 0x01];
pub const PRE_HELLO_PROOF_REQUEST_LEN: usize = 2 + INSTALLATION_PROOF_REQUEST_LEN;
pub const PRE_HELLO_PROOF_REPLY_LEN: usize = 2 + INSTALLATION_PROOF_REPLY_LEN;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofError {
    InvalidLength,
    InvalidKey,
    HostKeyMismatch,
    SelfProof,
    PairingKeyUsedAsInstallation,
    InvalidProof,
}

impl fmt::Display for ProofError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidLength => "Invalid installation proof length.",
            Self::InvalidKey => "Invalid installation proof key.",
            Self::HostKeyMismatch => "Installation proof host key mismatch.",
            Self::SelfProof => "An installation cannot prove itself to itself.",
            Self::PairingKeyUsedAsInstallation => {
                "The outer pairing key cannot be used as the installation identity."
            }
            Self::InvalidProof => "Invalid installation proof.",
        })
    }
}

impl std::error::Error for ProofError {}

/// Canonical Noise IK prologue binding the installation proof to the completed
/// outer handshake. Both peers construct this locally from their own
/// `HandshakeContext`; never accept replacement inputs from a message body.
pub fn installation_proof_prologue(context: &HandshakeContext) -> Vec<u8> {
    let op = context.operation.tag();
    let mut out = Vec::with_capacity(INSTALLATION_PROOF_PURPOSE.len() + 2 + op.len() + 96);
    out.extend_from_slice(INSTALLATION_PROOF_PURPOSE);
    out.push(0);
    out.push(op.len() as u8);
    out.extend_from_slice(op);
    out.extend_from_slice(&context.host_public_key);
    out.extend_from_slice(&context.client_pairing_public_key);
    out.extend_from_slice(&context.handshake_hash);
    out
}

fn build_noise_ik(
    keys: NoiseKeys<'_>,
    prologue: &[u8],
    initiator: bool,
    remote: Option<&[u8]>,
) -> Result<HandshakeState, ProofError> {
    let mut builder = Builder::new(
        INSTALLATION_PROOF_PATTERN
            .parse()
            .map_err(|_| ProofError::InvalidProof)?,
    )
    .local_private_key(keys.private)
    .prologue(prologue);
    if let Some(ephemeral) = keys.fixed_ephemeral {
        builder = builder.fixed_ephemeral_key_for_testing_only(ephemeral);
    }
    if let Some(remote_key) = remote {
        builder = builder.remote_public_key(remote_key);
    }
    if initiator {
        builder.build_initiator()
    } else {
        builder.build_responder()
    }
    .map_err(|_| ProofError::InvalidProof)
}

pub struct InstallationProofInitiator {
    noise: HandshakeState,
}

impl InstallationProofInitiator {
    pub fn start(
        installation_keys: NoiseKeys<'_>,
        context: &HandshakeContext,
    ) -> Result<(Self, [u8; INSTALLATION_PROOF_REQUEST_LEN]), ProofError> {
        let local_public =
            derive_public_key(installation_keys.private).map_err(|_| ProofError::InvalidKey)?;
        if local_public == [0; 32]
            || context.host_public_key == [0; 32]
            || context.client_pairing_public_key == [0; 32]
        {
            return Err(ProofError::InvalidKey);
        }
        if local_public == context.host_public_key {
            return Err(ProofError::SelfProof);
        }
        if local_public == context.client_pairing_public_key {
            return Err(ProofError::PairingKeyUsedAsInstallation);
        }
        let prologue = installation_proof_prologue(context);
        let mut noise = build_noise_ik(
            installation_keys,
            &prologue,
            true,
            Some(&context.host_public_key),
        )?;
        let mut proof = [0u8; INSTALLATION_PROOF_REQUEST_LEN];
        let written = noise
            .write_message(&[], &mut proof)
            .map_err(|_| ProofError::InvalidProof)?;
        if written != INSTALLATION_PROOF_REQUEST_LEN {
            return Err(ProofError::InvalidLength);
        }
        Ok((Self { noise }, proof))
    }

    pub fn finish(mut self, reply: &[u8]) -> Result<(), ProofError> {
        if reply.len() != INSTALLATION_PROOF_REPLY_LEN {
            return Err(ProofError::InvalidLength);
        }
        let mut payload = [0u8; 0];
        let read = self
            .noise
            .read_message(reply, &mut payload)
            .map_err(|_| ProofError::InvalidProof)?;
        if read != 0 {
            return Err(ProofError::InvalidProof);
        }
        // Explicitly drop the handshake state without ever entering transport mode.
        Ok(())
    }
}

pub struct VerifiedInstallationProof {
    installation_public_key: [u8; 32],
    reply: [u8; INSTALLATION_PROOF_REPLY_LEN],
}

impl VerifiedInstallationProof {
    pub fn installation_public_key(&self) -> &[u8; 32] {
        &self.installation_public_key
    }

    pub fn reply(&self) -> &[u8; INSTALLATION_PROOF_REPLY_LEN] {
        &self.reply
    }

    pub fn into_parts(self) -> ([u8; 32], [u8; INSTALLATION_PROOF_REPLY_LEN]) {
        (self.installation_public_key, self.reply)
    }
}

pub fn verify_installation_proof(
    host_keys: NoiseKeys<'_>,
    context: &HandshakeContext,
    proof: &[u8],
) -> Result<VerifiedInstallationProof, ProofError> {
    if proof.len() != INSTALLATION_PROOF_REQUEST_LEN {
        return Err(ProofError::InvalidLength);
    }
    let host_public = derive_public_key(host_keys.private).map_err(|_| ProofError::InvalidKey)?;
    if host_public == [0; 32]
        || context.host_public_key == [0; 32]
        || context.client_pairing_public_key == [0; 32]
    {
        return Err(ProofError::InvalidKey);
    }
    if host_public != context.host_public_key {
        return Err(ProofError::HostKeyMismatch);
    }
    let prologue = installation_proof_prologue(context);
    let mut noise = build_noise_ik(host_keys, &prologue, false, None)?;
    let mut payload = [0u8; 0];
    let read = noise
        .read_message(proof, &mut payload)
        .map_err(|_| ProofError::InvalidProof)?;
    if read != 0 {
        return Err(ProofError::InvalidProof);
    }
    let installation_public_key: [u8; 32] = noise
        .get_remote_static()
        .ok_or(ProofError::InvalidProof)?
        .try_into()
        .map_err(|_| ProofError::InvalidProof)?;
    if installation_public_key == [0; 32] {
        return Err(ProofError::InvalidProof);
    }
    if installation_public_key == context.host_public_key {
        return Err(ProofError::SelfProof);
    }
    if installation_public_key == context.client_pairing_public_key {
        return Err(ProofError::PairingKeyUsedAsInstallation);
    }
    let mut reply = [0u8; INSTALLATION_PROOF_REPLY_LEN];
    let written = noise
        .write_message(&[], &mut reply)
        .map_err(|_| ProofError::InvalidProof)?;
    if written != INSTALLATION_PROOF_REPLY_LEN {
        return Err(ProofError::InvalidLength);
    }
    // Drop `noise` immediately; the proof exchange never becomes a transport session.
    Ok(VerifiedInstallationProof {
        installation_public_key,
        reply,
    })
}

pub fn encode_pre_hello_proof_request(
    proof: &[u8; INSTALLATION_PROOF_REQUEST_LEN],
) -> [u8; PRE_HELLO_PROOF_REQUEST_LEN] {
    let mut out = [0u8; PRE_HELLO_PROOF_REQUEST_LEN];
    out[..2].copy_from_slice(&PRE_HELLO_PROOF_REQUEST_MAGIC);
    out[2..].copy_from_slice(proof);
    out
}

pub fn decode_pre_hello_proof_request(
    bytes: &[u8],
) -> Result<&[u8; INSTALLATION_PROOF_REQUEST_LEN], ProofError> {
    if bytes.len() != PRE_HELLO_PROOF_REQUEST_LEN {
        return Err(ProofError::InvalidLength);
    }
    if bytes[..2] != PRE_HELLO_PROOF_REQUEST_MAGIC {
        return Err(ProofError::InvalidProof);
    }
    bytes[2..].try_into().map_err(|_| ProofError::InvalidLength)
}

pub fn encode_pre_hello_proof_reply(
    reply: &[u8; INSTALLATION_PROOF_REPLY_LEN],
) -> [u8; PRE_HELLO_PROOF_REPLY_LEN] {
    let mut out = [0u8; PRE_HELLO_PROOF_REPLY_LEN];
    out[..2].copy_from_slice(&PRE_HELLO_PROOF_REPLY_MAGIC);
    out[2..].copy_from_slice(reply);
    out
}

pub fn decode_pre_hello_proof_reply(
    bytes: &[u8],
) -> Result<&[u8; INSTALLATION_PROOF_REPLY_LEN], ProofError> {
    if bytes.len() != PRE_HELLO_PROOF_REPLY_LEN {
        return Err(ProofError::InvalidLength);
    }
    if bytes[..2] != PRE_HELLO_PROOF_REPLY_MAGIC {
        return Err(ProofError::InvalidProof);
    }
    bytes[2..].try_into().map_err(|_| ProofError::InvalidLength)
}

impl fmt::Debug for InstallationProofInitiator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InstallationProofInitiator([redacted])")
    }
}

impl fmt::Debug for VerifiedInstallationProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VerifiedInstallationProof([redacted])")
    }
}
