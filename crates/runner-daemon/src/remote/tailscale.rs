#![allow(dead_code)] // Wired into consent, admission, and client pairing flows in the next slice.

use super::direct_listener::{is_tailscale_interface, is_tailscale_ip, normalize_magic_dns};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures_util::future::BoxFuture;
use runner_core::remote::normalize_magicdns_suffix;
use serde::Deserialize;
use std::{
    collections::HashMap,
    fmt,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::Semaphore,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub(crate) const LOCALAPI_HOST: &str = "local-tailscaled.sock";
pub(crate) const DEFAULT_CONTROL_AUTHORITY: &str = "https://controlplane.tailscale.com";
const LEGACY_CONTROL_AUTHORITY: &str = "https://login.tailscale.com";
const LOCALAPI_TIMEOUT: Duration = Duration::from_secs(2);
const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LOCALAPI_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_LOCALAPI_HEADERS: usize = 64;
const MAX_CONCURRENT_LOCALAPI_REQUESTS: usize = 8;
const MAX_ID_LEN: usize = 512;
const MAX_DNS_ANSWERS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProfileVerificationSource {
    /// Verified via `GET /localapi/v0/profiles/current` (`PermitWrite`).
    CurrentProfile,
    /// `GET /localapi/v0/profiles/current` returned 403 (`PermitRead`-only headless user),
    /// and the full equivalent scope was verified via `GET /localapi/v0/prefs`.
    ReadOnlyPrefs,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TailscaleOwnerScope {
    pub profile_id: Option<String>,
    pub control_authority: String,
    pub tailnet_stable_id: String,
    pub owner_user_id: u64,
    pub self_node_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopeComparison {
    Matches,
    /// Confirmed switch to a different account, tailnet, control server, node, or profile.
    ConfirmedChange,
    /// Core scope matched via read-only `prefs`, but the saved grant pinned a `profile_id`
    /// that could not be re-verified right now. Suspend without deleting the grant.
    TemporarilyUnverified,
}

impl TailscaleOwnerScope {
    pub(crate) fn compare_to_grant(&self, grant: &Self) -> ScopeComparison {
        if self.control_authority != grant.control_authority
            || self.tailnet_stable_id != grant.tailnet_stable_id
            || self.owner_user_id != grant.owner_user_id
            || self.self_node_id != grant.self_node_id
        {
            return ScopeComparison::ConfirmedChange;
        }
        match (&grant.profile_id, &self.profile_id) {
            (Some(expected), Some(actual)) if expected != actual => {
                ScopeComparison::ConfirmedChange
            }
            (Some(_), None) => ScopeComparison::TemporarilyUnverified,
            _ => ScopeComparison::Matches,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct TailscaleNodeKey {
    pub control_authority: String,
    pub tailnet_stable_id: String,
    pub stable_node_id: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct VerifiedLocalTailscale {
    pub scope: TailscaleOwnerScope,
    pub owner_login: String,
    pub owner_display_name: String,
    pub magic_dns_name: String,
    pub magic_dns_suffix: String,
    pub tailscale_ips: Vec<IpAddr>,
    pub tailscale_version: String,
    pub profile_source: ProfileVerificationSource,
}

impl VerifiedLocalTailscale {
    pub(crate) fn display_owner(&self) -> String {
        if !self.owner_login.is_empty() {
            self.owner_login.clone()
        } else {
            self.owner_display_name.clone()
        }
    }

    pub(crate) fn node_key_for_peer(&self, peer: &VerifiedPeerNode) -> TailscaleNodeKey {
        TailscaleNodeKey {
            control_authority: self.scope.control_authority.clone(),
            tailnet_stable_id: self.scope.tailnet_stable_id.clone(),
            stable_node_id: peer.stable_node_id.clone(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct VerifiedPeerNode {
    pub stable_node_id: String,
    pub owner_user_id: u64,
    pub canonical_dns_name: String,
    pub node_ips: Vec<IpAddr>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ResolvedTailscaleTarget {
    pub local: VerifiedLocalTailscale,
    pub canonical_dns_name: String,
    pub port: u16,
    pub peer: VerifiedPeerNode,
    pub addresses: Vec<SocketAddr>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TunnelBinding {
    pub interface: String,
    pub if_index: u32,
    pub local_ip: IpAddr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TailscaleIdentityUnavailable {
    NotInstalled,
    Disconnected,
    UserspaceTunnel,
    MagicDnsDisabled,
    TaggedDevice,
    ProfileAccessDenied,
    UnverifiedControlAuthority,
    TunnelProofUnavailable,
    VerificationUnavailable,
}

impl TailscaleIdentityUnavailable {
    pub(crate) fn reason_code(self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::Disconnected => "disconnected",
            Self::UserspaceTunnel => "userspace_tunnel",
            Self::MagicDnsDisabled => "magic_dns_disabled",
            Self::TaggedDevice => "tagged_device",
            Self::ProfileAccessDenied => "profile_access_denied",
            Self::UnverifiedControlAuthority => "unverified_control_authority",
            Self::TunnelProofUnavailable => "tunnel_proof_unavailable",
            Self::VerificationUnavailable => "verification_unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerVerificationError {
    SelfConnection,
    NotTailscaleEndpoint,
    DifferentOwner,
    TaggedPeer,
    SharedPeer,
    ConflictingTailnet,
    InconsistentIdentity,
    NotFound,
    TunnelProofUnavailable,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResolveError {
    NotFound,
    SelfTarget,
    DifferentOwner,
    TaggedPeer,
    SharedPeer,
    MixedOrInvalidAnswers,
    NameMismatch,
    LocalUnavailable(TailscaleIdentityUnavailable),
    VerificationUnavailable,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalApiResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalApiError {
    NotInstalled,
    Disconnected,
    PermissionDenied,
    TimedOut,
    Cancelled,
    Transport,
}

pub(crate) trait LocalApiTransport: Send + Sync {
    fn get<'a>(
        &'a self,
        path: &'a str,
        timeout: Duration,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LocalApiResponse, LocalApiError>>;
}

pub(crate) trait TailscaleProvider: Send + Sync {
    fn probe_local_identity<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLocalTailscale, TailscaleIdentityUnavailable>>;

    fn verify_peer_endpoint<'a>(
        &'a self,
        local: &'a VerifiedLocalTailscale,
        local_addr: SocketAddr,
        peer_addr: SocketAddr,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedPeerNode, PeerVerificationError>>;

    fn lookup_dns_absolute<'a>(
        &'a self,
        fqdn: &'a str,
        port: u16,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, ResolveError>>;

    fn verify_tunnel_for_ip(&self, local_ip: IpAddr) -> Result<TunnelBinding, TunnelProofError> {
        verify_os_tunnel_for_ip(local_ip)
    }

    fn verify_peer_ip<'a>(
        &'a self,
        local: &'a VerifiedLocalTailscale,
        peer_ip: IpAddr,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedPeerNode, PeerVerificationError>>;

    fn resolve_magicdns_destination<'a>(
        &'a self,
        fqdn: &'a str,
        port: u16,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ResolvedTailscaleTarget, ResolveError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ResolveError::Cancelled);
            }
            let local = self
                .probe_local_identity(cancel)
                .await
                .map_err(ResolveError::LocalUnavailable)?;
            if cancel.is_cancelled() {
                return Err(ResolveError::Cancelled);
            }
            let normalized_fqdn =
                normalize_magic_dns(fqdn).ok_or(ResolveError::MixedOrInvalidAnswers)?;
            let dot_suffix = format!(".{}", local.magic_dns_suffix);
            if !normalized_fqdn.ends_with(&dot_suffix) || normalized_fqdn.len() <= dot_suffix.len()
            {
                return Err(ResolveError::NotFound);
            }
            if normalized_fqdn == local.magic_dns_name {
                return Err(ResolveError::SelfTarget);
            }
            let resolved_ips = self
                .lookup_dns_absolute(&normalized_fqdn, port, cancel)
                .await?;
            if cancel.is_cancelled() {
                return Err(ResolveError::Cancelled);
            }
            if resolved_ips.is_empty() {
                return Err(ResolveError::NotFound);
            }
            // Deduplicate answers while keeping IPv4 before IPv6 and preserving resolver order within each family.
            let mut v4 = Vec::new();
            let mut v6 = Vec::new();
            for ip in resolved_ips {
                match ip {
                    IpAddr::V4(_) if !v4.contains(&ip) => v4.push(ip),
                    IpAddr::V6(_) if !v6.contains(&ip) => v6.push(ip),
                    _ => {}
                }
            }
            let ordered_ips: Vec<IpAddr> = v4.into_iter().chain(v6).take(MAX_DNS_ANSWERS).collect();
            if ordered_ips.is_empty() {
                return Err(ResolveError::NotFound);
            }

            let mut verified_peer: Option<VerifiedPeerNode> = None;
            let mut addresses = Vec::with_capacity(ordered_ips.len());
            for ip in ordered_ips {
                if !is_tailscale_ip(ip) {
                    return Err(ResolveError::MixedOrInvalidAnswers);
                }
                if local.tailscale_ips.contains(&ip) {
                    return Err(ResolveError::SelfTarget);
                }
                let peer = match self.verify_peer_ip(&local, ip, cancel).await {
                    Ok(peer) => peer,
                    Err(PeerVerificationError::SelfConnection) => {
                        return Err(ResolveError::SelfTarget);
                    }
                    Err(PeerVerificationError::DifferentOwner) => {
                        return Err(ResolveError::DifferentOwner);
                    }
                    Err(PeerVerificationError::TaggedPeer) => {
                        return Err(ResolveError::TaggedPeer);
                    }
                    Err(PeerVerificationError::SharedPeer) => {
                        return Err(ResolveError::SharedPeer);
                    }
                    Err(PeerVerificationError::NotFound)
                    | Err(PeerVerificationError::NotTailscaleEndpoint) => {
                        return Err(ResolveError::MixedOrInvalidAnswers);
                    }
                    Err(_) => return Err(ResolveError::VerificationUnavailable),
                };
                if peer.canonical_dns_name != normalized_fqdn {
                    return Err(ResolveError::NameMismatch);
                }
                if !peer.node_ips.contains(&ip) {
                    return Err(ResolveError::MixedOrInvalidAnswers);
                }
                match &verified_peer {
                    None => verified_peer = Some(peer),
                    Some(existing) if existing.stable_node_id == peer.stable_node_id => {}
                    Some(_) => return Err(ResolveError::MixedOrInvalidAnswers),
                }
                addresses.push(SocketAddr::new(ip, port));
            }
            let peer = verified_peer.ok_or(ResolveError::NotFound)?;
            Ok(ResolvedTailscaleTarget {
                local,
                canonical_dns_name: normalized_fqdn,
                port,
                peer,
                addresses,
            })
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TunnelProofError {
    NoMatchingInterface,
    AmbiguousInterface,
    NotTunnelInterface,
    WeakHostIngress,
    SocketBindFailed,
    UnsupportedPlatform,
}

pub(crate) struct LocalApiTailscaleProvider<T: LocalApiTransport> {
    transport: T,
    limiter: Arc<Semaphore>,
}

impl<T: LocalApiTransport> LocalApiTailscaleProvider<T> {
    pub(crate) fn new(transport: T) -> Self {
        Self {
            transport,
            limiter: Arc::new(Semaphore::new(MAX_CONCURRENT_LOCALAPI_REQUESTS)),
        }
    }

    async fn get_bounded(
        &self,
        path: &str,
        cancel: &CancellationToken,
    ) -> Result<LocalApiResponse, LocalApiError> {
        let permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(LocalApiError::Cancelled),
            res = tokio::time::timeout(LOCALAPI_TIMEOUT, self.limiter.acquire()) => {
                match res {
                    Ok(Ok(permit)) => permit,
                    Ok(Err(_)) => return Err(LocalApiError::Transport),
                    Err(_) => return Err(LocalApiError::TimedOut),
                }
            }
        };
        let result = self.transport.get(path, LOCALAPI_TIMEOUT, cancel).await;
        drop(permit);
        result
    }

    async fn query_whois_addr(
        &self,
        local: &VerifiedLocalTailscale,
        addr_query: &str,
        expected_ip: IpAddr,
        cancel: &CancellationToken,
    ) -> Result<VerifiedPeerNode, PeerVerificationError> {
        let encoded = encode_query_component(addr_query);
        let path = format!("/localapi/v0/whois?addr={encoded}&proto=tcp");
        let response = match self.get_bounded(&path, cancel).await {
            Ok(resp) => resp,
            Err(LocalApiError::Cancelled) => return Err(PeerVerificationError::Unavailable),
            Err(_) => return Err(PeerVerificationError::Unavailable),
        };
        if response.status == 404 {
            return Err(PeerVerificationError::NotFound);
        }
        if response.status != 200 {
            return Err(PeerVerificationError::Unavailable);
        }
        let parsed: LocalWhoIsResponse = serde_json::from_slice(&response.body)
            .map_err(|_| PeerVerificationError::InconsistentIdentity)?;
        validate_whois_response(local, expected_ip, parsed)
    }
}

impl<T: LocalApiTransport + 'static> TailscaleProvider for LocalApiTailscaleProvider<T> {
    fn probe_local_identity<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLocalTailscale, TailscaleIdentityUnavailable>> {
        Box::pin(async move {
            let status_resp = match self
                .get_bounded("/localapi/v0/status?peers=false", cancel)
                .await
            {
                Ok(resp) => resp,
                Err(LocalApiError::NotInstalled) => {
                    return Err(TailscaleIdentityUnavailable::NotInstalled);
                }
                Err(LocalApiError::Disconnected) => {
                    return Err(TailscaleIdentityUnavailable::Disconnected);
                }
                Err(LocalApiError::PermissionDenied) => {
                    return Err(TailscaleIdentityUnavailable::ProfileAccessDenied);
                }
                Err(_) => return Err(TailscaleIdentityUnavailable::VerificationUnavailable),
            };
            if status_resp.status == 401 || status_resp.status == 403 {
                return Err(TailscaleIdentityUnavailable::ProfileAccessDenied);
            }
            if status_resp.status != 200 {
                return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
            }
            let status: LocalStatusResponse = serde_json::from_slice(&status_resp.body)
                .map_err(|_| TailscaleIdentityUnavailable::VerificationUnavailable)?;
            let parsed_status = validate_local_status(status)?;

            // Strictly request ONLY `/localapi/v0/profiles/current` (never `/localapi/v0/profiles/`).
            let profile_resp = match self
                .get_bounded("/localapi/v0/profiles/current", cancel)
                .await
            {
                Ok(resp) => resp,
                Err(LocalApiError::PermissionDenied) => {
                    return Err(TailscaleIdentityUnavailable::ProfileAccessDenied);
                }
                Err(_) => return Err(TailscaleIdentityUnavailable::VerificationUnavailable),
            };

            match profile_resp.status {
                200 => {
                    let profile: LocalLoginProfile = serde_json::from_slice(&profile_resp.body)
                        .map_err(|_| TailscaleIdentityUnavailable::VerificationUnavailable)?;
                    validate_current_profile(parsed_status, profile)
                }
                403 => {
                    // Ordinary headless service users on Unix sockets have PermitRead without PermitWrite.
                    // Accept ONLY `GET /localapi/v0/prefs` (`PermitRead`) when it verifies the full scope.
                    let prefs_resp = match self.get_bounded("/localapi/v0/prefs", cancel).await {
                        Ok(resp) => resp,
                        Err(LocalApiError::PermissionDenied) => {
                            return Err(TailscaleIdentityUnavailable::ProfileAccessDenied);
                        }
                        Err(_) => {
                            return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
                        }
                    };
                    if prefs_resp.status == 401 || prefs_resp.status == 403 {
                        return Err(TailscaleIdentityUnavailable::ProfileAccessDenied);
                    }
                    if prefs_resp.status != 200 {
                        return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
                    }
                    let prefs: LocalPrefsResponse = serde_json::from_slice(&prefs_resp.body)
                        .map_err(|_| TailscaleIdentityUnavailable::VerificationUnavailable)?;
                    validate_readonly_prefs(parsed_status, prefs)
                }
                401 => Err(TailscaleIdentityUnavailable::ProfileAccessDenied),
                _ => Err(TailscaleIdentityUnavailable::VerificationUnavailable),
            }
        })
    }

    fn verify_peer_endpoint<'a>(
        &'a self,
        local: &'a VerifiedLocalTailscale,
        local_addr: SocketAddr,
        peer_addr: SocketAddr,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedPeerNode, PeerVerificationError>> {
        Box::pin(async move {
            let local_ip = canonical_ip(local_addr.ip());
            let peer_ip = canonical_ip(peer_addr.ip());
            if !is_tailscale_ip(local_ip) || !is_tailscale_ip(peer_ip) {
                return Err(PeerVerificationError::NotTailscaleEndpoint);
            }
            if !local.tailscale_ips.contains(&local_ip) {
                return Err(PeerVerificationError::NotTailscaleEndpoint);
            }
            if peer_ip == local_ip || local.tailscale_ips.contains(&peer_ip) {
                return Err(PeerVerificationError::SelfConnection);
            }
            let addr_query =
                format_socket_addr_for_whois(SocketAddr::new(peer_ip, peer_addr.port()));
            self.query_whois_addr(local, &addr_query, peer_ip, cancel)
                .await
        })
    }

    fn verify_peer_ip<'a>(
        &'a self,
        local: &'a VerifiedLocalTailscale,
        peer_ip: IpAddr,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedPeerNode, PeerVerificationError>> {
        Box::pin(async move {
            let peer_ip = canonical_ip(peer_ip);
            if !is_tailscale_ip(peer_ip) {
                return Err(PeerVerificationError::NotTailscaleEndpoint);
            }
            if local.tailscale_ips.contains(&peer_ip) {
                return Err(PeerVerificationError::SelfConnection);
            }
            self.query_whois_addr(local, &peer_ip.to_string(), peer_ip, cancel)
                .await
        })
    }

    fn lookup_dns_absolute<'a>(
        &'a self,
        fqdn: &'a str,
        port: u16,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, ResolveError>> {
        Box::pin(async move {
            let rooted = if fqdn.ends_with('.') {
                fqdn.to_owned()
            } else {
                format!("{fqdn}.")
            };
            let lookup = tokio::net::lookup_host((rooted.as_str(), port));
            let addrs = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ResolveError::Cancelled),
                res = tokio::time::timeout(DNS_LOOKUP_TIMEOUT, lookup) => match res {
                    Ok(Ok(iter)) => iter.map(|sa| canonical_ip(sa.ip())).collect::<Vec<_>>(),
                    Ok(Err(_)) => return Err(ResolveError::NotFound),
                    Err(_) => return Err(ResolveError::VerificationUnavailable),
                }
            };
            if addrs.is_empty() {
                return Err(ResolveError::NotFound);
            }
            Ok(addrs)
        })
    }
}

pub(crate) fn system_tailscale_provider() -> Arc<dyn TailscaleProvider> {
    Arc::new(LocalApiTailscaleProvider::new(OsLocalApiTransport))
}

#[derive(Deserialize)]
struct LocalStatusResponse {
    #[serde(rename = "Version", default)]
    version: String,
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "TUN", default)]
    tun: bool,
    #[serde(rename = "CurrentTailnet", default)]
    current_tailnet: Option<LocalTailnetStatus>,
    #[serde(rename = "Self", default)]
    self_node: Option<LocalSelfStatus>,
    #[serde(rename = "User", default)]
    users: HashMap<String, LocalUserProfile>,
}

#[derive(Deserialize)]
struct LocalTailnetStatus {
    #[serde(rename = "StableID", default)]
    stable_id: String,
    #[serde(rename = "MagicDNSSuffix", default)]
    magic_dns_suffix: String,
    #[serde(rename = "MagicDNSEnabled", default)]
    magic_dns_enabled: bool,
}

#[derive(Deserialize)]
struct LocalSelfStatus {
    #[serde(rename = "ID", default)]
    id: String,
    #[serde(rename = "UserID", default)]
    user_id: u64,
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
    #[serde(rename = "Tags", default)]
    tags: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
struct LocalUserProfile {
    #[serde(rename = "ID", default)]
    id: u64,
    #[serde(rename = "LoginName", default)]
    login_name: String,
    #[serde(rename = "DisplayName", default)]
    display_name: String,
}

#[derive(Deserialize)]
struct LocalLoginProfile {
    #[serde(rename = "ID", default)]
    id: String,
    #[serde(rename = "ControlURL", default)]
    control_url: String,
    #[serde(rename = "NodeID", default)]
    node_id: String,
    #[serde(rename = "UserProfile", default)]
    user_profile: Option<LocalUserProfile>,
}

#[derive(Deserialize)]
struct LocalPrefsResponse {
    #[serde(rename = "ControlURL", default)]
    control_url: String,
    #[serde(rename = "CorpDNS", default)]
    corp_dns: bool,
    #[serde(rename = "WantRunning", default)]
    want_running: bool,
    #[serde(rename = "LoggedOut", default)]
    logged_out: bool,
    #[serde(rename = "Config", default)]
    config: Option<LocalPrefsPersist>,
}

#[derive(Deserialize)]
struct LocalPrefsPersist {
    #[serde(rename = "NodeID", default)]
    node_id: String,
    #[serde(rename = "UserProfile", default)]
    user_profile: Option<LocalUserProfile>,
}

#[derive(Deserialize)]
struct LocalWhoIsResponse {
    #[serde(rename = "Node", default)]
    node: Option<LocalWhoIsNode>,
    #[serde(rename = "UserProfile", default)]
    user_profile: Option<LocalUserProfile>,
}

#[derive(Deserialize)]
struct LocalWhoIsNode {
    #[serde(rename = "StableID", default)]
    stable_id: String,
    #[serde(rename = "User", default)]
    user: u64,
    #[serde(rename = "Sharer", default)]
    sharer: u64,
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Addresses", default)]
    addresses: Vec<String>,
    #[serde(rename = "Tags", default)]
    tags: Option<Vec<String>>,
    #[serde(rename = "StableTailnetID", default)]
    stable_tailnet_id: String,
    #[serde(rename = "Hostinfo", default)]
    hostinfo: Option<LocalWhoIsHostinfo>,
}

#[derive(Deserialize, Default)]
struct LocalWhoIsHostinfo {
    #[serde(rename = "ShareeNode", default)]
    sharee_node: bool,
}

struct ParsedLocalStatus {
    version: String,
    tailnet_stable_id: String,
    magic_dns_suffix: String,
    magic_dns_name: String,
    self_node_id: String,
    owner_user_id: u64,
    tailscale_ips: Vec<IpAddr>,
    status_user_login: String,
    status_user_display: String,
}

fn is_tagged_login_name(login_name: &str) -> bool {
    let lower = login_name.trim().to_ascii_lowercase();
    lower == "tagged-devices" || lower.ends_with("@tagged-devices")
}

fn clean_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_LEN || trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) fn canonicalize_control_authority(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_LEN {
        return None;
    }
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let path = parsed.path().trim_end_matches('/');
    let canonical = match parsed.port() {
        Some(port) => format!("https://{host}:{port}{path}"),
        None => format!("https://{host}{path}"),
    };
    if canonical == LEGACY_CONTROL_AUTHORITY {
        Some(DEFAULT_CONTROL_AUTHORITY.to_owned())
    } else {
        Some(canonical)
    }
}

fn validate_local_status(
    status: LocalStatusResponse,
) -> Result<ParsedLocalStatus, TailscaleIdentityUnavailable> {
    if status.backend_state != "Running" {
        return Err(TailscaleIdentityUnavailable::Disconnected);
    }
    if !status.tun {
        return Err(TailscaleIdentityUnavailable::UserspaceTunnel);
    }
    let tailnet = status
        .current_tailnet
        .ok_or(TailscaleIdentityUnavailable::VerificationUnavailable)?;
    if !tailnet.magic_dns_enabled {
        return Err(TailscaleIdentityUnavailable::MagicDnsDisabled);
    }
    let tailnet_stable_id = clean_id(&tailnet.stable_id)
        .ok_or(TailscaleIdentityUnavailable::VerificationUnavailable)?;
    let magic_dns_suffix = normalize_magicdns_suffix(&tailnet.magic_dns_suffix)
        .ok_or(TailscaleIdentityUnavailable::MagicDnsDisabled)?;

    let self_node = status
        .self_node
        .ok_or(TailscaleIdentityUnavailable::VerificationUnavailable)?;
    if self_node.tags.as_ref().is_some_and(|tags| !tags.is_empty()) {
        return Err(TailscaleIdentityUnavailable::TaggedDevice);
    }
    let self_node_id =
        clean_id(&self_node.id).ok_or(TailscaleIdentityUnavailable::VerificationUnavailable)?;
    if self_node.user_id == 0 {
        return Err(TailscaleIdentityUnavailable::TaggedDevice);
    }
    let magic_dns_name = normalize_magic_dns(&self_node.dns_name)
        .ok_or(TailscaleIdentityUnavailable::MagicDnsDisabled)?;
    let dot_suffix = format!(".{magic_dns_suffix}");
    if !magic_dns_name.ends_with(&dot_suffix) || magic_dns_name.len() <= dot_suffix.len() {
        return Err(TailscaleIdentityUnavailable::MagicDnsDisabled);
    }

    let mut tailscale_ips = Vec::new();
    for raw in &self_node.tailscale_ips {
        if let Ok(ip) = raw.trim().parse::<IpAddr>() {
            let ip = canonical_ip(ip);
            if is_tailscale_ip(ip) && !tailscale_ips.contains(&ip) {
                tailscale_ips.push(ip);
            }
        }
    }
    if tailscale_ips.is_empty() {
        return Err(TailscaleIdentityUnavailable::Disconnected);
    }

    let user_entry = status.users.get(&self_node.user_id.to_string());
    let (status_user_login, status_user_display) = match user_entry {
        Some(up) => {
            if up.id != 0 && up.id != self_node.user_id {
                return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
            }
            if is_tagged_login_name(&up.login_name) {
                return Err(TailscaleIdentityUnavailable::TaggedDevice);
            }
            (
                up.login_name.trim().to_owned(),
                up.display_name.trim().to_owned(),
            )
        }
        None => (String::new(), String::new()),
    };

    Ok(ParsedLocalStatus {
        version: status.version.trim().to_owned(),
        tailnet_stable_id,
        magic_dns_suffix,
        magic_dns_name,
        self_node_id,
        owner_user_id: self_node.user_id,
        tailscale_ips,
        status_user_login,
        status_user_display,
    })
}

fn validate_current_profile(
    status: ParsedLocalStatus,
    profile: LocalLoginProfile,
) -> Result<VerifiedLocalTailscale, TailscaleIdentityUnavailable> {
    let profile_id =
        clean_id(&profile.id).ok_or(TailscaleIdentityUnavailable::VerificationUnavailable)?;
    let node_id =
        clean_id(&profile.node_id).ok_or(TailscaleIdentityUnavailable::VerificationUnavailable)?;
    if node_id != status.self_node_id {
        return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
    }
    let user_profile = profile
        .user_profile
        .ok_or(TailscaleIdentityUnavailable::VerificationUnavailable)?;
    if user_profile.id == 0 || user_profile.id != status.owner_user_id {
        return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
    }
    if is_tagged_login_name(&user_profile.login_name) {
        return Err(TailscaleIdentityUnavailable::TaggedDevice);
    }
    let control_authority = canonicalize_control_authority(&profile.control_url)
        .ok_or(TailscaleIdentityUnavailable::UnverifiedControlAuthority)?;

    let owner_login = if !user_profile.login_name.trim().is_empty() {
        user_profile.login_name.trim().to_owned()
    } else {
        status.status_user_login
    };
    let owner_display_name = if !user_profile.display_name.trim().is_empty() {
        user_profile.display_name.trim().to_owned()
    } else if !status.status_user_display.is_empty() {
        status.status_user_display
    } else {
        owner_login.clone()
    };
    if owner_login.is_empty() && owner_display_name.is_empty() {
        return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
    }

    Ok(VerifiedLocalTailscale {
        scope: TailscaleOwnerScope {
            profile_id: Some(profile_id),
            control_authority,
            tailnet_stable_id: status.tailnet_stable_id,
            owner_user_id: status.owner_user_id,
            self_node_id: status.self_node_id,
        },
        owner_login,
        owner_display_name,
        magic_dns_name: status.magic_dns_name,
        magic_dns_suffix: status.magic_dns_suffix,
        tailscale_ips: status.tailscale_ips,
        tailscale_version: status.version,
        profile_source: ProfileVerificationSource::CurrentProfile,
    })
}

fn validate_readonly_prefs(
    status: ParsedLocalStatus,
    prefs: LocalPrefsResponse,
) -> Result<VerifiedLocalTailscale, TailscaleIdentityUnavailable> {
    if prefs.logged_out || !prefs.want_running {
        return Err(TailscaleIdentityUnavailable::Disconnected);
    }
    if !prefs.corp_dns {
        return Err(TailscaleIdentityUnavailable::MagicDnsDisabled);
    }
    let control_authority = canonicalize_control_authority(&prefs.control_url)
        .ok_or(TailscaleIdentityUnavailable::UnverifiedControlAuthority)?;
    let config = prefs
        .config
        .ok_or(TailscaleIdentityUnavailable::ProfileAccessDenied)?;
    let node_id =
        clean_id(&config.node_id).ok_or(TailscaleIdentityUnavailable::ProfileAccessDenied)?;
    if node_id != status.self_node_id {
        return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
    }
    let user_profile = config
        .user_profile
        .ok_or(TailscaleIdentityUnavailable::ProfileAccessDenied)?;
    if user_profile.id == 0 || user_profile.id != status.owner_user_id {
        return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
    }
    if is_tagged_login_name(&user_profile.login_name) {
        return Err(TailscaleIdentityUnavailable::TaggedDevice);
    }

    let owner_login = if !user_profile.login_name.trim().is_empty() {
        user_profile.login_name.trim().to_owned()
    } else {
        status.status_user_login
    };
    let owner_display_name = if !user_profile.display_name.trim().is_empty() {
        user_profile.display_name.trim().to_owned()
    } else if !status.status_user_display.is_empty() {
        status.status_user_display
    } else {
        owner_login.clone()
    };
    if owner_login.is_empty() && owner_display_name.is_empty() {
        return Err(TailscaleIdentityUnavailable::VerificationUnavailable);
    }

    Ok(VerifiedLocalTailscale {
        scope: TailscaleOwnerScope {
            profile_id: None,
            control_authority,
            tailnet_stable_id: status.tailnet_stable_id,
            owner_user_id: status.owner_user_id,
            self_node_id: status.self_node_id,
        },
        owner_login,
        owner_display_name,
        magic_dns_name: status.magic_dns_name,
        magic_dns_suffix: status.magic_dns_suffix,
        tailscale_ips: status.tailscale_ips,
        tailscale_version: status.version,
        profile_source: ProfileVerificationSource::ReadOnlyPrefs,
    })
}

fn parse_exact_node_host_cidr(raw: &str) -> Option<IpAddr> {
    let trimmed = raw.trim();
    let (ip_str, prefix_str) = trimmed.split_once('/')?;
    let ip = canonical_ip(ip_str.parse::<IpAddr>().ok()?);
    let prefix: u8 = prefix_str.parse().ok()?;
    let expected_prefix = match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    if prefix == expected_prefix && is_tailscale_ip(ip) {
        Some(ip)
    } else {
        None
    }
}

fn validate_whois_response(
    local: &VerifiedLocalTailscale,
    expected_ip: IpAddr,
    whois: LocalWhoIsResponse,
) -> Result<VerifiedPeerNode, PeerVerificationError> {
    let node = whois
        .node
        .ok_or(PeerVerificationError::InconsistentIdentity)?;
    let user_profile = whois
        .user_profile
        .ok_or(PeerVerificationError::InconsistentIdentity)?;

    let stable_node_id =
        clean_id(&node.stable_id).ok_or(PeerVerificationError::InconsistentIdentity)?;
    if stable_node_id == local.scope.self_node_id {
        return Err(PeerVerificationError::SelfConnection);
    }
    if node.tags.as_ref().is_some_and(|tags| !tags.is_empty())
        || is_tagged_login_name(&user_profile.login_name)
    {
        return Err(PeerVerificationError::TaggedPeer);
    }
    if node.sharer != 0 || node.hostinfo.as_ref().is_some_and(|info| info.sharee_node) {
        return Err(PeerVerificationError::SharedPeer);
    }
    if node.user == 0 || user_profile.id == 0 {
        return Err(PeerVerificationError::TaggedPeer);
    }
    if node.user != user_profile.id {
        return Err(PeerVerificationError::InconsistentIdentity);
    }
    if !node.stable_tailnet_id.trim().is_empty() {
        let peer_tailnet =
            clean_id(&node.stable_tailnet_id).ok_or(PeerVerificationError::ConflictingTailnet)?;
        if peer_tailnet != local.scope.tailnet_stable_id {
            return Err(PeerVerificationError::ConflictingTailnet);
        }
    }

    let mut node_ips = Vec::new();
    for raw in &node.addresses {
        if let Some(ip) = parse_exact_node_host_cidr(raw) {
            if !node_ips.contains(&ip) {
                node_ips.push(ip);
            }
        }
    }
    if !node_ips.contains(&expected_ip) {
        return Err(PeerVerificationError::InconsistentIdentity);
    }
    if node.user != local.scope.owner_user_id {
        return Err(PeerVerificationError::DifferentOwner);
    }

    let canonical_dns_name =
        normalize_magic_dns(&node.name).ok_or(PeerVerificationError::InconsistentIdentity)?;
    let dot_suffix = format!(".{}", local.magic_dns_suffix);
    if !canonical_dns_name.ends_with(&dot_suffix) || canonical_dns_name.len() <= dot_suffix.len() {
        return Err(PeerVerificationError::InconsistentIdentity);
    }

    Ok(VerifiedPeerNode {
        stable_node_id,
        owner_user_id: node.user,
        canonical_dns_name,
        node_ips,
    })
}

fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

fn format_socket_addr_for_whois(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) => format!("{}:{}", v4.ip(), v4.port()),
        SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
    }
}

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

async fn http_get_over_stream<S>(
    mut stream: S,
    path: &str,
    basic_password: Option<&str>,
) -> Result<LocalApiResponse, LocalApiError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut request = format!(
        "GET {path} HTTP/1.1\r\nHost: {LOCALAPI_HOST}\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\n"
    );
    if let Some(password) = basic_password {
        let mut creds = Zeroizing::new(format!(":{password}"));
        let encoded = Zeroizing::new(STANDARD.encode(creds.as_bytes()));
        creds.clear();
        request.push_str("Authorization: Basic ");
        request.push_str(&encoded);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|_| LocalApiError::Transport)?;
    stream.flush().await.map_err(|_| LocalApiError::Transport)?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    let n = read_bounded_line(&mut reader, &mut status_line, 4096).await?;
    if n == 0 {
        return Err(LocalApiError::Transport);
    }
    let mut parts = status_line.split_whitespace();
    let proto = parts.next().unwrap_or("");
    if !proto.starts_with("HTTP/1.") {
        return Err(LocalApiError::Transport);
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(LocalApiError::Transport)?;

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for _ in 0..MAX_LOCALAPI_HEADERS {
        let mut line = String::new();
        let read = read_bounded_line(&mut reader, &mut line, 8192).await?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, val)) = line.split_once(':') {
            let name = name.trim();
            let val = val.trim();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = Some(val.parse().map_err(|_| LocalApiError::Transport)?);
            } else if name.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }

    let body = if chunked {
        read_chunked_body(&mut reader, MAX_LOCALAPI_RESPONSE_BYTES).await?
    } else if let Some(len) = content_length {
        if len > MAX_LOCALAPI_RESPONSE_BYTES {
            return Err(LocalApiError::Transport);
        }
        let mut buf = vec![0u8; len];
        reader
            .read_exact(&mut buf)
            .await
            .map_err(|_| LocalApiError::Transport)?;
        buf
    } else {
        let mut buf = Vec::new();
        let mut limited = reader.take((MAX_LOCALAPI_RESPONSE_BYTES + 1) as u64);
        limited
            .read_to_end(&mut buf)
            .await
            .map_err(|_| LocalApiError::Transport)?;
        if buf.len() > MAX_LOCALAPI_RESPONSE_BYTES {
            return Err(LocalApiError::Transport);
        }
        buf
    };

    Ok(LocalApiResponse { status, body })
}

async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    out: &mut String,
    max_bytes: usize,
) -> Result<usize, LocalApiError> {
    out.clear();
    let mut total = 0usize;
    loop {
        let buf = reader
            .fill_buf()
            .await
            .map_err(|_| LocalApiError::Transport)?;
        if buf.is_empty() {
            return Ok(total);
        }
        let newline = buf.iter().position(|&b| b == b'\n');
        let take = match newline {
            Some(pos) => pos + 1,
            None => buf.len(),
        };
        if total + take > max_bytes {
            return Err(LocalApiError::Transport);
        }
        let chunk = std::str::from_utf8(&buf[..take]).map_err(|_| LocalApiError::Transport)?;
        out.push_str(chunk);
        reader.consume(take);
        total += take;
        if newline.is_some() {
            return Ok(total);
        }
    }
}

async fn read_chunked_body<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Vec<u8>, LocalApiError> {
    let mut out = Vec::new();
    let mut size_line = String::new();
    loop {
        let n = read_bounded_line(reader, &mut size_line, 256).await?;
        if n == 0 {
            return Err(LocalApiError::Transport);
        }
        let hex_size = size_line.trim().split(';').next().unwrap_or("").trim();
        let chunk_len =
            usize::from_str_radix(hex_size, 16).map_err(|_| LocalApiError::Transport)?;
        if chunk_len == 0 {
            break;
        }
        if out.len().saturating_add(chunk_len) > max_bytes {
            return Err(LocalApiError::Transport);
        }
        let start = out.len();
        out.resize(start + chunk_len, 0);
        reader
            .read_exact(&mut out[start..])
            .await
            .map_err(|_| LocalApiError::Transport)?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .await
            .map_err(|_| LocalApiError::Transport)?;
        if crlf != *b"\r\n" {
            return Err(LocalApiError::Transport);
        }
    }
    Ok(out)
}

struct OsLocalApiTransport;

impl LocalApiTransport for OsLocalApiTransport {
    fn get<'a>(
        &'a self,
        path: &'a str,
        timeout: Duration,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LocalApiResponse, LocalApiError>> {
        Box::pin(async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(LocalApiError::Cancelled),
                res = tokio::time::timeout(timeout, os_localapi_get(path)) => match res {
                    Ok(inner) => inner,
                    Err(_) => Err(LocalApiError::TimedOut),
                }
            }
        })
    }
}

#[cfg(unix)]
fn check_root_or_self_owned_dir(path: &std::path::Path, allow_self: bool) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_dir() {
        return false;
    }
    let uid = meta.uid();
    let self_uid = unsafe { libc::geteuid() };
    let owner_ok = uid == 0 || (allow_self && uid == self_uid);
    // Reject world-writable directories (unless sticky, e.g., /tmp — never expected for system dirs).
    let mode = meta.mode();
    let not_world_writable = (mode & 0o002) == 0;
    let not_group_writable_if_root = uid != 0 || (mode & 0o020) == 0;
    owner_ok && not_world_writable && not_group_writable_if_root
}

#[cfg(unix)]
fn verify_root_owned_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.uid() != 0 || (meta.mode() & 0o022) != 0 {
        return false;
    }
    let mut current = path.parent();
    while let Some(dir) = current {
        let Ok(dm) = std::fs::symlink_metadata(dir) else {
            return false;
        };
        if !dm.file_type().is_dir() || dm.uid() != 0 || (dm.mode() & 0o022) != 0 {
            return false;
        }
        current = dir.parent();
    }
    true
}

#[cfg(target_os = "macos")]
fn read_macsys_sameuserproof() -> Result<(u16, Zeroizing<String>), LocalApiError> {
    use std::fs::OpenOptions;
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;

    let library = Path::new("/Library");
    let shared_dir = Path::new("/Library/Tailscale");
    let ipnport = shared_dir.join("ipnport");
    if !shared_dir.exists() {
        return Err(LocalApiError::NotInstalled);
    }
    if !check_root_or_self_owned_dir(library, false)
        || !check_root_or_self_owned_dir(shared_dir, false)
    {
        return Err(LocalApiError::Transport);
    }
    let link_meta = std::fs::symlink_metadata(&ipnport).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => LocalApiError::Disconnected,
        std::io::ErrorKind::PermissionDenied => LocalApiError::PermissionDenied,
        _ => LocalApiError::Transport,
    })?;
    if !link_meta.file_type().is_symlink() || link_meta.uid() != 0 {
        return Err(LocalApiError::Transport);
    }
    let target = std::fs::read_link(&ipnport).map_err(|_| LocalApiError::Transport)?;
    let port_str = target.to_str().ok_or(LocalApiError::Transport)?.trim();
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(LocalApiError::Transport);
    }
    let port: u16 = port_str.parse().map_err(|_| LocalApiError::Transport)?;
    if port == 0 {
        return Err(LocalApiError::Transport);
    }

    let proof_path = shared_dir.join(format!("sameuserproof-{port}"));
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&proof_path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => LocalApiError::Disconnected,
            std::io::ErrorKind::PermissionDenied => LocalApiError::PermissionDenied,
            _ => LocalApiError::Transport,
        })?;
    let proof_meta = file.metadata().map_err(|_| LocalApiError::Transport)?;
    if !proof_meta.file_type().is_file()
        || proof_meta.uid() != 0
        || (proof_meta.mode() & 0o002) != 0
        || proof_meta.len() > 256
    {
        return Err(LocalApiError::Transport);
    }
    let mut raw = Zeroizing::new(String::new());
    file.read_to_string(&mut raw)
        .map_err(|_| LocalApiError::Transport)?;
    let token = Zeroizing::new(raw.trim().to_owned());
    if token.is_empty() || token.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(LocalApiError::Transport);
    }
    Ok((port, token))
}

#[cfg(target_os = "macos")]
async fn read_macos_appstore_sameuserproof() -> Option<(u16, Zeroizing<String>)> {
    use std::path::Path;
    use std::process::Stdio;
    let lsof_path = Path::new("/usr/sbin/lsof");
    if !verify_root_owned_executable(lsof_path) {
        return None;
    }
    let uid = unsafe { libc::geteuid() };
    let mut cmd = tokio::process::Command::new(lsof_path);
    cmd.args(["-n", "-a", &format!("-u{uid}"), "-c", "IPNExtension", "-F"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let mut buf = Vec::new();
    let mut limited = stdout.take(64 * 1024);
    let read_res = limited.read_to_end(&mut buf).await;
    let status = child.wait().await.ok()?;
    if read_res.is_err() || !status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&buf);
    for line in text.lines() {
        let Some((_, after)) = line.split_once(".tailscale.ipn.macos/sameuserproof-") else {
            continue;
        };
        let Some((port_str, token)) = after.split_once('-') else {
            continue;
        };
        if let Ok(port) = port_str.parse::<u16>() {
            let token = token.trim();
            if port > 0
                && !token.is_empty()
                && token.len() <= 256
                && !token.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Some((port, Zeroizing::new(token.to_owned())));
            }
        }
    }
    None
}

#[cfg(unix)]
async fn get_over_unix_socket(
    sock_path: &std::path::Path,
    path: &str,
) -> Result<LocalApiResponse, LocalApiError> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let Some(parent) = sock_path.parent() else {
        return Err(LocalApiError::NotInstalled);
    };
    let meta = std::fs::symlink_metadata(sock_path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => LocalApiError::NotInstalled,
        std::io::ErrorKind::PermissionDenied => LocalApiError::PermissionDenied,
        _ => LocalApiError::Transport,
    })?;
    if !meta.file_type().is_socket() {
        return Err(LocalApiError::Transport);
    }
    let self_uid = unsafe { libc::geteuid() };
    let owner_ok = meta.uid() == 0 || meta.uid() == self_uid;
    if !owner_ok || !check_root_or_self_owned_dir(parent, true) {
        return Err(LocalApiError::Transport);
    }
    let stream = tokio::net::UnixStream::connect(sock_path)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => LocalApiError::PermissionDenied,
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound => {
                LocalApiError::Disconnected
            }
            _ => LocalApiError::Transport,
        })?;
    http_get_over_stream(stream, path, None).await
}

#[cfg(target_os = "macos")]
async fn os_localapi_get(path: &str) -> Result<LocalApiResponse, LocalApiError> {
    // 1. Standalone macOS Tailscale (`macsys`) via `/Library/Tailscale/sameuserproof-<port>`.
    let macsys_err = match read_macsys_sameuserproof() {
        Ok((port, token)) => {
            if let Ok(stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                return http_get_over_stream(stream, path, Some(token.as_str())).await;
            }
            Some(LocalApiError::Disconnected)
        }
        Err(err) => Some(err),
    };

    // 2. Mac App Store sandboxed Tailscale (`IPNExtension`).
    if let Some((port, token)) = read_macos_appstore_sameuserproof().await {
        if let Ok(stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
            return http_get_over_stream(stream, path, Some(token.as_str())).await;
        }
    }

    // 3. Open-source / Homebrew `tailscaled` Unix socket.
    match get_over_unix_socket(
        std::path::Path::new("/var/run/tailscale/tailscaled.sock"),
        path,
    )
    .await
    {
        Ok(resp) => Ok(resp),
        Err(LocalApiError::NotInstalled) => Err(macsys_err.unwrap_or(LocalApiError::NotInstalled)),
        Err(err) => Err(err),
    }
}

#[cfg(target_os = "linux")]
async fn os_localapi_get(path: &str) -> Result<LocalApiResponse, LocalApiError> {
    for candidate in [
        "/var/run/tailscale/tailscaled.sock",
        "/run/tailscale/tailscaled.sock",
    ] {
        match get_over_unix_socket(std::path::Path::new(candidate), path).await {
            Ok(resp) => return Ok(resp),
            Err(LocalApiError::NotInstalled) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(LocalApiError::NotInstalled)
}

#[cfg(windows)]
async fn os_localapi_get(path: &str) -> Result<LocalApiResponse, LocalApiError> {
    use tokio::net::windows::named_pipe::ClientOptions;
    use windows_sys::Win32::Storage::FileSystem::{SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT};

    const PIPE_NAME: &str = r"\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled";
    let mut opts = ClientOptions::new();
    opts.security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION);
    let client = opts.open(PIPE_NAME).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => LocalApiError::Disconnected,
        std::io::ErrorKind::PermissionDenied => LocalApiError::PermissionDenied,
        _ => LocalApiError::Transport,
    })?;
    http_get_over_stream(client, path, None).await
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
async fn os_localapi_get(_path: &str) -> Result<LocalApiResponse, LocalApiError> {
    Err(LocalApiError::NotInstalled)
}

// --- OS tunnel binding and ingress/egress enforcement ---

#[cfg(target_os = "macos")]
const IP_BOUND_IF: libc::c_int = 25;
#[cfg(target_os = "macos")]
const IPV6_BOUND_IF: libc::c_int = 125;

#[cfg(target_os = "macos")]
fn read_macos_sysctl_int(name: &str) -> Option<i32> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut value: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>();
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            (&mut value as *mut libc::c_int).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && len == std::mem::size_of::<libc::c_int>() {
        Some(value)
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn macos_strong_es_utun_enabled(is_ipv6: bool) -> bool {
    if is_ipv6 {
        let forwarding = read_macos_sysctl_int("net.inet6.ip6.forwarding");
        let check_if = read_macos_sysctl_int("net.inet6.ip6.check_interface");
        matches!(forwarding, Some(0)) && matches!(check_if, Some(v) if v >= 1)
    } else {
        let forwarding = read_macos_sysctl_int("net.inet.ip.forwarding");
        let check_if = read_macos_sysctl_int("net.inet.ip.check_interface");
        matches!(forwarding, Some(0)) && matches!(check_if, Some(v) if v >= 1)
    }
}

#[cfg(unix)]
fn unix_if_nametoindex(name: &str) -> Option<u32> {
    let cname = std::ffi::CString::new(name).ok()?;
    let idx = unsafe { libc::if_nametoindex(cname.as_ptr()) };
    (idx != 0).then_some(idx)
}

#[cfg(target_os = "macos")]
fn set_and_verify_macos_bound_if(fd: libc::c_int, is_ipv6: bool, if_index: u32) -> bool {
    let (level, opt) = if is_ipv6 {
        (libc::IPPROTO_IPV6, IPV6_BOUND_IF)
    } else {
        (libc::IPPROTO_IP, IP_BOUND_IF)
    };
    let rc = unsafe {
        libc::setsockopt(
            fd,
            level,
            opt,
            (&if_index as *const u32).cast(),
            std::mem::size_of::<u32>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return false;
    }
    get_macos_bound_if(fd, is_ipv6) == Some(if_index)
}

#[cfg(target_os = "macos")]
fn get_macos_bound_if(fd: libc::c_int, is_ipv6: bool) -> Option<u32> {
    let (level, opt) = if is_ipv6 {
        (libc::IPPROTO_IPV6, IPV6_BOUND_IF)
    } else {
        (libc::IPPROTO_IP, IP_BOUND_IF)
    };
    let mut got: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as libc::socklen_t;
    let rc = unsafe { libc::getsockopt(fd, level, opt, (&mut got as *mut u32).cast(), &mut len) };
    if rc == 0 && len == std::mem::size_of::<u32>() as libc::socklen_t {
        Some(got)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn set_and_verify_linux_bindtodevice(fd: libc::c_int, interface: &str) -> bool {
    let Ok(cname) = std::ffi::CString::new(interface) else {
        return false;
    };
    let bytes = cname.as_bytes_with_nul();
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            bytes.as_ptr().cast(),
            bytes.len() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return false;
    }
    get_linux_bindtodevice(fd).as_deref() == Some(interface)
}

#[cfg(target_os = "linux")]
fn get_linux_bindtodevice(fd: libc::c_int) -> Option<String> {
    let mut buf = [0u8; 64];
    let mut len = buf.len() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc != 0 || len == 0 {
        return None;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    std::str::from_utf8(&slice[..end]).ok().map(str::to_owned)
}

#[cfg(windows)]
fn windows_verify_strong_host_and_ifindex(
    local_ip: IpAddr,
    expected_iface: &str,
) -> Result<u32, TunnelProofError> {
    use windows_sys::Win32::Foundation::NO_ERROR;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIpInterfaceEntry, GetIpInterfaceTable, GetUnicastIpAddressTable,
        InitializeIpInterfaceEntry, MIB_IPINTERFACE_ROW, MIB_IPINTERFACE_TABLE,
        MIB_UNICASTIPADDRESS_TABLE,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    let _ = expected_iface;
    let family = match local_ip {
        IpAddr::V4(_) => AF_INET,
        IpAddr::V6(_) => AF_INET6,
    };

    // 1. Locate the exact InterfaceIndex owning `local_ip`.
    let mut unicast_table: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
    let rc = unsafe { GetUnicastIpAddressTable(family, &mut unicast_table) };
    if rc != NO_ERROR || unicast_table.is_null() {
        return Err(TunnelProofError::NoMatchingInterface);
    }
    let mut found_if_index: Option<u32> = None;
    let mut duplicate = false;
    unsafe {
        let count = (*unicast_table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*unicast_table).Table.as_ptr(), count);
        for row in rows {
            let row_ip = match local_ip {
                IpAddr::V4(_) if row.Address.si_family == AF_INET => {
                    let bytes = row.Address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes();
                    Some(IpAddr::V4(std::net::Ipv4Addr::from(bytes)))
                }
                IpAddr::V6(_) if row.Address.si_family == AF_INET6 => Some(IpAddr::V6(
                    std::net::Ipv6Addr::from(row.Address.Ipv6.sin6_addr.u.Byte),
                )),
                _ => None,
            };
            if row_ip == Some(local_ip) {
                if found_if_index.is_some() {
                    duplicate = true;
                } else {
                    found_if_index = Some(row.InterfaceIndex);
                }
            }
        }
        FreeMibTable(unicast_table.cast());
    }
    if duplicate {
        return Err(TunnelProofError::AmbiguousInterface);
    }
    let if_index = found_if_index.ok_or(TunnelProofError::NoMatchingInterface)?;
    if if_index == 0 {
        return Err(TunnelProofError::NoMatchingInterface);
    }

    // 2. Verify strong-host receive on the Tailscale interface via GetIpInterfaceEntry.
    let mut ts_row: MIB_IPINTERFACE_ROW = unsafe { std::mem::zeroed() };
    unsafe {
        InitializeIpInterfaceEntry(&mut ts_row);
        ts_row.Family = family;
        ts_row.InterfaceIndex = if_index;
    }
    if unsafe { GetIpInterfaceEntry(&mut ts_row) } != NO_ERROR || ts_row.WeakHostReceive != 0 {
        return Err(TunnelProofError::WeakHostIngress);
    }

    // 3. Check every competing interface in the same address family so none accepts weak-host
    //    packets destined for the Tailscale address.
    let mut if_table: *mut MIB_IPINTERFACE_TABLE = std::ptr::null_mut();
    let table_rc = unsafe { GetIpInterfaceTable(family, &mut if_table) };
    if table_rc != NO_ERROR || if_table.is_null() {
        return Err(TunnelProofError::WeakHostIngress);
    }
    let mut all_strong = true;
    unsafe {
        let count = (*if_table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*if_table).Table.as_ptr(), count);
        for row in rows {
            if !row.Connected {
                continue;
            }
            let mut check: MIB_IPINTERFACE_ROW = std::mem::zeroed();
            InitializeIpInterfaceEntry(&mut check);
            check.Family = family;
            check.InterfaceIndex = row.InterfaceIndex;
            if GetIpInterfaceEntry(&mut check) != NO_ERROR || check.WeakHostReceive != 0 {
                all_strong = false;
                break;
            }
        }
        FreeMibTable(if_table.cast());
    }
    if !all_strong {
        return Err(TunnelProofError::WeakHostIngress);
    }
    Ok(if_index)
}

#[cfg(windows)]
fn set_windows_unicast_if(
    raw_socket: std::os::windows::io::RawSocket,
    is_ipv6: bool,
    if_index: u32,
) -> bool {
    use windows_sys::Win32::Networking::WinSock::{
        setsockopt, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, IP_UNICAST_IF,
    };
    // Per Microsoft Winsock docs: IP_UNICAST_IF takes network byte order; IPV6_UNICAST_IF takes host byte order.
    let (level, opt, val) = if is_ipv6 {
        (IPPROTO_IPV6 as i32, IPV6_UNICAST_IF as i32, if_index)
    } else {
        (IPPROTO_IP as i32, IP_UNICAST_IF as i32, if_index.to_be())
    };
    let rc = unsafe {
        setsockopt(
            raw_socket as usize,
            level,
            opt,
            (&val as *const u32).cast(),
            std::mem::size_of::<u32>() as i32,
        )
    };
    rc == 0
}

pub(crate) fn verify_os_tunnel_for_ip(local_ip: IpAddr) -> Result<TunnelBinding, TunnelProofError> {
    let local_ip = canonical_ip(local_ip);
    if !is_tailscale_ip(local_ip) {
        return Err(TunnelProofError::NotTunnelInterface);
    }
    let addrs = if_addrs::get_if_addrs().map_err(|_| TunnelProofError::NoMatchingInterface)?;
    let mut matched: Vec<String> = Vec::new();
    for iface in addrs {
        if iface.is_loopback() || !iface.is_oper_up() {
            continue;
        }
        if canonical_ip(iface.ip()) == local_ip && !matched.contains(&iface.name) {
            matched.push(iface.name);
        }
    }
    if matched.is_empty() {
        return Err(TunnelProofError::NoMatchingInterface);
    }
    if matched.len() > 1 {
        return Err(TunnelProofError::AmbiguousInterface);
    }
    let interface = matched.remove(0);
    if !is_tailscale_interface(&interface) {
        return Err(TunnelProofError::NotTunnelInterface);
    }

    #[cfg(target_os = "macos")]
    {
        if !interface.to_ascii_lowercase().starts_with("utun") {
            return Err(TunnelProofError::NotTunnelInterface);
        }
        if !macos_strong_es_utun_enabled(local_ip.is_ipv6()) {
            return Err(TunnelProofError::WeakHostIngress);
        }
        let if_index =
            unix_if_nametoindex(&interface).ok_or(TunnelProofError::NoMatchingInterface)?;
        Ok(TunnelBinding {
            interface,
            if_index,
            local_ip,
        })
    }

    #[cfg(target_os = "linux")]
    {
        let if_index =
            unix_if_nametoindex(&interface).ok_or(TunnelProofError::NoMatchingInterface)?;
        Ok(TunnelBinding {
            interface,
            if_index,
            local_ip,
        })
    }

    #[cfg(windows)]
    {
        let if_index = windows_verify_strong_host_and_ifindex(local_ip, &interface)?;
        Ok(TunnelBinding {
            interface,
            if_index,
            local_ip,
        })
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = interface;
        Err(TunnelProofError::UnsupportedPlatform)
    }
}

/// Binds a Tailscale listener socket with exclusive OS tunnel enforcement when available.
/// Returns `(listener, tunnel_verified)`. If exclusive tunnel binding cannot be enforced,
/// preserves the conventional direct Tailscale listener with `tunnel_verified = false`.
pub(crate) fn bind_tailscale_tcp_listener(
    addr: SocketAddr,
    expected_interface: &str,
) -> std::io::Result<(tokio::net::TcpListener, bool)> {
    if let Ok(binding) = verify_os_tunnel_for_ip(addr.ip()) {
        if binding.interface == expected_interface {
            if let Ok(listener) = try_bind_exclusive_listener(addr, &binding) {
                return Ok((listener, true));
            }
        }
    }
    let std_listener = std::net::TcpListener::bind(addr)?;
    std_listener.set_nonblocking(true)?;
    Ok((tokio::net::TcpListener::from_std(std_listener)?, false))
}

fn try_bind_exclusive_listener(
    addr: SocketAddr,
    binding: &TunnelBinding,
) -> Result<tokio::net::TcpListener, TunnelProofError> {
    let socket = match addr {
        SocketAddr::V4(_) => tokio::net::TcpSocket::new_v4(),
        SocketAddr::V6(_) => tokio::net::TcpSocket::new_v6(),
    }
    .map_err(|_| TunnelProofError::SocketBindFailed)?;
    let _ = socket.set_reuseaddr(true);

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::io::AsRawFd;
        if addr.is_ipv6() {
            let one: libc::c_int = 1;
            let _ = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::IPPROTO_IPV6,
                    libc::IPV6_V6ONLY,
                    (&one as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                )
            };
        }
        if !set_and_verify_macos_bound_if(socket.as_raw_fd(), addr.is_ipv6(), binding.if_index) {
            return Err(TunnelProofError::SocketBindFailed);
        }
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        if addr.is_ipv6() {
            let one: libc::c_int = 1;
            let _ = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::IPPROTO_IPV6,
                    libc::IPV6_V6ONLY,
                    (&one as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                )
            };
        }
        if !set_and_verify_linux_bindtodevice(socket.as_raw_fd(), &binding.interface) {
            return Err(TunnelProofError::SocketBindFailed);
        }
    }

    #[cfg(windows)]
    {
        let _ = binding;
    }

    socket
        .bind(addr)
        .map_err(|_| TunnelProofError::SocketBindFailed)?;
    socket
        .listen(128)
        .map_err(|_| TunnelProofError::SocketBindFailed)
}

/// Verifies that an accepted TCP stream actually arrived over the verified Tailscale tunnel.
pub(crate) fn verify_accepted_tunnel_socket(
    tcp: &tokio::net::TcpStream,
    expected_interface: &str,
    local_addr: SocketAddr,
) -> bool {
    let Ok(binding) = verify_os_tunnel_for_ip(local_addr.ip()) else {
        return false;
    };
    if binding.interface != expected_interface {
        return false;
    }

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::io::AsRawFd;
        get_macos_bound_if(tcp.as_raw_fd(), local_addr.is_ipv6()) == Some(binding.if_index)
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        get_linux_bindtodevice(tcp.as_raw_fd()).as_deref() == Some(binding.interface.as_str())
    }

    #[cfg(windows)]
    {
        let _ = tcp;
        true
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = tcp;
        false
    }
}

/// Opens a numeric TCP connection bound exclusively to the verified local Tailscale tunnel.
/// Never performs DNS resolution or uses proxies.
pub(crate) async fn connect_tcp_bound(
    target: SocketAddr,
    binding: &TunnelBinding,
    deadline: tokio::time::Instant,
) -> Result<(tokio::net::TcpStream, SocketAddr, SocketAddr), std::io::Error> {
    if target.is_ipv6() != binding.local_ip.is_ipv6() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "address family mismatch between target and tunnel binding",
        ));
    }
    let socket = match target {
        SocketAddr::V4(_) => tokio::net::TcpSocket::new_v4()?,
        SocketAddr::V6(_) => tokio::net::TcpSocket::new_v6()?,
    };

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::io::AsRawFd;
        if !set_and_verify_macos_bound_if(socket.as_raw_fd(), target.is_ipv6(), binding.if_index) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "could not bind outbound socket to Tailscale tunnel interface",
            ));
        }
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        if !set_and_verify_linux_bindtodevice(socket.as_raw_fd(), &binding.interface) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "could not bind outbound socket to Tailscale tunnel device",
            ));
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        if !set_windows_unicast_if(socket.as_raw_socket(), target.is_ipv6(), binding.if_index) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "could not constrain outbound socket to Tailscale tunnel interface",
            ));
        }
    }

    socket.bind(SocketAddr::new(binding.local_ip, 0))?;
    let tcp = tokio::time::timeout_at(deadline, socket.connect(target))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    let local_addr = tcp.local_addr()?;
    let peer_addr = tcp.peer_addr()?;
    if canonical_ip(local_addr.ip()) != binding.local_ip
        || canonical_ip(peer_addr.ip()) != canonical_ip(target.ip())
        || peer_addr.port() != target.port()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "connected socket endpoints did not match verified Tailscale target",
        ));
    }

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::io::AsRawFd;
        if get_macos_bound_if(tcp.as_raw_fd(), target.is_ipv6()) != Some(binding.if_index) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "connected socket lost Tailscale interface binding",
            ));
        }
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        if get_linux_bindtodevice(tcp.as_raw_fd()).as_deref() != Some(binding.interface.as_str()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "connected socket lost Tailscale device binding",
            ));
        }
    }

    Ok((tcp, local_addr, peer_addr))
}

macro_rules! redacted_tailscale {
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

redacted_tailscale!(
    TailscaleOwnerScope,
    TailscaleNodeKey,
    VerifiedLocalTailscale,
    VerifiedPeerNode,
    ResolvedTailscaleTarget,
    TunnelBinding
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MockLocalApi {
        responses: Mutex<HashMap<String, Result<LocalApiResponse, LocalApiError>>>,
        requested: Mutex<Vec<String>>,
    }

    impl MockLocalApi {
        fn new() -> Self {
            Self {
                responses: Mutex::new(HashMap::new()),
                requested: Mutex::new(Vec::new()),
            }
        }

        fn set_json(&self, path: &str, status: u16, body: &str) {
            self.responses.lock().unwrap().insert(
                path.to_owned(),
                Ok(LocalApiResponse {
                    status,
                    body: body.as_bytes().to_vec(),
                }),
            );
        }

        fn set_err(&self, path: &str, err: LocalApiError) {
            self.responses
                .lock()
                .unwrap()
                .insert(path.to_owned(), Err(err));
        }

        fn requested_paths(&self) -> Vec<String> {
            self.requested.lock().unwrap().clone()
        }
    }

    impl LocalApiTransport for Arc<MockLocalApi> {
        fn get<'a>(
            &'a self,
            path: &'a str,
            _timeout: Duration,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<LocalApiResponse, LocalApiError>> {
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err(LocalApiError::Cancelled);
                }
                self.requested.lock().unwrap().push(path.to_owned());
                self.responses
                    .lock()
                    .unwrap()
                    .get(path)
                    .cloned()
                    .unwrap_or(Err(LocalApiError::Transport))
            })
        }
    }

    fn sample_status_json() -> &'static str {
        r#"{
            "Version": "1.106.4",
            "BackendState": "Running",
            "TUN": true,
            "CurrentTailnet": {
                "StableID": "T-self-1",
                "MagicDNSSuffix": "tail1a2b.ts.net",
                "MagicDNSEnabled": true
            },
            "Self": {
                "ID": "nSelf01",
                "UserID": 42,
                "DNSName": "macbook.tail1a2b.ts.net.",
                "TailscaleIPs": ["100.64.0.10", "fd7a:115c:a1e0::10"]
            },
            "User": {
                "42": {
                    "ID": 42,
                    "LoginName": "owner@example.com",
                    "DisplayName": "Owner"
                }
            }
        }"#
    }

    fn sample_current_profile_json(control_url: &str) -> String {
        format!(
            r#"{{
                "ID": "prof-1",
                "ControlURL": "{control_url}",
                "NodeID": "nSelf01",
                "UserProfile": {{
                    "ID": 42,
                    "LoginName": "owner@example.com",
                    "DisplayName": "Owner"
                }}
            }}"#
        )
    }

    fn sample_prefs_json(control_url: &str) -> String {
        format!(
            r#"{{
                "ControlURL": "{control_url}",
                "CorpDNS": true,
                "WantRunning": true,
                "LoggedOut": false,
                "Config": {{
                    "NodeID": "nSelf01",
                    "UserProfile": {{
                        "ID": 42,
                        "LoginName": "owner@example.com",
                        "DisplayName": "Owner"
                    }}
                }}
            }}"#
        )
    }

    struct WhoIsFixture<'a> {
        node_id: &'a str,
        user_id: u64,
        profile_user_id: u64,
        name: &'a str,
        addrs: &'a [&'a str],
        stable_tailnet_id: &'a str,
        tags: Option<&'a [&'a str]>,
        sharer: u64,
        sharee: bool,
    }

    fn sample_whois_json(f: WhoIsFixture<'_>) -> String {
        serde_json::json!({
            "Node": {
                "StableID": f.node_id,
                "User": f.user_id,
                "Sharer": f.sharer,
                "Name": f.name,
                "Addresses": f.addrs,
                "Tags": f.tags,
                "StableTailnetID": f.stable_tailnet_id,
                "Hostinfo": { "ShareeNode": f.sharee }
            },
            "UserProfile": {
                "ID": f.profile_user_id,
                "LoginName": "owner@example.com",
                "DisplayName": "Owner"
            }
        })
        .to_string()
    }

    #[tokio::test]
    async fn headless_profile_403_falls_back_to_verified_readonly_prefs_and_never_lists_profiles() {
        let mock = Arc::new(MockLocalApi::new());
        mock.set_json("/localapi/v0/status?peers=false", 200, sample_status_json());
        mock.set_json(
            "/localapi/v0/profiles/current",
            403,
            "profiles access denied",
        );
        mock.set_json(
            "/localapi/v0/prefs",
            200,
            &sample_prefs_json("https://login.tailscale.com"),
        );

        let provider = LocalApiTailscaleProvider::new(mock.clone());
        let cancel = CancellationToken::new();
        let verified = provider.probe_local_identity(&cancel).await.unwrap();
        assert_eq!(
            verified.profile_source,
            ProfileVerificationSource::ReadOnlyPrefs
        );
        assert_eq!(verified.scope.profile_id, None);
        assert_eq!(verified.scope.control_authority, DEFAULT_CONTROL_AUTHORITY);
        assert_eq!(verified.scope.tailnet_stable_id, "T-self-1");
        assert_eq!(verified.scope.owner_user_id, 42);
        assert_eq!(verified.scope.self_node_id, "nSelf01");

        let paths = mock.requested_paths();
        assert_eq!(
            paths,
            vec![
                "/localapi/v0/status?peers=false",
                "/localapi/v0/profiles/current",
                "/localapi/v0/prefs",
            ]
        );
        assert!(paths.iter().all(|p| p != "/localapi/v0/profiles/"));
    }

    #[tokio::test]
    async fn denied_profile_without_usable_prefs_refuses_verification() {
        let mock = Arc::new(MockLocalApi::new());
        mock.set_json("/localapi/v0/status?peers=false", 200, sample_status_json());
        mock.set_json(
            "/localapi/v0/profiles/current",
            403,
            "profiles access denied",
        );
        mock.set_json("/localapi/v0/prefs", 403, "prefs access denied");
        let provider = LocalApiTailscaleProvider::new(mock.clone());
        let err = provider
            .probe_local_identity(&CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(err, TailscaleIdentityUnavailable::ProfileAccessDenied);

        // Empty ControlURL in prefs is also rejected (never guess control authority).
        mock.set_json("/localapi/v0/prefs", 200, &sample_prefs_json(""));
        let err = provider
            .probe_local_identity(&CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(
            err,
            TailscaleIdentityUnavailable::UnverifiedControlAuthority
        );
    }

    #[tokio::test]
    async fn local_identity_rejects_userspace_tagged_and_mismatched_profiles() {
        let mock = Arc::new(MockLocalApi::new());
        let provider = LocalApiTailscaleProvider::new(mock.clone());
        let cancel = CancellationToken::new();

        // Userspace tunnel (TUN=false) is ineligible.
        mock.set_json(
            "/localapi/v0/status?peers=false",
            200,
            &sample_status_json().replace("\"TUN\": true", "\"TUN\": false"),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::UserspaceTunnel
        );

        // Tagged self node is ineligible.
        mock.set_json(
            "/localapi/v0/status?peers=false",
            200,
            &sample_status_json().replace(
                "\"UserID\": 42,",
                "\"UserID\": 42, \"Tags\": [\"tag:server\"],",
            ),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::TaggedDevice
        );

        // Current profile node mismatch is rejected.
        mock.set_json("/localapi/v0/status?peers=false", 200, sample_status_json());
        mock.set_json(
            "/localapi/v0/profiles/current",
            200,
            &sample_current_profile_json(DEFAULT_CONTROL_AUTHORITY)
                .replace("nSelf01", "nDifferent"),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::VerificationUnavailable
        );

        // Current profile valid path succeeds and populates profile_id.
        mock.set_json(
            "/localapi/v0/profiles/current",
            200,
            &sample_current_profile_json(DEFAULT_CONTROL_AUTHORITY),
        );
        let ok = provider.probe_local_identity(&cancel).await.unwrap();
        assert_eq!(ok.profile_source, ProfileVerificationSource::CurrentProfile);
        assert_eq!(ok.scope.profile_id.as_deref(), Some("prof-1"));
        assert_eq!(format!("{ok:?}"), "VerifiedLocalTailscale([redacted])");
        assert_eq!(format!("{:?}", ok.scope), "TailscaleOwnerScope([redacted])");
    }

    #[tokio::test]
    async fn whois_validates_owner_absent_vs_conflicting_tailnet_tags_shares_cidr_and_self() {
        let mock = Arc::new(MockLocalApi::new());
        mock.set_json("/localapi/v0/status?peers=false", 200, sample_status_json());
        mock.set_json(
            "/localapi/v0/profiles/current",
            200,
            &sample_current_profile_json(DEFAULT_CONTROL_AUTHORITY),
        );
        let provider = LocalApiTailscaleProvider::new(mock.clone());
        let cancel = CancellationToken::new();
        let local = provider.probe_local_identity(&cancel).await.unwrap();
        let local_sa: SocketAddr = "100.64.0.10:41920".parse().unwrap();
        let peer_sa: SocketAddr = "100.64.0.20:54321".parse().unwrap();
        let whois_path = "/localapi/v0/whois?addr=100.64.0.20%3A54321&proto=tcp";

        // 1. Absent peer StableTailnetID is accepted when everything else matches.
        mock.set_json(
            whois_path,
            200,
            &sample_whois_json(WhoIsFixture {
                node_id: "nPeer02",
                user_id: 42,
                profile_user_id: 42,
                name: "studio.tail1a2b.ts.net.",
                addrs: &["100.64.0.20/32", "fd7a:115c:a1e0::20/128"],
                stable_tailnet_id: "",
                tags: None,
                sharer: 0,
                sharee: false,
            }),
        );
        let peer = provider
            .verify_peer_endpoint(&local, local_sa, peer_sa, &cancel)
            .await
            .unwrap();
        assert_eq!(peer.stable_node_id, "nPeer02");
        assert_eq!(peer.canonical_dns_name, "studio.tail1a2b.ts.net");
        assert_eq!(format!("{peer:?}"), "VerifiedPeerNode([redacted])");

        // 2. Conflicting peer StableTailnetID is rejected.
        mock.set_json(
            whois_path,
            200,
            &sample_whois_json(WhoIsFixture {
                node_id: "nPeer02",
                user_id: 42,
                profile_user_id: 42,
                name: "studio.tail1a2b.ts.net.",
                addrs: &["100.64.0.20/32"],
                stable_tailnet_id: "T-other-99",
                tags: None,
                sharer: 0,
                sharee: false,
            }),
        );
        assert_eq!(
            provider
                .verify_peer_endpoint(&local, local_sa, peer_sa, &cancel)
                .await
                .unwrap_err(),
            PeerVerificationError::ConflictingTailnet
        );

        // 3. Tagged peer is rejected.
        mock.set_json(
            whois_path,
            200,
            &sample_whois_json(WhoIsFixture {
                node_id: "nPeer02",
                user_id: 42,
                profile_user_id: 42,
                name: "studio.tail1a2b.ts.net.",
                addrs: &["100.64.0.20/32"],
                stable_tailnet_id: "",
                tags: Some(&["tag:prod"]),
                sharer: 0,
                sharee: false,
            }),
        );
        assert_eq!(
            provider
                .verify_peer_endpoint(&local, local_sa, peer_sa, &cancel)
                .await
                .unwrap_err(),
            PeerVerificationError::TaggedPeer
        );

        // 4. Shared peer (Sharer != 0 or ShareeNode) is rejected.
        mock.set_json(
            whois_path,
            200,
            &sample_whois_json(WhoIsFixture {
                node_id: "nPeer02",
                user_id: 42,
                profile_user_id: 42,
                name: "studio.tail1a2b.ts.net.",
                addrs: &["100.64.0.20/32"],
                stable_tailnet_id: "",
                tags: None,
                sharer: 99,
                sharee: false,
            }),
        );
        assert_eq!(
            provider
                .verify_peer_endpoint(&local, local_sa, peer_sa, &cancel)
                .await
                .unwrap_err(),
            PeerVerificationError::SharedPeer
        );

        // 5. Different owner is rejected.
        mock.set_json(
            whois_path,
            200,
            &sample_whois_json(WhoIsFixture {
                node_id: "nPeer02",
                user_id: 77,
                profile_user_id: 77,
                name: "studio.tail1a2b.ts.net.",
                addrs: &["100.64.0.20/32"],
                stable_tailnet_id: "",
                tags: None,
                sharer: 0,
                sharee: false,
            }),
        );
        assert_eq!(
            provider
                .verify_peer_endpoint(&local, local_sa, peer_sa, &cancel)
                .await
                .unwrap_err(),
            PeerVerificationError::DifferentOwner
        );

        // 6. Mismatched Node.User != UserProfile.ID is rejected.
        mock.set_json(
            whois_path,
            200,
            &sample_whois_json(WhoIsFixture {
                node_id: "nPeer02",
                user_id: 42,
                profile_user_id: 77,
                name: "studio.tail1a2b.ts.net.",
                addrs: &["100.64.0.20/32"],
                stable_tailnet_id: "",
                tags: None,
                sharer: 0,
                sharee: false,
            }),
        );
        assert_eq!(
            provider
                .verify_peer_endpoint(&local, local_sa, peer_sa, &cancel)
                .await
                .unwrap_err(),
            PeerVerificationError::InconsistentIdentity
        );

        // 7. Non-host CIDR (/24 subnet route) is rejected as not an exact node address.
        mock.set_json(
            whois_path,
            200,
            &sample_whois_json(WhoIsFixture {
                node_id: "nPeer02",
                user_id: 42,
                profile_user_id: 42,
                name: "studio.tail1a2b.ts.net.",
                addrs: &["100.64.0.0/24"],
                stable_tailnet_id: "",
                tags: None,
                sharer: 0,
                sharee: false,
            }),
        );
        assert_eq!(
            provider
                .verify_peer_endpoint(&local, local_sa, peer_sa, &cancel)
                .await
                .unwrap_err(),
            PeerVerificationError::InconsistentIdentity
        );

        // 8. Self connection rejected before WhoIs.
        assert_eq!(
            provider
                .verify_peer_endpoint(&local, local_sa, local_sa, &cancel)
                .await
                .unwrap_err(),
            PeerVerificationError::SelfConnection
        );
    }

    #[test]
    fn scope_comparison_distinguishes_match_confirmed_change_and_temp_unverified() {
        let base = TailscaleOwnerScope {
            profile_id: Some("p1".into()),
            control_authority: DEFAULT_CONTROL_AUTHORITY.into(),
            tailnet_stable_id: "T1".into(),
            owner_user_id: 42,
            self_node_id: "n1".into(),
        };
        assert_eq!(base.compare_to_grant(&base), ScopeComparison::Matches);

        // Switching control authority (even with same tailnet/node/user) is a confirmed change.
        let other_auth = TailscaleOwnerScope {
            control_authority: "https://control.example.com".into(),
            ..base.clone()
        };
        assert_eq!(
            other_auth.compare_to_grant(&base),
            ScopeComparison::ConfirmedChange
        );

        // Switching profile ID is a confirmed change.
        let other_prof = TailscaleOwnerScope {
            profile_id: Some("p2".into()),
            ..base.clone()
        };
        assert_eq!(
            other_prof.compare_to_grant(&base),
            ScopeComparison::ConfirmedChange
        );

        // Temporarily losing PermitWrite (prefs-only check) suspends without wiping a profile-pinned grant.
        let prefs_only = TailscaleOwnerScope {
            profile_id: None,
            ..base.clone()
        };
        assert_eq!(
            prefs_only.compare_to_grant(&base),
            ScopeComparison::TemporarilyUnverified
        );
        // Conversely, a prefs-only grant matches both prefs-only and upgraded profile probes.
        assert_eq!(
            prefs_only.compare_to_grant(&prefs_only),
            ScopeComparison::Matches
        );
        assert_eq!(base.compare_to_grant(&prefs_only), ScopeComparison::Matches);
    }

    #[test]
    fn canonicalize_control_authority_normalizes_synonyms_and_rejects_invalid() {
        assert_eq!(
            canonicalize_control_authority("https://login.tailscale.com/"),
            Some(DEFAULT_CONTROL_AUTHORITY.into())
        );
        assert_eq!(
            canonicalize_control_authority("HTTPS://ControlPlane.Tailscale.com"),
            Some(DEFAULT_CONTROL_AUTHORITY.into())
        );
        assert_eq!(
            canonicalize_control_authority("https://hs.example.com:8443/"),
            Some("https://hs.example.com:8443".into())
        );
        for bad in [
            "",
            "http://controlplane.tailscale.com",
            "https://user:pass@controlplane.tailscale.com",
            "https://controlplane.tailscale.com?a=1",
            "https://controlplane.tailscale.com#frag",
            "not-a-url",
        ] {
            assert_eq!(canonicalize_control_authority(bad), None, "bad={bad:?}");
        }
    }

    struct MockDnsProvider {
        inner: LocalApiTailscaleProvider<Arc<MockLocalApi>>,
        dns: Mutex<HashMap<String, Result<Vec<IpAddr>, ResolveError>>>,
    }

    impl TailscaleProvider for MockDnsProvider {
        fn probe_local_identity<'a>(
            &'a self,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<VerifiedLocalTailscale, TailscaleIdentityUnavailable>> {
            self.inner.probe_local_identity(cancel)
        }

        fn verify_peer_endpoint<'a>(
            &'a self,
            local: &'a VerifiedLocalTailscale,
            local_addr: SocketAddr,
            peer_addr: SocketAddr,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<VerifiedPeerNode, PeerVerificationError>> {
            self.inner
                .verify_peer_endpoint(local, local_addr, peer_addr, cancel)
        }

        fn verify_peer_ip<'a>(
            &'a self,
            local: &'a VerifiedLocalTailscale,
            peer_ip: IpAddr,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<VerifiedPeerNode, PeerVerificationError>> {
            self.inner.verify_peer_ip(local, peer_ip, cancel)
        }

        fn lookup_dns_absolute<'a>(
            &'a self,
            fqdn: &'a str,
            _port: u16,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, ResolveError>> {
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err(ResolveError::Cancelled);
                }
                self.dns
                    .lock()
                    .unwrap()
                    .get(fqdn)
                    .cloned()
                    .unwrap_or(Err(ResolveError::NotFound))
            })
        }
    }

    #[tokio::test]
    async fn resolve_magicdns_destination_checks_all_answers_dual_stack_mixed_self_and_cancel() {
        let mock = Arc::new(MockLocalApi::new());
        mock.set_json("/localapi/v0/status?peers=false", 200, sample_status_json());
        mock.set_json(
            "/localapi/v0/profiles/current",
            200,
            &sample_current_profile_json(DEFAULT_CONTROL_AUTHORITY),
        );
        let studio_whois = sample_whois_json(WhoIsFixture {
            node_id: "nStudio01",
            user_id: 42,
            profile_user_id: 42,
            name: "studio.tail1a2b.ts.net.",
            addrs: &["100.64.0.20/32", "fd7a:115c:a1e0::20/128"],
            stable_tailnet_id: "",
            tags: None,
            sharer: 0,
            sharee: false,
        });
        mock.set_json(
            "/localapi/v0/whois?addr=100.64.0.20&proto=tcp",
            200,
            &studio_whois,
        );
        mock.set_json(
            "/localapi/v0/whois?addr=fd7a%3A115c%3Aa1e0%3A%3A20&proto=tcp",
            200,
            &studio_whois,
        );
        mock.set_json(
            "/localapi/v0/whois?addr=100.64.0.21&proto=tcp",
            200,
            &sample_whois_json(WhoIsFixture {
                node_id: "nOther02",
                user_id: 42,
                profile_user_id: 42,
                name: "studio.tail1a2b.ts.net.",
                addrs: &["100.64.0.21/32"],
                stable_tailnet_id: "",
                tags: None,
                sharer: 0,
                sharee: false,
            }),
        );

        let provider = MockDnsProvider {
            inner: LocalApiTailscaleProvider::new(mock.clone()),
            dns: Mutex::new(HashMap::new()),
        };
        let cancel = CancellationToken::new();

        // 1. Dual-stack IPv4 + IPv6 for the same single node succeeds (IPv4 ordered first).
        provider.dns.lock().unwrap().insert(
            "studio.tail1a2b.ts.net".into(),
            Ok(vec![
                "fd7a:115c:a1e0::20".parse().unwrap(),
                "100.64.0.20".parse().unwrap(),
            ]),
        );
        let resolved = provider
            .resolve_magicdns_destination("studio.tail1a2b.ts.net", 41921, &cancel)
            .await
            .unwrap();
        assert_eq!(resolved.peer.stable_node_id, "nStudio01");
        assert_eq!(
            resolved.addresses,
            vec![
                "100.64.0.20:41921".parse().unwrap(),
                "[fd7a:115c:a1e0::20]:41921".parse().unwrap(),
            ]
        );

        // 2. Mixed answers pointing to two different nodes are rejected.
        provider.dns.lock().unwrap().insert(
            "studio.tail1a2b.ts.net".into(),
            Ok(vec![
                "100.64.0.20".parse().unwrap(),
                "100.64.0.21".parse().unwrap(),
            ]),
        );
        assert_eq!(
            provider
                .resolve_magicdns_destination("studio.tail1a2b.ts.net", 41920, &cancel)
                .await
                .unwrap_err(),
            ResolveError::MixedOrInvalidAnswers
        );

        // 3. Non-Tailscale IP mixed into DNS answers is rejected.
        provider.dns.lock().unwrap().insert(
            "studio.tail1a2b.ts.net".into(),
            Ok(vec![
                "100.64.0.20".parse().unwrap(),
                "192.168.1.50".parse().unwrap(),
            ]),
        );
        assert_eq!(
            provider
                .resolve_magicdns_destination("studio.tail1a2b.ts.net", 41920, &cancel)
                .await
                .unwrap_err(),
            ResolveError::MixedOrInvalidAnswers
        );

        // 4. Self target by name or by resolved IP is rejected.
        assert_eq!(
            provider
                .resolve_magicdns_destination("macbook.tail1a2b.ts.net", 41920, &cancel)
                .await
                .unwrap_err(),
            ResolveError::SelfTarget
        );
        provider.dns.lock().unwrap().insert(
            "studio.tail1a2b.ts.net".into(),
            Ok(vec!["100.64.0.10".parse().unwrap()]),
        );
        assert_eq!(
            provider
                .resolve_magicdns_destination("studio.tail1a2b.ts.net", 41920, &cancel)
                .await
                .unwrap_err(),
            ResolveError::SelfTarget
        );

        // 5. Canonical DNS name mismatch is rejected.
        provider.dns.lock().unwrap().insert(
            "alias.tail1a2b.ts.net".into(),
            Ok(vec!["100.64.0.20".parse().unwrap()]),
        );
        assert_eq!(
            provider
                .resolve_magicdns_destination("alias.tail1a2b.ts.net", 41920, &cancel)
                .await
                .unwrap_err(),
            ResolveError::NameMismatch
        );

        // 6. Cancelled token aborts immediately.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert_eq!(
            provider
                .resolve_magicdns_destination("studio.tail1a2b.ts.net", 41920, &cancelled)
                .await
                .unwrap_err(),
            ResolveError::Cancelled
        );
    }

    #[tokio::test]
    async fn http_get_over_stream_handles_content_length_chunked_and_size_cap() {
        use tokio::io::AsyncWriteExt;

        // Content-Length response with Basic auth header check.
        let (client, mut server) = tokio::io::duplex(4096);
        let srv = tokio::spawn(async move {
            let mut req_buf = [0u8; 512];
            let n = server.read(&mut req_buf).await.unwrap();
            let req = std::str::from_utf8(&req_buf[..n]).unwrap();
            assert!(req.contains("GET /localapi/v0/status?peers=false HTTP/1.1\r\n"));
            assert!(req.contains("Host: local-tailscaled.sock\r\n"));
            assert!(req.contains("Authorization: Basic "));
            let body = r#"{"ok":true}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            server.write_all(resp.as_bytes()).await.unwrap();
        });
        let resp = http_get_over_stream(client, "/localapi/v0/status?peers=false", Some("tok"))
            .await
            .unwrap();
        srv.await.unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, br#"{"ok":true}"#);

        // Chunked response.
        let (client, mut server) = tokio::io::duplex(4096);
        let srv = tokio::spawn(async move {
            let mut req_buf = [0u8; 512];
            let _ = server.read(&mut req_buf).await.unwrap();
            server
                .write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n1\r\n!\r\n0\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let resp = http_get_over_stream(client, "/localapi/v0/prefs", None)
            .await
            .unwrap();
        srv.await.unwrap();
        assert_eq!(resp.body, b"hello!");

        // Oversized Content-Length is rejected cleanly without allocating unbounded memory.
        let (client, mut server) = tokio::io::duplex(4096);
        let srv = tokio::spawn(async move {
            let mut req_buf = [0u8; 512];
            let _ = server.read(&mut req_buf).await.unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                MAX_LOCALAPI_RESPONSE_BYTES + 1
            );
            server.write_all(resp.as_bytes()).await.unwrap();
        });
        assert_eq!(
            http_get_over_stream(client, "/localapi/v0/prefs", None)
                .await
                .unwrap_err(),
            LocalApiError::Transport
        );
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn transport_errors_and_non_tailscale_tunnel_checks_map_cleanly() {
        let mock = Arc::new(MockLocalApi::new());
        let provider = LocalApiTailscaleProvider::new(mock.clone());
        let cancel = CancellationToken::new();

        for (api_err, expected) in [
            (
                LocalApiError::NotInstalled,
                TailscaleIdentityUnavailable::NotInstalled,
            ),
            (
                LocalApiError::Disconnected,
                TailscaleIdentityUnavailable::Disconnected,
            ),
            (
                LocalApiError::PermissionDenied,
                TailscaleIdentityUnavailable::ProfileAccessDenied,
            ),
            (
                LocalApiError::TimedOut,
                TailscaleIdentityUnavailable::VerificationUnavailable,
            ),
        ] {
            mock.set_err("/localapi/v0/status?peers=false", api_err);
            assert_eq!(
                provider.probe_local_identity(&cancel).await.unwrap_err(),
                expected
            );
        }

        // Non-Tailscale IPs never pass OS tunnel proof.
        assert_eq!(
            verify_os_tunnel_for_ip("127.0.0.1".parse().unwrap()).unwrap_err(),
            TunnelProofError::NotTunnelInterface
        );
        assert_eq!(
            verify_os_tunnel_for_ip("192.168.1.5".parse().unwrap()).unwrap_err(),
            TunnelProofError::NotTunnelInterface
        );

        // Family mismatch between target and tunnel binding is rejected before creating a socket.
        let binding = TunnelBinding {
            interface: "utun99".into(),
            if_index: 99,
            local_ip: "100.64.0.10".parse().unwrap(),
        };
        let err = connect_tcp_bound(
            "[fd7a:115c:a1e0::20]:41920".parse().unwrap(),
            &binding,
            tokio::time::Instant::now() + Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }
}
