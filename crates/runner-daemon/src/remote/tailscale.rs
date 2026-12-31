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
const MAX_CONCURRENT_DNS_LOOKUPS: usize = 8;
const MAX_ID_LEN: usize = 512;
const MAX_DNS_ANSWERS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProfileVerificationSource {
    /// Verified via `GET /localapi/v0/profiles/current` (`PermitWrite`).
    CurrentProfile,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TailscaleOwnerScope {
    pub profile_id: String,
    pub control_authority: String,
    pub tailnet_stable_id: String,
    pub owner_user_id: u64,
    pub self_node_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopeComparison {
    Matches,
    /// Confirmed switch to a different profile, control server, tailnet, account, or node.
    ConfirmedChange,
}

impl TailscaleOwnerScope {
    pub(crate) fn compare_to_grant(&self, grant: &Self) -> ScopeComparison {
        if self.profile_id == grant.profile_id
            && self.control_authority == grant.control_authority
            && self.tailnet_stable_id == grant.tailnet_stable_id
            && self.owner_user_id == grant.owner_user_id
            && self.self_node_id == grant.self_node_id
        {
            ScopeComparison::Matches
        } else {
            ScopeComparison::ConfirmedChange
        }
    }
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
    IpForwardingEnabled,
    TunnelProofUnavailable,
    VerificationUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerVerificationError {
    SelfConnection,
    NotTailscaleEndpoint,
    DifferentOwner,
    TaggedPeer,
    SharedPeer,
    Expired,
    ConflictingTailnet,
    InconsistentIdentity,
    NotFound,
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
    #[allow(dead_code)]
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
                if v4.len() + v6.len() > MAX_DNS_ANSWERS {
                    return Err(ResolveError::MixedOrInvalidAnswers);
                }
            }
            let ordered_ips: Vec<IpAddr> = v4.into_iter().chain(v6).collect();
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
    /// Interface enumeration succeeded and the IP is not assigned to any up non-loopback interface.
    NoMatchingInterface,
    /// OS interface enumeration, interface-index lookup, or unicast-table lookup failed.
    #[allow(dead_code)]
    InterfaceLookupFailed,
    AmbiguousInterface,
    NotTunnelInterface,
    #[allow(dead_code)]
    IpForwardingEnabled,
    #[allow(dead_code)]
    WeakHostIngress,
    SocketBindFailed,
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    UnsupportedPlatform,
}

/// Classifies macOS per-family `forwarding` and `check_interface` sysctls on an
/// otherwise matched `utun` tunnel.
///
/// XNU (`ip_input.c` / `ip6_input.c`) enforces `utun` Hybrid (`1`) or Strong (`2`) ES
/// drops only when `forwarding == 0 && check_interface in {1, 2}`. Forwarding is
/// attributed only on positive local evidence with a known Hybrid/Strong mode
/// (`forwarding > 0 && check_interface in {1, 2}`); unreadable, disabled, or unknown
/// positive modes fail closed as generic `WeakHostIngress`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn classify_macos_tunnel_sysctls(
    forwarding: Option<i32>,
    check_interface: Option<i32>,
) -> Result<(), TunnelProofError> {
    match (forwarding, check_interface) {
        (Some(0), Some(1 | 2)) => Ok(()),
        (Some(fwd), Some(1 | 2)) if fwd > 0 => Err(TunnelProofError::IpForwardingEnabled),
        _ => Err(TunnelProofError::WeakHostIngress),
    }
}

/// Aggregates per-IP host tunnel checks across all `Self.TailscaleIPs`.
///
/// Matches `direct_listener`'s requirement that every OS-present Tailscale address bound
/// by the host verifies exclusive tunnel enforcement (order-independent across families).
/// Addresses absent from OS interfaces (`NoMatchingInterface`) are not bound by the host
/// listener, while any failing OS-present address blocks name pairing. Forwarding is
/// reported only when every failing OS-present address failed specifically with
/// `IpForwardingEnabled`.
pub(crate) fn classify_host_tunnel_checks(
    results: &[Result<TunnelBinding, TunnelProofError>],
) -> Result<(), TailscaleIdentityUnavailable> {
    let mut verified_count = 0usize;
    let mut present_failures = Vec::new();
    for res in results {
        match res {
            Ok(_) => verified_count += 1,
            Err(TunnelProofError::NoMatchingInterface) => {}
            Err(err) => present_failures.push(*err),
        }
    }
    if present_failures.is_empty() && verified_count > 0 {
        return Ok(());
    }
    if !present_failures.is_empty()
        && present_failures
            .iter()
            .all(|err| *err == TunnelProofError::IpForwardingEnabled)
    {
        return Err(TailscaleIdentityUnavailable::IpForwardingEnabled);
    }
    Err(TailscaleIdentityUnavailable::TunnelProofUnavailable)
}

/// Classifies local client tunnel-proof errors when no resolved family could be dialed.
///
/// Forwarding is reported only when no connected socket failed verification and every
/// OS-present family failed specifically with `IpForwardingEnabled`.
pub(crate) fn classify_client_tunnel_proof_errors(
    errors: &[TunnelProofError],
    unverified_connected: bool,
) -> TailscaleIdentityUnavailable {
    if unverified_connected {
        return TailscaleIdentityUnavailable::TunnelProofUnavailable;
    }
    let present_failures: Vec<TunnelProofError> = errors
        .iter()
        .copied()
        .filter(|err| *err != TunnelProofError::NoMatchingInterface)
        .collect();
    if !present_failures.is_empty()
        && present_failures
            .iter()
            .all(|err| *err == TunnelProofError::IpForwardingEnabled)
    {
        TailscaleIdentityUnavailable::IpForwardingEnabled
    } else {
        TailscaleIdentityUnavailable::TunnelProofUnavailable
    }
}

type BlockingDnsLookupFn = Arc<dyn Fn(String, u16) -> std::io::Result<Vec<IpAddr>> + Send + Sync>;

fn system_blocking_dns_lookup(rooted_fqdn: String, port: u16) -> std::io::Result<Vec<IpAddr>> {
    use std::net::ToSocketAddrs;
    let iter = (rooted_fqdn.as_str(), port).to_socket_addrs()?;
    Ok(iter.map(|sa| canonical_ip(sa.ip())).collect())
}

pub(crate) struct LocalApiTailscaleProvider<T: LocalApiTransport> {
    transport: T,
    limiter: Arc<Semaphore>,
    dns_limiter: Arc<Semaphore>,
    dns_lookup_fn: BlockingDnsLookupFn,
}

impl<T: LocalApiTransport> LocalApiTailscaleProvider<T> {
    pub(crate) fn new(transport: T) -> Self {
        Self {
            transport,
            limiter: Arc::new(Semaphore::new(MAX_CONCURRENT_LOCALAPI_REQUESTS)),
            dns_limiter: Arc::new(Semaphore::new(MAX_CONCURRENT_DNS_LOOKUPS)),
            dns_lookup_fn: Arc::new(system_blocking_dns_lookup),
        }
    }

    #[cfg(test)]
    fn with_dns_resolver(
        transport: T,
        dns_concurrency: usize,
        dns_lookup_fn: BlockingDnsLookupFn,
    ) -> Self {
        Self {
            transport,
            limiter: Arc::new(Semaphore::new(MAX_CONCURRENT_LOCALAPI_REQUESTS)),
            dns_limiter: Arc::new(Semaphore::new(dns_concurrency)),
            dns_lookup_fn,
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
                // Full profile verification (`LoginProfile.ID`) is mandatory; `GET /localapi/v0/prefs`
                // does not expose `LoginProfile.ID`, so a 401/403 denial fails closed and offers a link.
                401 | 403 => Err(TailscaleIdentityUnavailable::ProfileAccessDenied),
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
            let deadline = tokio::time::Instant::now() + DNS_LOOKUP_TIMEOUT;
            let permit = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ResolveError::Cancelled),
                res = tokio::time::timeout_at(deadline, self.dns_limiter.clone().acquire_owned()) => {
                    match res {
                        Ok(Ok(permit)) => permit,
                        Ok(Err(_)) | Err(_) => return Err(ResolveError::VerificationUnavailable),
                    }
                }
            };
            let lookup_fn = self.dns_lookup_fn.clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            // Hold the permit inside the blocking job until OS DNS resolution actually exits
            // so cancelled or timed-out lookups cannot spawn unbounded blocking resolver threads.
            // Drop the permit before sending the result so callers waking on `rx` observe freed capacity.
            tokio::task::spawn_blocking(move || {
                let res = (lookup_fn)(rooted, port);
                drop(permit);
                let _ = tx.send(res);
            });
            let addrs = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ResolveError::Cancelled),
                res = tokio::time::timeout_at(deadline, rx) => match res {
                    Ok(Ok(Ok(addrs))) => addrs,
                    Ok(Ok(Err(_))) => return Err(ResolveError::NotFound),
                    Ok(Err(_)) | Err(_) => return Err(ResolveError::VerificationUnavailable),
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
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "Expired", default)]
    expired: bool,
    #[serde(rename = "InNetworkMap", default)]
    in_network_map: Option<bool>,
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
    #[serde(rename = "Expired", default)]
    expired: bool,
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
    if self_node.expired || !self_node.online || self_node.in_network_map == Some(false) {
        return Err(TailscaleIdentityUnavailable::Disconnected);
    }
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
            profile_id,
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
    if node.expired {
        return Err(PeerVerificationError::Expired);
    }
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

#[cfg(target_os = "macos")]
fn read_macsys_ipnport() -> Result<u16, LocalApiError> {
    use std::os::unix::fs::MetadataExt;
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
    Ok(port)
}

#[cfg(target_os = "macos")]
fn read_macsys_sameuserproof() -> Result<(u16, Zeroizing<String>), LocalApiError> {
    use std::fs::OpenOptions;
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;

    let port = read_macsys_ipnport()?;
    let shared_dir = Path::new("/Library/Tailscale");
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
fn macos_find_loopback_tcp_uid(
    local_port: u16,
    foreign_port: Option<u16>,
) -> Result<Option<u32>, LocalApiError> {
    // Public macOS 64-bit TCP PCB sysctl (`net.inet.tcp.pcblist64`) layout from
    // `<sys/socketvar.h>`, `<netinet/in_pcb.h>`, `<netinet/tcp_fsm.h>`, `<netinet/tcp_var.h>`
    // (`#pragma pack(4)`). We validate `xig_len`, `xt_len`, `xi_len`, and `xso_len` defensively
    // so any future ABI change fails closed instead of reading mismatched offsets.
    const XINPGEN_LEN: usize = 24;
    const MIN_XTCPCB64_LEN: usize = 472;
    const XSOCKET64_LEN: u32 = 108;
    const OFF_FPORT: usize = 20;
    const OFF_LPORT: usize = 22;
    const OFF_VFLAG: usize = 96;
    const OFF_FADDR4: usize = 112;
    const OFF_LADDR4: usize = 128;
    const OFF_XSO_LEN: usize = 148;
    const OFF_SO_UID: usize = 252;
    const OFF_T_STATE: usize = 292;
    const INP_IPV4: u8 = 0x1;
    const TCPS_LISTEN: i32 = 1;
    const TCPS_ESTABLISHED: i32 = 4;
    const LOOPBACK_V4: [u8; 4] = [127, 0, 0, 1];

    let name =
        std::ffi::CString::new("net.inet.tcp.pcblist64").map_err(|_| LocalApiError::Transport)?;
    let mut size: usize = 0;
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size < XINPGEN_LEN {
        return Err(LocalApiError::Transport);
    }
    let mut alloc = size.saturating_add(size / 4).saturating_add(4096);
    let mut buf = vec![0u8; alloc];
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut alloc,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || alloc < XINPGEN_LEN {
        return Err(LocalApiError::Transport);
    }
    buf.truncate(alloc);

    let read_u32 = |slice: &[u8], off: usize| -> u32 {
        u32::from_ne_bytes(slice[off..off + 4].try_into().unwrap())
    };
    let read_i32 = |slice: &[u8], off: usize| -> i32 {
        i32::from_ne_bytes(slice[off..off + 4].try_into().unwrap())
    };
    let read_be_u16 = |slice: &[u8], off: usize| -> u16 {
        u16::from_be_bytes(slice[off..off + 2].try_into().unwrap())
    };

    let head_len = read_u32(&buf, 0) as usize;
    if head_len < XINPGEN_LEN || head_len > buf.len() {
        return Err(LocalApiError::Transport);
    }
    let mut off = head_len;
    while off.saturating_add(XINPGEN_LEN) <= buf.len() {
        let xt_len = read_u32(&buf, off) as usize;
        if xt_len == XINPGEN_LEN {
            break;
        }
        if xt_len < MIN_XTCPCB64_LEN || off.saturating_add(xt_len) > buf.len() {
            return Err(LocalApiError::Transport);
        }
        let rec = &buf[off..off + xt_len];
        if read_u32(rec, OFF_XSO_LEN) != XSOCKET64_LEN {
            return Err(LocalApiError::Transport);
        }
        if (rec[OFF_VFLAG] & INP_IPV4) != 0 {
            let lport = read_be_u16(rec, OFF_LPORT);
            let fport = read_be_u16(rec, OFF_FPORT);
            let laddr = &rec[OFF_LADDR4..OFF_LADDR4 + 4];
            let faddr = &rec[OFF_FADDR4..OFF_FADDR4 + 4];
            let t_state = read_i32(rec, OFF_T_STATE);
            let matches = match foreign_port {
                None => laddr == LOOPBACK_V4 && lport == local_port && t_state == TCPS_LISTEN,
                Some(fp) => {
                    laddr == LOOPBACK_V4
                        && faddr == LOOPBACK_V4
                        && lport == local_port
                        && fport == fp
                        && t_state == TCPS_ESTABLISHED
                }
            };
            if matches {
                return Ok(Some(read_u32(rec, OFF_SO_UID)));
            }
        }
        off += xt_len;
    }
    Ok(None)
}

#[cfg(target_os = "macos")]
fn macos_loopback_listener_uid(port: u16) -> Result<Option<u32>, LocalApiError> {
    macos_find_loopback_tcp_uid(port, None)
}

#[cfg(target_os = "macos")]
fn macos_loopback_peer_uid(local_port: u16, peer_port: u16) -> Result<Option<u32>, LocalApiError> {
    macos_find_loopback_tcp_uid(peer_port, Some(local_port))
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
    //    Verify both the listening socket and the connected peer socket are owned by root (uid 0)
    //    and that `/Library/Tailscale/ipnport` still points to the same port before transmitting
    //    the Basic auth token, so a stale `ipnport` can never select an unrelated user listener.
    //    Mac App Store sandboxed `IPNExtension` is intentionally left unavailable until an
    //    authenticated endpoint is established.
    let macsys_err = match read_macsys_sameuserproof() {
        Ok((port, token)) => {
            if macos_loopback_listener_uid(port).ok() == Some(Some(0)) {
                if let Ok(stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                    let local_port = stream.local_addr().ok().map(|sa| sa.port());
                    let peer_is_root = local_port
                        .is_some_and(|lp| macos_loopback_peer_uid(lp, port).ok() == Some(Some(0)));
                    let port_still_current = read_macsys_ipnport().ok() == Some(port);
                    if peer_is_root && port_still_current {
                        return http_get_over_stream(stream, path, Some(token.as_str())).await;
                    }
                    drop(stream);
                }
            }
            Some(LocalApiError::Disconnected)
        }
        Err(err) => Some(err),
    };

    // 2. Open-source / Homebrew `tailscaled` Unix socket.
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
fn macos_verify_strong_es_utun(is_ipv6: bool) -> Result<(), TunnelProofError> {
    let (forwarding, check_if) = if is_ipv6 {
        (
            read_macos_sysctl_int("net.inet6.ip6.forwarding"),
            read_macos_sysctl_int("net.inet6.ip6.check_interface"),
        )
    } else {
        (
            read_macos_sysctl_int("net.inet.ip.forwarding"),
            read_macos_sysctl_int("net.inet.ip.check_interface"),
        )
    };
    classify_macos_tunnel_sysctls(forwarding, check_if)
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

    // 1. Locate the exact InterfaceIndex owning `local_ip` (already matched in `get_if_addrs`).
    let mut unicast_table: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
    let rc = unsafe { GetUnicastIpAddressTable(family, &mut unicast_table) };
    if rc != NO_ERROR || unicast_table.is_null() {
        return Err(TunnelProofError::InterfaceLookupFailed);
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
    let if_index = found_if_index.ok_or(TunnelProofError::InterfaceLookupFailed)?;
    if if_index == 0 {
        return Err(TunnelProofError::InterfaceLookupFailed);
    }

    // 2. Verify strong-host receive on the Tailscale interface via GetIpInterfaceEntry.
    let mut ts_row: MIB_IPINTERFACE_ROW = unsafe { std::mem::zeroed() };
    unsafe {
        InitializeIpInterfaceEntry(&mut ts_row);
        ts_row.Family = family;
        ts_row.InterfaceIndex = if_index;
    }
    if unsafe { GetIpInterfaceEntry(&mut ts_row) } != NO_ERROR || ts_row.WeakHostReceive {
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
            if GetIpInterfaceEntry(&mut check) != NO_ERROR || check.WeakHostReceive {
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
        (IPPROTO_IPV6, IPV6_UNICAST_IF, if_index)
    } else {
        (IPPROTO_IP, IP_UNICAST_IF, if_index.to_be())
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

pub(crate) fn interface_index_for_candidate(ip: IpAddr, interface: &str) -> Option<u32> {
    #[cfg(unix)]
    {
        let _ = ip;
        unix_if_nametoindex(interface)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::NO_ERROR;
        use windows_sys::Win32::NetworkManagement::IpHelper::{
            FreeMibTable, GetUnicastIpAddressTable, MIB_UNICASTIPADDRESS_TABLE,
        };
        use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

        let _ = interface;
        let local_ip = canonical_ip(ip);
        let family = match local_ip {
            IpAddr::V4(_) => AF_INET,
            IpAddr::V6(_) => AF_INET6,
        };
        let mut table: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
        let rc = unsafe { GetUnicastIpAddressTable(family, &mut table) };
        if rc != NO_ERROR || table.is_null() {
            return None;
        }
        let mut found = None;
        unsafe {
            let count = (*table).NumEntries as usize;
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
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
                if row_ip == Some(local_ip) && row.InterfaceIndex != 0 {
                    found = Some(row.InterfaceIndex);
                    break;
                }
            }
            FreeMibTable(table.cast());
        }
        found
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (ip, interface);
        None
    }
}

pub(crate) fn verify_os_tunnel_for_ip(local_ip: IpAddr) -> Result<TunnelBinding, TunnelProofError> {
    let local_ip = canonical_ip(local_ip);
    if !is_tailscale_ip(local_ip) {
        return Err(TunnelProofError::NotTunnelInterface);
    }
    let addrs = if_addrs::get_if_addrs().map_err(|_| TunnelProofError::InterfaceLookupFailed)?;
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
        let if_index =
            unix_if_nametoindex(&interface).ok_or(TunnelProofError::InterfaceLookupFailed)?;
        macos_verify_strong_es_utun(local_ip.is_ipv6())?;
        Ok(TunnelBinding {
            interface,
            if_index,
            local_ip,
        })
    }

    #[cfg(target_os = "linux")]
    {
        let if_index =
            unix_if_nametoindex(&interface).ok_or(TunnelProofError::InterfaceLookupFailed)?;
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
    // Never set SO_REUSEADDR on Windows: Winsock SO_REUSEADDR can steal an occupied port
    // and silently mask PortConflict instead of returning AddrInUse.
    #[cfg(unix)]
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

/// Verifies that an accepted TCP stream actually arrived over the verified Tailscale tunnel,
/// returning the verified OS interface index on success.
pub(crate) fn verify_accepted_tunnel_socket(
    tcp: &tokio::net::TcpStream,
    expected_interface: &str,
    expected_if_index: Option<u32>,
    local_addr: SocketAddr,
) -> Option<u32> {
    let Ok(binding) = verify_os_tunnel_for_ip(local_addr.ip()) else {
        return None;
    };
    if binding.interface != expected_interface
        || binding.if_index == 0
        || expected_if_index.is_some_and(|idx| binding.if_index != idx)
    {
        return None;
    }

    #[cfg(target_os = "macos")]
    let verified = {
        use std::os::unix::io::AsRawFd;
        get_macos_bound_if(tcp.as_raw_fd(), local_addr.is_ipv6()) == Some(binding.if_index)
    };

    #[cfg(target_os = "linux")]
    let verified = {
        use std::os::unix::io::AsRawFd;
        get_linux_bindtodevice(tcp.as_raw_fd()).as_deref() == Some(binding.interface.as_str())
    };

    #[cfg(windows)]
    let verified = {
        let _ = tcp;
        true
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let verified = {
        let _ = tcp;
        false
    };

    verified.then_some(binding.if_index)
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

    // Re-verify the OS tunnel binding after connect so a same-IP interface replacement or
    // forwarding toggle during handshake cannot slip through.
    let reverified = verify_os_tunnel_for_ip(binding.local_ip).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Tailscale tunnel verification no longer holds after connect",
        )
    })?;
    if reverified.interface != binding.interface || reverified.if_index != binding.if_index {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Tailscale tunnel interface changed during connect",
        ));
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
                "TailscaleIPs": ["100.64.0.10", "fd7a:115c:a1e0::10"],
                "Online": true,
                "Expired": false,
                "InNetworkMap": true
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
        expired: bool,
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
                "Expired": f.expired,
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
    async fn headless_profile_403_and_401_fail_closed_and_never_list_profiles() {
        for status_code in [403u16, 401u16] {
            let mock = Arc::new(MockLocalApi::new());
            mock.set_json("/localapi/v0/status?peers=false", 200, sample_status_json());
            mock.set_json(
                "/localapi/v0/profiles/current",
                status_code,
                "profiles access denied",
            );

            let provider = LocalApiTailscaleProvider::new(mock.clone());
            let cancel = CancellationToken::new();
            let err = provider.probe_local_identity(&cancel).await.unwrap_err();
            assert_eq!(err, TailscaleIdentityUnavailable::ProfileAccessDenied);

            let paths = mock.requested_paths();
            assert_eq!(
                paths,
                vec![
                    "/localapi/v0/status?peers=false",
                    "/localapi/v0/profiles/current",
                ]
            );
            assert!(paths.iter().all(|p| p != "/localapi/v0/profiles/"));
            assert!(paths.iter().all(|p| p != "/localapi/v0/prefs"));
        }
    }

    #[tokio::test]
    async fn current_profile_requires_control_authority_and_nonempty_profile_id() {
        let mock = Arc::new(MockLocalApi::new());
        mock.set_json("/localapi/v0/status?peers=false", 200, sample_status_json());
        let provider = LocalApiTailscaleProvider::new(mock.clone());
        let cancel = CancellationToken::new();

        // Empty ControlURL in profile is rejected (never guess control authority).
        mock.set_json(
            "/localapi/v0/profiles/current",
            200,
            &sample_current_profile_json(""),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::UnverifiedControlAuthority
        );

        // Empty LoginProfile.ID is rejected (never issue a wildcard grant without profile ID).
        mock.set_json(
            "/localapi/v0/profiles/current",
            200,
            &sample_current_profile_json(DEFAULT_CONTROL_AUTHORITY).replace("prof-1", ""),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::VerificationUnavailable
        );

        // Legacy login.tailscale.com canonicalizes to controlplane.tailscale.com.
        mock.set_json(
            "/localapi/v0/profiles/current",
            200,
            &sample_current_profile_json("https://login.tailscale.com"),
        );
        let ok = provider.probe_local_identity(&cancel).await.unwrap();
        assert_eq!(ok.scope.profile_id, "prof-1");
        assert_eq!(ok.scope.control_authority, DEFAULT_CONTROL_AUTHORITY);
    }

    #[tokio::test]
    async fn local_identity_rejects_expired_stale_map_userspace_tagged_and_mismatched_profiles() {
        let mock = Arc::new(MockLocalApi::new());
        let provider = LocalApiTailscaleProvider::new(mock.clone());
        let cancel = CancellationToken::new();
        mock.set_json(
            "/localapi/v0/profiles/current",
            200,
            &sample_current_profile_json(DEFAULT_CONTROL_AUTHORITY),
        );

        // Explicit local node expiration (`Self.Expired = true`) is rejected.
        mock.set_json(
            "/localapi/v0/status?peers=false",
            200,
            &sample_status_json().replace("\"Expired\": false", "\"Expired\": true"),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::Disconnected
        );

        // Stale local map (`Self.Online = false`, control poll offline) is rejected.
        mock.set_json(
            "/localapi/v0/status?peers=false",
            200,
            &sample_status_json().replace("\"Online\": true", "\"Online\": false"),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::Disconnected
        );

        // Missing `Self.Online` also fails closed.
        mock.set_json(
            "/localapi/v0/status?peers=false",
            200,
            &sample_status_json().replace("\"Online\": true,", ""),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::Disconnected
        );

        // Explicit `InNetworkMap = false` is rejected.
        mock.set_json(
            "/localapi/v0/status?peers=false",
            200,
            &sample_status_json().replace("\"InNetworkMap\": true", "\"InNetworkMap\": false"),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::Disconnected
        );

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
        assert_eq!(ok.scope.profile_id, "prof-1");
        assert_eq!(format!("{ok:?}"), "VerifiedLocalTailscale([redacted])");
        assert_eq!(format!("{:?}", ok.scope), "TailscaleOwnerScope([redacted])");

        // Simulating control-poll/freshness loss before commit immediately fails re-probe.
        mock.set_json(
            "/localapi/v0/status?peers=false",
            200,
            &sample_status_json().replace("\"Online\": true", "\"Online\": false"),
        );
        assert_eq!(
            provider.probe_local_identity(&cancel).await.unwrap_err(),
            TailscaleIdentityUnavailable::Disconnected
        );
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
                expired: false,
            }),
        );
        let peer = provider
            .verify_peer_endpoint(&local, local_sa, peer_sa, &cancel)
            .await
            .unwrap();
        assert_eq!(peer.stable_node_id, "nPeer02");
        assert_eq!(peer.canonical_dns_name, "studio.tail1a2b.ts.net");
        assert_eq!(format!("{peer:?}"), "VerifiedPeerNode([redacted])");

        // 1b. Expired peer node (`WhoIs Node.Expired = true`) is rejected even with matching fields.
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
                sharer: 0,
                sharee: false,
                expired: true,
            }),
        );
        assert_eq!(
            provider
                .verify_peer_endpoint(&local, local_sa, peer_sa, &cancel)
                .await
                .unwrap_err(),
            PeerVerificationError::Expired
        );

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
                expired: false,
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
                expired: false,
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
                expired: false,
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
                expired: false,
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
                expired: false,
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
                expired: false,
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
    fn scope_comparison_requires_exact_profile_authority_tailnet_owner_and_node() {
        let base = TailscaleOwnerScope {
            profile_id: "p1".into(),
            control_authority: DEFAULT_CONTROL_AUTHORITY.into(),
            tailnet_stable_id: "T1".into(),
            owner_user_id: 42,
            self_node_id: "n1".into(),
        };
        assert_eq!(base.compare_to_grant(&base), ScopeComparison::Matches);

        // Switching control authority (even with same tailnet/node/user/profile) is a confirmed change.
        let other_auth = TailscaleOwnerScope {
            control_authority: "https://control.example.com".into(),
            ..base.clone()
        };
        assert_eq!(
            other_auth.compare_to_grant(&base),
            ScopeComparison::ConfirmedChange
        );

        // Recreating or switching profile ID (even with identical tailnet/node/user/authority)
        // must never inherit consent.
        let other_prof = TailscaleOwnerScope {
            profile_id: "p2".into(),
            ..base.clone()
        };
        assert_eq!(
            other_prof.compare_to_grant(&base),
            ScopeComparison::ConfirmedChange
        );

        // Switching tailnet, owner, or self node is each a confirmed change.
        assert_eq!(
            TailscaleOwnerScope {
                tailnet_stable_id: "T2".into(),
                ..base.clone()
            }
            .compare_to_grant(&base),
            ScopeComparison::ConfirmedChange
        );
        assert_eq!(
            TailscaleOwnerScope {
                owner_user_id: 99,
                ..base.clone()
            }
            .compare_to_grant(&base),
            ScopeComparison::ConfirmedChange
        );
        assert_eq!(
            TailscaleOwnerScope {
                self_node_id: "n2".into(),
                ..base.clone()
            }
            .compare_to_grant(&base),
            ScopeComparison::ConfirmedChange
        );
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
            expired: false,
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
                expired: false,
            }),
        );
        mock.set_json(
            "/localapi/v0/whois?addr=100.64.0.22&proto=tcp",
            200,
            &sample_whois_json(WhoIsFixture {
                node_id: "nExpired03",
                user_id: 42,
                profile_user_id: 42,
                name: "expired.tail1a2b.ts.net.",
                addrs: &["100.64.0.22/32"],
                stable_tailnet_id: "",
                tags: None,
                sharer: 0,
                sharee: false,
                expired: true,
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

        // 6. Expired peer returned by WhoIs is rejected during resolution.
        provider.dns.lock().unwrap().insert(
            "expired.tail1a2b.ts.net".into(),
            Ok(vec!["100.64.0.22".parse().unwrap()]),
        );
        assert_eq!(
            provider
                .resolve_magicdns_destination("expired.tail1a2b.ts.net", 41920, &cancel)
                .await
                .unwrap_err(),
            ResolveError::VerificationUnavailable
        );

        // 7. Excess distinct DNS answers (> MAX_DNS_ANSWERS) are rejected instead of truncated.
        let overflow_ips: Vec<IpAddr> = (1..=(MAX_DNS_ANSWERS as u8 + 1))
            .map(|n| format!("100.64.1.{n}").parse().unwrap())
            .collect();
        provider
            .dns
            .lock()
            .unwrap()
            .insert("many.tail1a2b.ts.net".into(), Ok(overflow_ips));
        let paths_before = mock.requested_paths().len();
        assert_eq!(
            provider
                .resolve_magicdns_destination("many.tail1a2b.ts.net", 41920, &cancel)
                .await
                .unwrap_err(),
            ResolveError::MixedOrInvalidAnswers
        );
        assert!(
            mock.requested_paths()[paths_before..]
                .iter()
                .all(|p| !p.starts_with("/localapi/v0/whois")),
            "excess DNS answers must fail before issuing any WhoIs lookups"
        );

        // 8. Cancelled token aborts immediately.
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
    async fn dns_lookup_cancellation_holds_concurrency_permit_until_blocking_job_exits() {
        let mock = Arc::new(MockLocalApi::new());
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
        let release_rx = Arc::new(Mutex::new(release_rx));
        let provider = LocalApiTailscaleProvider::with_dns_resolver(
            mock,
            1,
            Arc::new(move |fqdn, _port| {
                if fqdn == "slow.tail1a2b.ts.net." {
                    if let Some(tx) = entered_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    // Unblocks on either explicit send or drop of `release_tx`.
                    let _ = release_rx.lock().unwrap().recv();
                }
                Ok(vec!["100.64.0.20".parse().unwrap()])
            }),
        );

        let cancel1 = CancellationToken::new();
        let fut1 = provider.lookup_dns_absolute("slow.tail1a2b.ts.net", 41920, &cancel1);
        let cancel1_bg = cancel1.clone();
        let unblock_entered = tokio::task::spawn_blocking(move || {
            let _ = entered_rx.recv();
            cancel1_bg.cancel();
        });
        assert_eq!(fut1.await.unwrap_err(), ResolveError::Cancelled);
        unblock_entered.await.unwrap();

        // The underlying blocking lookup is still running, so the single DNS permit remains held.
        assert_eq!(provider.dns_limiter.available_permits(), 0);

        // A second lookup cannot acquire capacity while the cancelled blocking job is still running:
        // poll once and confirm it is Pending, then cancel and await it cleanly.
        let cancel2 = CancellationToken::new();
        let mut fut2 = provider.lookup_dns_absolute("fast.tail1a2b.ts.net", 41920, &cancel2);
        assert!(matches!(
            futures_util::poll!(&mut fut2),
            std::task::Poll::Pending
        ));
        cancel2.cancel();
        assert_eq!(fut2.await.unwrap_err(), ResolveError::Cancelled);

        // Dropping `release_tx` unblocks the worker; the third lookup proves capacity recovered.
        drop(release_tx);
        let ips = provider
            .lookup_dns_absolute("fast.tail1a2b.ts.net", 41920, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(ips, vec!["100.64.0.20".parse::<IpAddr>().unwrap()]);
        let _permit = provider.dns_limiter.acquire().await.unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_loopback_uid_check_rejects_non_root_listener_and_peer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let self_uid = unsafe { libc::geteuid() };

        // A non-root user listener on loopback must report our UID (never uid 0 / root).
        let listen_uid = macos_loopback_listener_uid(port).unwrap();
        assert_eq!(listen_uid, Some(self_uid));
        if self_uid != 0 {
            assert_ne!(listen_uid, Some(0));
        }

        // After connecting, the peer PCB must also report the listener's UID before any bytes flow.
        let accept_task = tokio::spawn(async move { listener.accept().await.unwrap() });
        let client = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let (_server, _) = accept_task.await.unwrap();
        let local_port = client.local_addr().unwrap().port();
        let peer_uid = macos_loopback_peer_uid(local_port, port).unwrap();
        assert_eq!(peer_uid, Some(self_uid));
        if self_uid != 0 {
            assert_ne!(peer_uid, Some(0));
        }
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

    #[test]
    fn macos_sysctl_and_mixed_family_tunnel_classification() {
        // 1. Per-family macOS sysctl evidence: supported vs positive forwarding vs unknown/unsupported.
        assert_eq!(classify_macos_tunnel_sysctls(Some(0), Some(1)), Ok(()));
        assert_eq!(classify_macos_tunnel_sysctls(Some(0), Some(2)), Ok(()));
        assert_eq!(
            classify_macos_tunnel_sysctls(Some(1), Some(1)),
            Err(TunnelProofError::IpForwardingEnabled)
        );
        assert_eq!(
            classify_macos_tunnel_sysctls(Some(1), Some(2)),
            Err(TunnelProofError::IpForwardingEnabled)
        );
        for (fwd, check_if) in [
            (None, Some(1)),
            (Some(0), None),
            (None, None),
            (Some(0), Some(0)),
            (Some(0), Some(-1)),
            (Some(0), Some(3)),
            (Some(0), Some(99)),
            (Some(1), Some(0)),
            (Some(1), None),
            (Some(1), Some(3)),
            (Some(1), Some(99)),
            (Some(-1), Some(1)),
        ] {
            assert_eq!(
                classify_macos_tunnel_sysctls(fwd, check_if),
                Err(TunnelProofError::WeakHostIngress),
                "unexpected classification for forwarding={fwd:?}, check_interface={check_if:?}"
            );
        }

        let v4_ok = Ok(TunnelBinding {
            interface: "utun4".into(),
            if_index: 4,
            local_ip: "100.64.0.10".parse().unwrap(),
        });
        let v6_ok = Ok(TunnelBinding {
            interface: "utun4".into(),
            if_index: 4,
            local_ip: "fd7a:115c:a1e0::10".parse().unwrap(),
        });

        // 2. Host tunnel aggregation across single-stack, dual-stack, and mixed families (both orders).
        assert_eq!(
            classify_host_tunnel_checks(std::slice::from_ref(&v4_ok)),
            Ok(())
        );
        assert_eq!(
            classify_host_tunnel_checks(&[v4_ok.clone(), v6_ok.clone()]),
            Ok(())
        );
        assert_eq!(
            classify_host_tunnel_checks(&[
                v4_ok.clone(),
                Err(TunnelProofError::NoMatchingInterface)
            ]),
            Ok(())
        );
        assert_eq!(
            classify_host_tunnel_checks(&[
                Err(TunnelProofError::NoMatchingInterface),
                v6_ok.clone()
            ]),
            Ok(())
        );
        for case in [
            vec![Err(TunnelProofError::IpForwardingEnabled)],
            vec![
                Err(TunnelProofError::IpForwardingEnabled),
                Err(TunnelProofError::IpForwardingEnabled),
            ],
            vec![Err(TunnelProofError::IpForwardingEnabled), v6_ok.clone()],
            vec![v4_ok.clone(), Err(TunnelProofError::IpForwardingEnabled)],
            vec![
                Err(TunnelProofError::IpForwardingEnabled),
                Err(TunnelProofError::NoMatchingInterface),
            ],
            vec![
                Err(TunnelProofError::NoMatchingInterface),
                Err(TunnelProofError::IpForwardingEnabled),
            ],
        ] {
            assert_eq!(
                classify_host_tunnel_checks(&case),
                Err(TailscaleIdentityUnavailable::IpForwardingEnabled),
                "expected IpForwardingEnabled for host case {case:?}"
            );
        }
        for case in [
            vec![],
            vec![Err(TunnelProofError::NoMatchingInterface)],
            vec![Err(TunnelProofError::InterfaceLookupFailed)],
            vec![Err(TunnelProofError::WeakHostIngress)],
            vec![v4_ok.clone(), Err(TunnelProofError::InterfaceLookupFailed)],
            vec![Err(TunnelProofError::InterfaceLookupFailed), v6_ok.clone()],
            vec![
                Err(TunnelProofError::IpForwardingEnabled),
                Err(TunnelProofError::InterfaceLookupFailed),
            ],
            vec![
                Err(TunnelProofError::InterfaceLookupFailed),
                Err(TunnelProofError::IpForwardingEnabled),
            ],
            vec![
                Err(TunnelProofError::IpForwardingEnabled),
                Err(TunnelProofError::WeakHostIngress),
            ],
            vec![
                Err(TunnelProofError::WeakHostIngress),
                Err(TunnelProofError::IpForwardingEnabled),
            ],
            vec![
                Err(TunnelProofError::IpForwardingEnabled),
                Err(TunnelProofError::AmbiguousInterface),
            ],
            vec![v4_ok.clone(), Err(TunnelProofError::WeakHostIngress)],
            vec![Err(TunnelProofError::WeakHostIngress), v6_ok.clone()],
        ] {
            assert_eq!(
                classify_host_tunnel_checks(&case),
                Err(TailscaleIdentityUnavailable::TunnelProofUnavailable),
                "expected generic TunnelProofUnavailable for host case {case:?}"
            );
        }

        // 3. Client local tunnel-proof classification when no family could be dialed.
        for errs in [
            vec![TunnelProofError::IpForwardingEnabled],
            vec![
                TunnelProofError::IpForwardingEnabled,
                TunnelProofError::IpForwardingEnabled,
            ],
            vec![
                TunnelProofError::IpForwardingEnabled,
                TunnelProofError::NoMatchingInterface,
            ],
            vec![
                TunnelProofError::NoMatchingInterface,
                TunnelProofError::IpForwardingEnabled,
            ],
        ] {
            assert_eq!(
                classify_client_tunnel_proof_errors(&errs, false),
                TailscaleIdentityUnavailable::IpForwardingEnabled
            );
        }
        assert_eq!(
            classify_client_tunnel_proof_errors(&[TunnelProofError::IpForwardingEnabled], true),
            TailscaleIdentityUnavailable::TunnelProofUnavailable
        );
        for errs in [
            vec![TunnelProofError::WeakHostIngress],
            vec![TunnelProofError::NoMatchingInterface],
            vec![TunnelProofError::InterfaceLookupFailed],
            vec![
                TunnelProofError::IpForwardingEnabled,
                TunnelProofError::InterfaceLookupFailed,
            ],
            vec![
                TunnelProofError::InterfaceLookupFailed,
                TunnelProofError::IpForwardingEnabled,
            ],
            vec![
                TunnelProofError::IpForwardingEnabled,
                TunnelProofError::WeakHostIngress,
            ],
            vec![
                TunnelProofError::WeakHostIngress,
                TunnelProofError::IpForwardingEnabled,
            ],
            vec![
                TunnelProofError::IpForwardingEnabled,
                TunnelProofError::NotTunnelInterface,
            ],
        ] {
            assert_eq!(
                classify_client_tunnel_proof_errors(&errs, false),
                TailscaleIdentityUnavailable::TunnelProofUnavailable
            );
        }
    }
}
