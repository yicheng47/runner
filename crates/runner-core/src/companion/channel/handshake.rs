use super::{body, frame, Cpace, Kind, Reject, PAIR_LINK_PROLOGUE, PAIR_PROLOGUE};
use serde::{Deserialize, Serialize};
use snow::{
    resolvers::{CryptoResolver, DefaultResolver},
    Builder, HandshakeState, TransportState,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairMode {
    /// 0.21-compatible relay PIN pairing (`0x03`, `runner-pair-v1`).
    Pin,
    /// One-time QR/link pairing over any route (`0x08`, `runner-pair-link-v1`).
    Link,
}

impl PairMode {
    pub const fn kind(self) -> Kind {
        match self {
            Self::Pin => Kind::Pair,
            Self::Link => Kind::PairLink,
        }
    }

    pub const fn prologue(self) -> &'static [u8] {
        match self {
            Self::Pin => PAIR_PROLOGUE,
            Self::Link => PAIR_LINK_PROLOGUE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandshakeOperation {
    PairPin,
    PairLink,
    Connect,
    MagicDnsConfirm,
}

impl HandshakeOperation {
    pub const fn tag(self) -> &'static [u8] {
        match self {
            Self::PairPin => b"pair-pin",
            Self::PairLink => b"pair-link",
            Self::Connect => b"connect",
            Self::MagicDnsConfirm => b"magicdns-confirm",
        }
    }

    pub const fn from_pair_mode(mode: PairMode) -> Self {
        match mode {
            PairMode::Pin => Self::PairPin,
            PairMode::Link => Self::PairLink,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct HandshakeContext {
    pub operation: HandshakeOperation,
    pub host_public_key: [u8; 32],
    pub client_pairing_public_key: [u8; 32],
    pub handshake_hash: [u8; 32],
}

pub(super) fn derive_public_key(private: &[u8]) -> Result<[u8; 32], Reject> {
    if private.len() != 32 {
        return Err(Reject::BadHandshake);
    }
    let mut dh = DefaultResolver
        .resolve_dh(&snow::params::DHChoice::Curve25519)
        .ok_or(Reject::BadHandshake)?;
    dh.set(private);
    dh.pubkey().try_into().map_err(|_| Reject::BadHandshake)
}

fn handshake_hash(state: &HandshakeState) -> Result<[u8; 32], Reject> {
    state
        .get_handshake_hash()
        .try_into()
        .map_err(|_| Reject::BadHandshake)
}

pub struct NoiseKeys<'a> {
    pub private: &'a [u8],
    pub fixed_ephemeral: Option<&'a [u8]>,
}
impl NoiseKeys<'_> {
    fn build(
        &self,
        pairing: Option<PairMode>,
        initiator: bool,
        remote: Option<&[u8]>,
    ) -> Result<HandshakeState, Reject> {
        let (pattern, prologue) = match pairing {
            Some(mode) => ("Noise_XXpsk3_25519_ChaChaPoly_SHA256", mode.prologue()),
            None => (
                "Noise_IK_25519_ChaChaPoly_SHA256",
                b"runner-connect-v1".as_slice(),
            ),
        };
        let mut builder = Builder::new(pattern.parse().map_err(|_| Reject::BadHandshake)?)
            .local_private_key(self.private)
            .prologue(prologue);
        if let Some(key) = self.fixed_ephemeral {
            builder = builder.fixed_ephemeral_key_for_testing_only(key);
        }
        if let Some(key) = remote {
            builder = builder.remote_public_key(key);
        }
        if initiator {
            builder.build_initiator()
        } else {
            builder.build_responder()
        }
        .map_err(|_| Reject::BadHandshake)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Identity {
    pub name: String,
    pub public_key: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct PairPayload {
    name: String,
}

fn write(state: &mut HandshakeState, kind: Kind, payload: &[u8]) -> Result<Vec<u8>, Reject> {
    let mut out = vec![0; super::MAX_FRAME - 1];
    let n = state
        .write_message(payload, &mut out)
        .map_err(|_| Reject::BadHandshake)?;
    out.truncate(n);
    Ok(frame(kind, &out))
}

fn empty(state: &mut HandshakeState, bytes: &[u8]) -> Result<(), Reject> {
    let mut payload = [0; 0];
    state
        .read_message(bytes, &mut payload)
        .map_err(|_| Reject::BadHandshake)?;
    Ok(())
}

pub struct HostPair {
    noise: HandshakeState,
    psk: zeroize::Zeroizing<[u8; 32]>,
    mode: PairMode,
    local_public_key: [u8; 32],
}
impl HostPair {
    pub fn start(
        keys: NoiseKeys<'_>,
        pin: &str,
        input: &[u8],
        scalar: [u8; 32],
    ) -> Result<(Self, Vec<u8>), Reject> {
        Self::start_mode(keys, PairMode::Pin, pin, input, scalar)
    }

    pub fn start_link(
        keys: NoiseKeys<'_>,
        secret: &str,
        input: &[u8],
        scalar: [u8; 32],
    ) -> Result<(Self, Vec<u8>), Reject> {
        Self::start_mode(keys, PairMode::Link, secret, input, scalar)
    }

    pub fn start_mode(
        keys: NoiseKeys<'_>,
        mode: PairMode,
        secret: &str,
        input: &[u8],
        scalar: [u8; 32],
    ) -> Result<(Self, Vec<u8>), Reject> {
        let input = body(input, mode.kind())?;
        if input.len() != 96 {
            return Err(Reject::BadHandshake);
        }
        let local_public_key = derive_public_key(keys.private)?;
        let (sid, ya) = (&input[..16], input[16..48].try_into().unwrap());
        let cpace = Cpace::new(secret.as_bytes(), mode.prologue(), sid, scalar)?;
        let isk = zeroize::Zeroizing::new(cpace.isk(&ya, sid, false, b"", b"")?);
        let mut noise = keys.build(Some(mode), false, None)?;
        empty(&mut noise, &input[48..])?;
        let reply = write(&mut noise, Kind::PairReply, &[])?;
        let mut reply_body = cpace.share.to_vec();
        reply_body.extend_from_slice(&reply[1..]);
        Ok((
            Self {
                noise,
                psk: zeroize::Zeroizing::new(isk[..32].try_into().unwrap()),
                mode,
                local_public_key,
            },
            frame(Kind::PairReply, &reply_body),
        ))
    }

    pub fn finish(self, input: &[u8]) -> Result<(TransportState, Identity), Reject> {
        let (transport, identity, _) = self.finish_with_context(input)?;
        Ok((transport, identity))
    }

    pub fn finish_with_context(
        mut self,
        input: &[u8],
    ) -> Result<(TransportState, Identity, HandshakeContext), Reject> {
        let input = body(input, Kind::PairFinish)?;
        if input.len() < 64 {
            return Err(Reject::BadHandshake);
        }
        self.noise
            .set_psk(3, self.psk.as_ref())
            .map_err(|_| Reject::BadHandshake)?;
        let mut payload = vec![0; input.len()];
        let n = self.noise.read_message(input, &mut payload).map_err(|e| {
            if e == snow::Error::Decrypt {
                Reject::WrongPin
            } else {
                Reject::BadHandshake
            }
        })?;
        let payload: PairPayload =
            serde_json::from_slice(&payload[..n]).map_err(|_| Reject::BadHandshake)?;
        if payload.name.is_empty() || payload.name.len() > 64 {
            return Err(Reject::BadHandshake);
        }
        let client_pairing_public_key: [u8; 32] = self
            .noise
            .get_remote_static()
            .ok_or(Reject::BadHandshake)?
            .try_into()
            .map_err(|_| Reject::BadHandshake)?;
        let identity = Identity {
            name: payload.name.chars().filter(|c| !c.is_control()).collect(),
            public_key: client_pairing_public_key.to_vec(),
        };
        let context = HandshakeContext {
            operation: HandshakeOperation::from_pair_mode(self.mode),
            host_public_key: self.local_public_key,
            client_pairing_public_key,
            handshake_hash: handshake_hash(&self.noise)?,
        };
        Ok((
            self.noise
                .into_transport_mode()
                .map_err(|_| Reject::BadHandshake)?,
            identity,
            context,
        ))
    }
}

pub fn connect(
    keys: NoiseKeys<'_>,
    input: &[u8],
    allowed: impl FnOnce(&[u8]) -> bool,
) -> Result<(TransportState, Vec<u8>, Vec<u8>), Reject> {
    let (transport, accept, device, _) = connect_with_context(keys, input, allowed)?;
    Ok((transport, accept, device))
}

pub fn connect_with_context(
    keys: NoiseKeys<'_>,
    input: &[u8],
    allowed: impl FnOnce(&[u8]) -> bool,
) -> Result<(TransportState, Vec<u8>, Vec<u8>, HandshakeContext), Reject> {
    let input = body(input, Kind::Connect)?;
    if input.len() != 96 {
        return Err(Reject::BadHandshake);
    }
    let host_public_key = derive_public_key(keys.private)?;
    let mut noise = keys.build(None, false, None)?;
    empty(&mut noise, input).map_err(|_| Reject::UnknownDevice)?;
    let client_pairing_public_key: [u8; 32] = noise
        .get_remote_static()
        .ok_or(Reject::UnknownDevice)?
        .try_into()
        .map_err(|_| Reject::UnknownDevice)?;
    if !allowed(&client_pairing_public_key) {
        return Err(Reject::UnknownDevice);
    }
    let accept = write(&mut noise, Kind::Accept, &[])?;
    let context = HandshakeContext {
        operation: HandshakeOperation::Connect,
        host_public_key,
        client_pairing_public_key,
        handshake_hash: handshake_hash(&noise)?,
    };
    Ok((
        noise
            .into_transport_mode()
            .map_err(|_| Reject::BadHandshake)?,
        accept,
        client_pairing_public_key.to_vec(),
        context,
    ))
}

pub struct BrowserPair {
    noise: HandshakeState,
    cpace: Cpace,
    sid: [u8; 16],
    mode: PairMode,
    local_public_key: [u8; 32],
}
impl BrowserPair {
    pub fn start(
        keys: NoiseKeys<'_>,
        pin: &str,
        sid: [u8; 16],
        scalar: [u8; 32],
    ) -> Result<(Self, Vec<u8>), Reject> {
        Self::start_mode(keys, PairMode::Pin, pin, sid, scalar)
    }

    pub fn start_link(
        keys: NoiseKeys<'_>,
        secret: &str,
        sid: [u8; 16],
        scalar: [u8; 32],
    ) -> Result<(Self, Vec<u8>), Reject> {
        Self::start_mode(keys, PairMode::Link, secret, sid, scalar)
    }

    pub fn start_mode(
        keys: NoiseKeys<'_>,
        mode: PairMode,
        secret: &str,
        sid: [u8; 16],
        scalar: [u8; 32],
    ) -> Result<(Self, Vec<u8>), Reject> {
        let local_public_key = derive_public_key(keys.private)?;
        let mut noise = keys.build(Some(mode), true, None)?;
        let cpace = Cpace::new(secret.as_bytes(), mode.prologue(), &sid, scalar)?;
        let first = write(&mut noise, mode.kind(), &[])?;
        let mut payload = sid.to_vec();
        payload.extend_from_slice(&cpace.share);
        payload.extend_from_slice(&first[1..]);
        Ok((
            Self {
                noise,
                cpace,
                sid,
                mode,
                local_public_key,
            },
            frame(mode.kind(), &payload),
        ))
    }
    pub fn finish(
        self,
        input: &[u8],
        name: &str,
    ) -> Result<(TransportState, Vec<u8>, Vec<u8>), Reject> {
        let (transport, finish, host_key, _) = self.finish_with_context(input, name)?;
        Ok((transport, finish, host_key))
    }

    pub fn finish_with_context(
        mut self,
        input: &[u8],
        name: &str,
    ) -> Result<(TransportState, Vec<u8>, Vec<u8>, HandshakeContext), Reject> {
        let input = body(input, Kind::PairReply)?;
        if input.len() != 128 {
            return Err(Reject::BadHandshake);
        }
        let isk = zeroize::Zeroizing::new(self.cpace.isk(
            &input[..32].try_into().unwrap(),
            &self.sid,
            true,
            b"",
            b"",
        )?);
        empty(&mut self.noise, &input[32..])?;
        self.noise
            .set_psk(3, &isk[..32])
            .map_err(|_| Reject::BadHandshake)?;
        let payload = serde_json::to_vec(&PairPayload { name: name.into() })
            .map_err(|_| Reject::BadHandshake)?;
        let finish = write(&mut self.noise, Kind::PairFinish, &payload)?;
        let host_public_key: [u8; 32] = self
            .noise
            .get_remote_static()
            .ok_or(Reject::BadHandshake)?
            .try_into()
            .map_err(|_| Reject::BadHandshake)?;
        let context = HandshakeContext {
            operation: HandshakeOperation::from_pair_mode(self.mode),
            host_public_key,
            client_pairing_public_key: self.local_public_key,
            handshake_hash: handshake_hash(&self.noise)?,
        };
        Ok((
            self.noise
                .into_transport_mode()
                .map_err(|_| Reject::BadHandshake)?,
            finish,
            host_public_key.to_vec(),
            context,
        ))
    }
}

pub struct BrowserConnect {
    noise: HandshakeState,
    local_public_key: [u8; 32],
    host_public_key: [u8; 32],
}
impl BrowserConnect {
    pub fn start(keys: NoiseKeys<'_>, host: &[u8]) -> Result<(Self, Vec<u8>), Reject> {
        let local_public_key = derive_public_key(keys.private)?;
        let host_public_key: [u8; 32] = host.try_into().map_err(|_| Reject::BadHandshake)?;
        let mut noise = keys.build(None, true, Some(&host_public_key))?;
        let input = write(&mut noise, Kind::Connect, &[])?;
        Ok((
            Self {
                noise,
                local_public_key,
                host_public_key,
            },
            input,
        ))
    }
    pub fn accept(self, input: &[u8]) -> Result<TransportState, Reject> {
        let (transport, _) = self.accept_with_context(input)?;
        Ok(transport)
    }

    pub fn accept_with_context(
        mut self,
        input: &[u8],
    ) -> Result<(TransportState, HandshakeContext), Reject> {
        let input = body(input, Kind::Accept)?;
        if input.len() != 48 {
            return Err(Reject::BadHandshake);
        }
        empty(&mut self.noise, input)?;
        let context = HandshakeContext {
            operation: HandshakeOperation::Connect,
            host_public_key: self.host_public_key,
            client_pairing_public_key: self.local_public_key,
            handshake_hash: handshake_hash(&self.noise)?,
        };
        let transport = self
            .noise
            .into_transport_mode()
            .map_err(|_| Reject::BadHandshake)?;
        Ok((transport, context))
    }
}

macro_rules! redacted {
    ($($ty:ty),*) => { $(impl std::fmt::Debug for $ty {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(concat!(stringify!($ty), "([redacted])")) }
    })* };
}
redacted!(
    NoiseKeys<'_>,
    HandshakeContext,
    Identity,
    HostPair,
    BrowserPair,
    BrowserConnect
);
