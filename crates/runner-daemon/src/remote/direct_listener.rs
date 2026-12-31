use super::liveness;
use futures_util::{SinkExt, StreamExt};
use runner_core::remote::{DirectEndpoint, LanListenerStatus, RouteKind, TailscaleListenerStatus};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    pin::Pin,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::Instant,
};
use tokio_tungstenite::tungstenite::{
    handshake::server::{ErrorResponse, Request, Response},
    protocol::WebSocketConfig,
    Message,
};
use tokio_util::sync::CancellationToken;

pub(super) const CHANNEL_PATH: &str = "/runner/v1/channel";
pub(super) const DIRECT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const DIRECT_IDLE_PING: Duration = Duration::from_secs(10);
pub(super) const DIRECT_PONG_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const DIRECT_REBIND_DEBOUNCE: Duration = Duration::from_millis(500);
pub(super) const TAILSCALE_CLI_TIMEOUT: Duration = Duration::from_millis(1500);
pub(super) const MAX_OPEN_PER_IP: usize = 8;
pub(super) const MAX_HANDSHAKING_PER_IP: usize = 2;

const EXCLUDED_INTERFACE_PREFIXES: &[&str] = &[
    "utun",
    "awdl",
    "llw",
    "ap",
    "anpi",
    "bridge",
    "docker",
    "veth",
    "virbr",
    "tailscale",
    "wg",
    "zt",
    "vmnet",
    "vboxnet",
    "vethernet",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InterfaceCandidate {
    pub interface: String,
    pub ipv4: Ipv4Addr,
}

fn starts_with_ascii_case(value: &str, prefix: &str) -> bool {
    value
        .as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

pub(super) fn is_private_lan_ipv4(ip: Ipv4Addr) -> bool {
    if ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
    {
        return false;
    }
    let octets = ip.octets();
    // Explicitly reject CGNAT 100.64.0.0/10 (Tailscale lives here in Phase 2b).
    if octets[0] == 100 && (64..=127).contains(&octets[1]) {
        return false;
    }
    matches!(octets, [10, ..] | [172, 16..=31, ..] | [192, 168, ..])
}

fn is_docker_bridge_interface(name: &str) -> bool {
    starts_with_ascii_case(name, "br-")
        && name.len() > 3
        && name[3..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn is_excluded_lan_interface(name: &str) -> bool {
    if name.trim().is_empty() {
        return true;
    }
    is_docker_bridge_interface(name)
        || EXCLUDED_INTERFACE_PREFIXES
            .iter()
            .any(|prefix| starts_with_ascii_case(name, prefix))
}

fn interface_rank(name: &str) -> u8 {
    let lower = name.to_ascii_lowercase();
    if lower == "en0"
        || lower == "wi-fi"
        || lower == "ethernet"
        || lower == "eth0"
        || lower == "wlan0"
    {
        0
    } else if lower.starts_with("en")
        || lower.starts_with("eth")
        || lower.starts_with("wlan")
        || lower.starts_with("wlp")
    {
        1
    } else {
        2
    }
}

pub(super) fn filter_lan_interfaces<I>(interfaces: I) -> Vec<InterfaceCandidate>
where
    I: IntoIterator<Item = (String, IpAddr)>,
{
    let mut by_ip: HashMap<Ipv4Addr, String> = HashMap::new();
    for (name, ip) in interfaces {
        let IpAddr::V4(ipv4) = ip else {
            continue;
        };
        if !is_private_lan_ipv4(ipv4) || is_excluded_lan_interface(&name) {
            continue;
        }
        match by_ip.get(&ipv4) {
            Some(existing)
                if (interface_rank(existing), existing.as_str())
                    <= (interface_rank(&name), name.as_str()) => {}
            _ => {
                by_ip.insert(ipv4, name);
            }
        }
    }
    let mut kept: Vec<InterfaceCandidate> = by_ip
        .into_iter()
        .map(|(ipv4, interface)| InterfaceCandidate { interface, ipv4 })
        .collect();
    kept.sort_by(|a, b| {
        (interface_rank(&a.interface), a.interface.as_str(), a.ipv4).cmp(&(
            interface_rank(&b.interface),
            b.interface.as_str(),
            b.ipv4,
        ))
    });
    kept
}

pub(super) fn enumerate_lan_interfaces() -> Result<Vec<InterfaceCandidate>, String> {
    let addrs =
        if_addrs::get_if_addrs().map_err(|e| format!("Could not read network interfaces: {e}"))?;
    Ok(filter_lan_interfaces(
        addrs
            .into_iter()
            .filter(|iface| !iface.is_loopback())
            .map(|iface| {
                let ip = iface.ip();
                (iface.name, ip)
            }),
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TailscaleCandidate {
    pub interface: String,
    pub ip: IpAddr,
    pub if_index: Option<u32>,
}

pub(super) fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

pub(super) fn is_tailscale_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    segments[0] == 0xfd7a && segments[1] == 0x115c && segments[2] == 0xa1e0
}

pub(super) fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_tailscale_ipv4(v4),
        IpAddr::V6(v6) => is_tailscale_ipv6(v6),
    }
}

pub(super) fn is_tailscale_interface(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("utun") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    if lower == "tailscale" {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("tailscale") {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
        if let Some(after_space) = rest.strip_prefix(' ') {
            if !after_space.is_empty() && after_space.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
            if after_space == "tunnel" || after_space == "wireguard" {
                return true;
            }
            if let Some(n) = after_space
                .strip_prefix("tunnel ")
                .or_else(|| after_space.strip_prefix("wireguard "))
            {
                return !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
            }
        }
    }
    false
}

fn tailscale_interface_rank(name: &str) -> u8 {
    let lower = name.trim().to_ascii_lowercase();
    if lower == "tailscale0" || lower == "tailscale" {
        0
    } else if lower.starts_with("tailscale") {
        1
    } else {
        2
    }
}

fn tailscale_ip_family_rank(ip: IpAddr) -> u8 {
    match ip {
        IpAddr::V4(_) => 0,
        IpAddr::V6(_) => 1,
    }
}

pub(super) fn filter_tailscale_interfaces<I>(interfaces: I) -> Vec<TailscaleCandidate>
where
    I: IntoIterator<Item = (String, IpAddr, bool)>,
{
    let mut by_ip: HashMap<IpAddr, String> = HashMap::new();
    for (name, ip, is_up) in interfaces {
        if !is_up || !is_tailscale_ip(ip) || !is_tailscale_interface(&name) {
            continue;
        }
        match by_ip.get(&ip) {
            Some(existing)
                if (tailscale_interface_rank(existing), existing.as_str())
                    <= (tailscale_interface_rank(&name), name.as_str()) => {}
            _ => {
                by_ip.insert(ip, name);
            }
        }
    }
    let mut kept: Vec<TailscaleCandidate> = by_ip
        .into_iter()
        .map(|(ip, interface)| TailscaleCandidate {
            interface,
            ip,
            if_index: None,
        })
        .collect();
    kept.sort_by(|a, b| {
        (
            tailscale_ip_family_rank(a.ip),
            tailscale_interface_rank(&a.interface),
            a.interface.as_str(),
            a.ip,
        )
            .cmp(&(
                tailscale_ip_family_rank(b.ip),
                tailscale_interface_rank(&b.interface),
                b.interface.as_str(),
                b.ip,
            ))
    });
    kept
}

pub(super) fn enumerate_tailscale_interfaces() -> Result<Vec<TailscaleCandidate>, String> {
    let addrs =
        if_addrs::get_if_addrs().map_err(|e| format!("Could not read network interfaces: {e}"))?;
    let mut candidates =
        filter_tailscale_interfaces(addrs.into_iter().filter(|iface| !iface.is_loopback()).map(
            |iface| {
                let ip = iface.ip();
                let is_up = iface.is_oper_up();
                (iface.name, ip, is_up)
            },
        ));
    for candidate in &mut candidates {
        candidate.if_index =
            super::tailscale::interface_index_for_candidate(candidate.ip, &candidate.interface);
    }
    Ok(candidates)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TailscaleCliProbe {
    Running {
        magic_dns: Option<String>,
        ips: Vec<IpAddr>,
    },
    Disconnected,
    NotInstalled,
    Unavailable,
}

#[derive(Deserialize)]
struct TailscaleStatusJson {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "Self", default)]
    self_node: Option<TailscaleSelfJson>,
}

#[derive(Deserialize, Default)]
struct TailscaleSelfJson {
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
}

pub(super) fn normalize_magic_dns(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.is_empty()
        || trimmed.len() > 253
        || !trimmed.contains('.')
        || trimmed.starts_with('.')
        || trimmed.parse::<IpAddr>().is_ok()
    {
        return None;
    }
    for label in trimmed.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
    }
    Some(trimmed.to_ascii_lowercase())
}

pub(super) fn parse_tailscale_status_json(bytes: &[u8]) -> TailscaleCliProbe {
    let Ok(status) = serde_json::from_slice::<TailscaleStatusJson>(bytes) else {
        return TailscaleCliProbe::Unavailable;
    };
    if status.backend_state != "Running" {
        return TailscaleCliProbe::Disconnected;
    }
    let self_node = status.self_node.unwrap_or_default();
    let magic_dns = normalize_magic_dns(&self_node.dns_name);
    let ips: Vec<IpAddr> = self_node
        .tailscale_ips
        .iter()
        .filter_map(|raw| raw.trim().parse::<IpAddr>().ok())
        .filter(|ip| is_tailscale_ip(*ip))
        .collect();
    TailscaleCliProbe::Running { magic_dns, ips }
}

fn tailscale_cli_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &[
            "tailscale",
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ]
    }
    #[cfg(windows)]
    {
        &["tailscale", r"C:\Program Files\Tailscale\tailscale.exe"]
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        &["tailscale"]
    }
}

pub(super) async fn probe_tailscale_cli() -> TailscaleCliProbe {
    let mut saw_not_found_only = true;
    for program in tailscale_cli_candidates() {
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(["status", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                saw_not_found_only = false;
                break;
            }
        };
        match tokio::time::timeout(TAILSCALE_CLI_TIMEOUT, child.wait_with_output()).await {
            Ok(Ok(output)) if output.status.success() => {
                return parse_tailscale_status_json(&output.stdout);
            }
            Ok(Ok(_)) => return TailscaleCliProbe::Disconnected,
            Ok(Err(_)) | Err(_) => return TailscaleCliProbe::Unavailable,
        }
    }
    if saw_not_found_only {
        TailscaleCliProbe::NotInstalled
    } else {
        TailscaleCliProbe::Unavailable
    }
}

#[derive(Default)]
struct IpCounts {
    open: usize,
    handshaking: usize,
}

#[derive(Default)]
pub(super) struct IpLimiter {
    counts: Mutex<HashMap<IpAddr, IpCounts>>,
    #[cfg(test)]
    pub(super) released: tokio::sync::Notify,
}

pub(super) struct OpenGuard {
    limiter: Arc<IpLimiter>,
    ip: IpAddr,
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        let mut counts = self
            .limiter
            .counts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = counts.get_mut(&self.ip) {
            entry.open = entry.open.saturating_sub(1);
            if entry.open == 0 && entry.handshaking == 0 {
                counts.remove(&self.ip);
            }
        }
        drop(counts);
        #[cfg(test)]
        self.limiter.released.notify_waiters();
    }
}

pub(super) struct HandshakeGuard {
    limiter: Arc<IpLimiter>,
    ip: IpAddr,
}

impl Drop for HandshakeGuard {
    fn drop(&mut self) {
        let mut counts = self
            .limiter
            .counts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = counts.get_mut(&self.ip) {
            entry.handshaking = entry.handshaking.saturating_sub(1);
            if entry.open == 0 && entry.handshaking == 0 {
                counts.remove(&self.ip);
            }
        }
    }
}

impl IpLimiter {
    pub(super) fn try_acquire(self: &Arc<Self>, ip: IpAddr) -> Option<(OpenGuard, HandshakeGuard)> {
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = counts.entry(ip).or_default();
        if entry.open >= MAX_OPEN_PER_IP || entry.handshaking >= MAX_HANDSHAKING_PER_IP {
            return None;
        }
        entry.open += 1;
        entry.handshaking += 1;
        Some((
            OpenGuard {
                limiter: self.clone(),
                ip,
            },
            HandshakeGuard {
                limiter: self.clone(),
                ip,
            },
        ))
    }
}

/// Wrapper around `TcpStream` that blocks all writes once the HTTP upgrade gate
/// rejects a request so a rejected peer receives zero bytes (no banner or body).
pub(super) struct GatedTcpStream {
    inner: TcpStream,
    rejected: Arc<AtomicBool>,
}

impl AsyncRead for GatedTcpStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.rejected.load(Ordering::Acquire) {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for GatedTcpStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if self.rejected.load(Ordering::Acquire) {
            return Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "direct connection rejected",
            )));
        }
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        if self.rejected.load(Ordering::Acquire) {
            return Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "direct connection rejected",
            )));
        }
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub(super) type DirectWebSocket = super::transport::Socket;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DirectSocketMeta {
    pub local_addr: SocketAddr,
    pub peer_addr: SocketAddr,
    pub tunnel_interface: Option<String>,
    pub tunnel_if_index: Option<u32>,
    pub tunnel_verified: bool,
    pub binding_generation: u64,
}

impl DirectSocketMeta {
    #[cfg(test)]
    pub(super) fn unverified_for_test(local_addr: SocketAddr, peer_addr: SocketAddr) -> Self {
        Self {
            local_addr,
            peer_addr,
            tunnel_interface: None,
            tunnel_if_index: None,
            tunnel_verified: false,
            binding_generation: 0,
        }
    }
}

pub(super) struct AcceptedDirect {
    pub stream: DirectWebSocket,
    pub route: RouteKind,
    pub socket_meta: DirectSocketMeta,
    pub deadline: Instant,
    pub binding_cancel: CancellationToken,
    pub open_guard: OpenGuard,
    pub handshake_guard: HandshakeGuard,
}

fn direct_ws_config() -> WebSocketConfig {
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(runner_core::companion::channel::MAX_FRAME);
    cfg.max_frame_size = Some(runner_core::companion::channel::MAX_FRAME);
    cfg
}

pub(super) async fn accept_direct_websocket(
    tcp: TcpStream,
    deadline: Instant,
) -> Option<DirectWebSocket> {
    let _ = tcp.set_nodelay(true);
    let rejected = Arc::new(AtomicBool::new(false));
    let gate = rejected.clone();
    let stream: Box<dyn super::transport::Connection> = Box::new(GatedTcpStream {
        inner: tcp,
        rejected,
    });
    let upgrade = tokio_tungstenite::accept_hdr_async_with_config(
        stream,
        #[allow(clippy::result_large_err)]
        move |req: &Request, res: Response| -> Result<Response, ErrorResponse> {
            let exact_path = req
                .uri()
                .path_and_query()
                .is_some_and(|pq| pq.as_str() == CHANNEL_PATH);
            let has_origin = req.headers().contains_key("origin");
            if !exact_path || has_origin {
                gate.store(true, Ordering::Release);
                // Returning a 2xx ErrorResponse also makes tungstenite abort before writing bytes.
                return Err(ErrorResponse::new(None));
            }
            Ok(res)
        },
        Some(direct_ws_config()),
    );
    match tokio::time::timeout_at(deadline, upgrade).await {
        Ok(Ok(ws)) => Some(ws),
        Ok(Err(_)) | Err(_) => None,
    }
}

pub(super) struct DirectSleepGate {
    parked_tx: watch::Sender<u64>,
}

impl DirectSleepGate {
    pub(super) fn new() -> Arc<Self> {
        let (parked_tx, _) = watch::channel(0u64);
        Arc::new(Self { parked_tx })
    }

    pub(super) fn mark_parked(&self, generation: u64) {
        self.parked_tx.send_if_modified(|parked| {
            if generation > *parked {
                *parked = generation;
                true
            } else {
                false
            }
        });
    }

    pub(super) async fn wait_parked(&self, generation: u64, deadline: Instant) {
        let mut rx = self.parked_tx.subscribe();
        if *rx.borrow_and_update() >= generation {
            return;
        }
        let _ =
            tokio::time::timeout_at(deadline, rx.wait_for(|&parked| parked >= generation)).await;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DirectListenerStatus {
    pub lan: LanListenerStatus,
    pub tailscale: TailscaleListenerStatus,
    /// True only when every bound Tailscale listener enforced exclusive OS tunnel binding.
    /// Conventional fallback listeners keep `tailscale_tunnel_verified = false` so ordinary
    /// paired traffic stays usable while MagicDNS name pairing remains unavailable.
    pub tailscale_tunnel_verified: bool,
    /// Current Tailscale binding generation epoch, included in watch status so even a
    /// verified -> verified same-name/same-IP replacement wakes `DirectStatusChanged`.
    pub tailscale_binding_generation: u64,
    /// Monotonic counter incremented every time Tailscale reconciliation completes (including
    /// unchanged-IP refreshes, retries, and wakes) so host owner verification always re-runs.
    pub tailscale_probe_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReconcileScope {
    All,
    Lan,
    Tailscale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ListenerTarget {
    pub lan_enabled: bool,
    pub tailscale_enabled: bool,
    pub port: u16,
}

enum ControlMsg {
    Configure {
        target: ListenerTarget,
        scope: ReconcileScope,
        reply: oneshot::Sender<DirectListenerStatus>,
    },
    #[cfg(test)]
    TriggerRebind {
        reply: oneshot::Sender<DirectListenerStatus>,
    },
}

#[derive(Clone)]
pub(super) struct DirectListenerHandle {
    control_tx: mpsc::Sender<ControlMsg>,
    status_rx: watch::Receiver<DirectListenerStatus>,
    ts_binding_gen: Arc<std::sync::atomic::AtomicU64>,
    ts_tunnel_verified: Arc<AtomicBool>,
}

impl DirectListenerHandle {
    pub(super) fn status(&self) -> DirectListenerStatus {
        self.status_rx.borrow().clone()
    }

    pub(super) fn tailscale_binding_generation(&self) -> Arc<std::sync::atomic::AtomicU64> {
        Arc::clone(&self.ts_binding_gen)
    }

    pub(super) fn tailscale_tunnel_verified(&self) -> bool {
        self.ts_tunnel_verified.load(Ordering::Acquire)
    }

    pub(super) fn tailscale_tunnel_verified_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.ts_tunnel_verified)
    }

    pub(super) fn subscribe_status(&self) -> watch::Receiver<DirectListenerStatus> {
        self.status_rx.clone()
    }

    pub(super) fn endpoint_provider(&self) -> super::channels::DirectEndpointProvider {
        let rx = self.status_rx.clone();
        Arc::new(move || {
            let snapshot = rx.borrow().clone();
            let lan = match snapshot.lan {
                LanListenerStatus::Listening { ipv4, port, .. } => Some(DirectEndpoint {
                    address: ipv4,
                    port,
                }),
                _ => None,
            };
            let tailscale = match snapshot.tailscale {
                TailscaleListenerStatus::Listening {
                    magic_dns,
                    ipv4,
                    port,
                    ..
                } => Some(DirectEndpoint {
                    address: magic_dns.unwrap_or(ipv4),
                    port,
                }),
                _ => None,
            };
            (lan, tailscale)
        })
    }

    pub(super) async fn configure(&self, target: ListenerTarget) -> DirectListenerStatus {
        self.configure_scoped(target, ReconcileScope::All).await
    }

    pub(super) async fn configure_scoped(
        &self,
        target: ListenerTarget,
        scope: ReconcileScope,
    ) -> DirectListenerStatus {
        let (reply, rx) = oneshot::channel();
        if self
            .control_tx
            .send(ControlMsg::Configure {
                target,
                scope,
                reply,
            })
            .await
            .is_err()
        {
            return self.status();
        }
        rx.await.unwrap_or_else(|_| self.status())
    }

    #[cfg(test)]
    pub(super) async fn trigger_rebind(&self) -> DirectListenerStatus {
        let (reply, rx) = oneshot::channel();
        if self
            .control_tx
            .send(ControlMsg::TriggerRebind { reply })
            .await
            .is_err()
        {
            return self.status();
        }
        rx.await.unwrap_or_else(|_| self.status())
    }
}

type LanInterfaceProvider = Arc<dyn Fn() -> Result<Vec<InterfaceCandidate>, String> + Send + Sync>;
type TailscaleInterfaceProvider =
    Arc<dyn Fn() -> Result<Vec<TailscaleCandidate>, String> + Send + Sync>;
type TailscaleCliProbeFn =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = TailscaleCliProbe> + Send>> + Send + Sync>;
type TailscaleBindFn =
    Arc<dyn Fn(SocketAddr, &str) -> std::io::Result<(TcpListener, bool)> + Send + Sync>;
type TailscaleTunnelVerifyFn = Arc<dyn Fn(IpAddr, &str) -> bool + Send + Sync>;

struct BoundSocket {
    interface: String,
    if_index: Option<u32>,
    port: u16,
    tunnel_verified: bool,
    /// Snapshot of OS tunnel-verification eligibility observed when this socket was bound,
    /// tracked separately from `tunnel_verified` so a conventional fallback when OS checks
    /// pass but socket enforcement fails does not churn on unchanged refreshes.
    os_tunnel_eligible: Option<bool>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl BoundSocket {
    async fn stop(self) {
        self.cancel.cancel();
        self.task.abort();
        let _ = self.task.await;
    }
}

async fn clear_bound<K: Ord>(bound: &mut BTreeMap<K, BoundSocket>) {
    let sockets: Vec<_> = std::mem::take(bound).into_values().collect();
    for sock in sockets {
        sock.stop().await;
    }
}

pub(super) fn spawn(
    initial: ListenerTarget,
    signal: Arc<liveness::Signal>,
    wake_released_rx: watch::Receiver<u64>,
    sleep_gate: Arc<DirectSleepGate>,
    cancel: CancellationToken,
) -> (DirectListenerHandle, mpsc::Receiver<AcceptedDirect>) {
    spawn_with_providers(
        initial,
        signal,
        wake_released_rx,
        sleep_gate,
        cancel,
        Arc::new(enumerate_lan_interfaces),
        Arc::new(enumerate_tailscale_interfaces),
        Arc::new(|| Box::pin(probe_tailscale_cli())),
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_with_providers_and_binder(
    initial: ListenerTarget,
    signal: Arc<liveness::Signal>,
    wake_released_rx: watch::Receiver<u64>,
    sleep_gate: Arc<DirectSleepGate>,
    cancel: CancellationToken,
    lan_provider: LanInterfaceProvider,
    ts_provider: TailscaleInterfaceProvider,
    ts_cli_probe: TailscaleCliProbeFn,
    ts_binder: TailscaleBindFn,
    ts_can_verify: Option<TailscaleTunnelVerifyFn>,
    test_tailscale_addrs: Option<(IpAddr, IpAddr)>,
) -> (DirectListenerHandle, mpsc::Receiver<AcceptedDirect>) {
    spawn_with_providers_and_binder_inner(
        initial,
        signal,
        wake_released_rx,
        sleep_gate,
        cancel,
        lan_provider,
        ts_provider,
        ts_cli_probe,
        ts_binder,
        ts_can_verify,
        test_tailscale_addrs,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_with_providers(
    initial: ListenerTarget,
    signal: Arc<liveness::Signal>,
    wake_released_rx: watch::Receiver<u64>,
    sleep_gate: Arc<DirectSleepGate>,
    cancel: CancellationToken,
    lan_provider: LanInterfaceProvider,
    ts_provider: TailscaleInterfaceProvider,
    ts_cli_probe: TailscaleCliProbeFn,
) -> (DirectListenerHandle, mpsc::Receiver<AcceptedDirect>) {
    spawn_with_providers_and_binder_inner(
        initial,
        signal,
        wake_released_rx,
        sleep_gate,
        cancel,
        lan_provider,
        ts_provider,
        ts_cli_probe,
        Arc::new(super::tailscale::bind_tailscale_tcp_listener),
        Some(Arc::new(|ip, iface| {
            super::tailscale::verify_os_tunnel_for_ip(ip).is_ok_and(|b| b.interface == iface)
        })),
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_with_providers_and_binder_inner(
    initial: ListenerTarget,
    signal: Arc<liveness::Signal>,
    mut wake_released_rx: watch::Receiver<u64>,
    sleep_gate: Arc<DirectSleepGate>,
    cancel: CancellationToken,
    lan_provider: LanInterfaceProvider,
    ts_provider: TailscaleInterfaceProvider,
    ts_cli_probe: TailscaleCliProbeFn,
    ts_binder: TailscaleBindFn,
    ts_can_verify: Option<TailscaleTunnelVerifyFn>,
    test_tailscale_addrs: Option<(IpAddr, IpAddr)>,
) -> (DirectListenerHandle, mpsc::Receiver<AcceptedDirect>) {
    let (control_tx, mut control_rx) = mpsc::channel::<ControlMsg>(16);
    let (accepted_tx, accepted_rx) = mpsc::channel::<AcceptedDirect>(32);
    let (status_tx, status_rx) = watch::channel(DirectListenerStatus::default());
    let limiter = Arc::new(IpLimiter::default());
    let binding_gen = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let ts_binding_gen = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let ts_tunnel_verified = Arc::new(AtomicBool::new(false));
    let handle_ts_binding_gen = Arc::clone(&ts_binding_gen);
    let handle_ts_tunnel_verified = Arc::clone(&ts_tunnel_verified);

    tokio::spawn(async move {
        let ts_binding_gen = ts_binding_gen;
        let ts_tunnel_verified = ts_tunnel_verified;
        let mut power_rx = signal.subscribe_power();
        let mut net_rx = signal.subscribe_network();
        #[derive(Clone, Debug, PartialEq, Eq)]
        struct WantedTailscaleSocket {
            port: u16,
            interface: String,
            if_index: Option<u32>,
            os_tunnel_eligible: Option<bool>,
        }

        #[derive(Default)]
        struct TailscaleBindState {
            bound: BTreeMap<IpAddr, BoundSocket>,
            wanted: BTreeMap<IpAddr, WantedTailscaleSocket>,
        }

        let mut target = initial;
        let mut lan_bound: BTreeMap<Ipv4Addr, BoundSocket> = BTreeMap::new();
        let mut ts_bound = TailscaleBindState::default();
        let mut rebind_burst_start: Option<Instant> = None;
        let mut rebind_at: Option<Instant> = None;

        async fn reconcile_lan(
            target: &ListenerTarget,
            sleeping: bool,
            bound: &mut BTreeMap<Ipv4Addr, BoundSocket>,
            provider: &LanInterfaceProvider,
            limiter: &Arc<IpLimiter>,
            binding_gen: &Arc<std::sync::atomic::AtomicU64>,
            accepted_tx: &mpsc::Sender<AcceptedDirect>,
        ) -> LanListenerStatus {
            if !target.lan_enabled || sleeping {
                clear_bound(bound).await;
                return LanListenerStatus::Off;
            }
            let candidates = match (provider)() {
                Ok(candidates) => candidates,
                Err(message) => {
                    clear_bound(bound).await;
                    return LanListenerStatus::Error { message };
                }
            };
            if candidates.is_empty() {
                clear_bound(bound).await;
                return LanListenerStatus::NoNetwork;
            }
            let wanted: HashSet<(Ipv4Addr, u16)> =
                candidates.iter().map(|c| (c.ipv4, target.port)).collect();
            let stale_ips: Vec<Ipv4Addr> = bound
                .iter()
                .filter(|(ip, sock)| !wanted.contains(&(**ip, sock.port)))
                .map(|(ip, _)| *ip)
                .collect();
            for ip in stale_ips {
                if let Some(sock) = bound.remove(&ip) {
                    sock.stop().await;
                }
            }

            let mut first_conflict: Option<String> = None;
            let mut first_error: Option<String> = None;

            for candidate in &candidates {
                if candidate.ipv4.is_unspecified() {
                    continue;
                }
                if let Some(existing) = bound.get_mut(&candidate.ipv4) {
                    if existing.port == target.port {
                        existing.interface = candidate.interface.clone();
                        continue;
                    }
                }
                // Never bind 0.0.0.0; bind only explicit filtered private IPv4 addresses.
                let addr = SocketAddr::V4(SocketAddrV4::new(candidate.ipv4, target.port));
                match bind_tcp_listener(addr) {
                    Ok(listener) => {
                        let binding_cancel = CancellationToken::new();
                        let generation = binding_gen.fetch_add(1, Ordering::AcqRel) + 1;
                        let task = spawn_accept_loop(
                            listener,
                            RouteKind::Lan,
                            None,
                            None,
                            false,
                            None,
                            generation,
                            limiter.clone(),
                            accepted_tx.clone(),
                            binding_cancel.clone(),
                        );
                        bound.insert(
                            candidate.ipv4,
                            BoundSocket {
                                interface: candidate.interface.clone(),
                                if_index: None,
                                port: target.port,
                                tunnel_verified: false,
                                os_tunnel_eligible: None,
                                cancel: binding_cancel,
                                task,
                            },
                        );
                    }
                    Err(err) => {
                        if err.kind() == std::io::ErrorKind::AddrInUse {
                            first_conflict.get_or_insert_with(|| err.to_string());
                        } else {
                            first_error.get_or_insert_with(|| err.to_string());
                        }
                        log::warn!(
                            "remote direct: failed to bind {} ({}): {}",
                            addr,
                            candidate.interface,
                            err
                        );
                    }
                }
            }

            for candidate in &candidates {
                if let Some(sock) = bound.get(&candidate.ipv4) {
                    return LanListenerStatus::Listening {
                        interface: sock.interface.clone(),
                        ipv4: candidate.ipv4.to_string(),
                        port: sock.port,
                    };
                }
            }
            if let Some(error) = first_conflict {
                LanListenerStatus::PortConflict {
                    port: target.port,
                    error,
                }
            } else {
                LanListenerStatus::Error {
                    message: first_error.unwrap_or_else(|| "Could not bind LAN listener".into()),
                }
            }
        }

        enum TailscaleReconcile {
            Done {
                status: TailscaleListenerStatus,
                tunnel_verified: bool,
            },
            Cancelled,
            PowerChanged(liveness::PowerSnapshot),
        }

        async fn clear_ts_bound(
            bound: &mut TailscaleBindState,
            ts_binding_gen: &Arc<std::sync::atomic::AtomicU64>,
            ts_tunnel_verified: &Arc<AtomicBool>,
        ) {
            bound.wanted.clear();
            if !bound.bound.is_empty() {
                ts_binding_gen.fetch_add(1, Ordering::AcqRel);
                clear_bound(&mut bound.bound).await;
            }
            ts_tunnel_verified.store(false, Ordering::Release);
        }

        #[allow(clippy::too_many_arguments)]
        async fn park_for_sleep(
            snap: liveness::PowerSnapshot,
            lan_bound: &mut BTreeMap<Ipv4Addr, BoundSocket>,
            ts_bound: &mut TailscaleBindState,
            ts_binding_gen: &Arc<std::sync::atomic::AtomicU64>,
            ts_tunnel_verified: &Arc<AtomicBool>,
            rebind_burst_start: &mut Option<Instant>,
            rebind_at: &mut Option<Instant>,
            target: &ListenerTarget,
            current_status: &mut DirectListenerStatus,
            status_tx: &watch::Sender<DirectListenerStatus>,
            sleep_gate: &Arc<DirectSleepGate>,
        ) {
            *rebind_burst_start = None;
            *rebind_at = None;
            clear_bound(lan_bound).await;
            clear_ts_bound(ts_bound, ts_binding_gen, ts_tunnel_verified).await;
            if target.lan_enabled
                || target.tailscale_enabled
                || *current_status != DirectListenerStatus::default()
            {
                *current_status = DirectListenerStatus::default();
                status_tx.send_replace(current_status.clone());
            }
            if snap.sleeping {
                sleep_gate.mark_parked(snap.generation);
            } else if snap.last_sleep_gen > 0 {
                sleep_gate.mark_parked(snap.last_sleep_gen);
            }
        }

        #[allow(clippy::too_many_arguments)]
        async fn reconcile_tailscale(
            target: &ListenerTarget,
            power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
            wake_released_rx: &watch::Receiver<u64>,
            bound: &mut TailscaleBindState,
            provider: &TailscaleInterfaceProvider,
            cli_probe: &TailscaleCliProbeFn,
            ts_binder: &TailscaleBindFn,
            ts_can_verify: &Option<TailscaleTunnelVerifyFn>,
            test_tailscale_addrs: Option<(IpAddr, IpAddr)>,
            limiter: &Arc<IpLimiter>,
            ts_binding_gen: &Arc<std::sync::atomic::AtomicU64>,
            ts_tunnel_verified: &Arc<AtomicBool>,
            accepted_tx: &mpsc::Sender<AcceptedDirect>,
            cancel: &CancellationToken,
        ) -> TailscaleReconcile {
            let start_snap = *power_rx.borrow();
            let sleeping =
                start_snap.sleeping || *wake_released_rx.borrow() < start_snap.generation;
            if !target.tailscale_enabled || sleeping {
                clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                return TailscaleReconcile::Done {
                    status: TailscaleListenerStatus::Off,
                    tunnel_verified: false,
                };
            }
            let mut candidates = match (provider)() {
                Ok(candidates) => candidates,
                Err(message) => {
                    clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                    return TailscaleReconcile::Done {
                        status: TailscaleListenerStatus::Error { message },
                        tunnel_verified: false,
                    };
                }
            };
            let cli = {
                let probe_fut = (cli_probe)();
                tokio::pin!(probe_fut);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                        return TailscaleReconcile::Cancelled;
                    }
                    changed = power_rx.changed() => {
                        if changed.is_err() {
                            clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                            return TailscaleReconcile::Cancelled;
                        }
                        let snap = *power_rx.borrow_and_update();
                        clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                        return TailscaleReconcile::PowerChanged(snap);
                    }
                    probe = &mut probe_fut => probe,
                }
            };
            let after_probe_snap = *power_rx.borrow_and_update();
            if after_probe_snap.sleeping
                || after_probe_snap.generation != start_snap.generation
                || *wake_released_rx.borrow() < after_probe_snap.generation
            {
                clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                return TailscaleReconcile::PowerChanged(after_probe_snap);
            }

            let magic_dns = match cli {
                TailscaleCliProbe::Running { magic_dns, ips } => {
                    if !ips.is_empty() {
                        candidates.retain(|candidate| ips.contains(&candidate.ip));
                    }
                    if candidates.is_empty() {
                        clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                        return TailscaleReconcile::Done {
                            status: TailscaleListenerStatus::Disconnected,
                            tunnel_verified: false,
                        };
                    }
                    magic_dns
                }
                TailscaleCliProbe::Disconnected => {
                    clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                    return TailscaleReconcile::Done {
                        status: TailscaleListenerStatus::Disconnected,
                        tunnel_verified: false,
                    };
                }
                TailscaleCliProbe::NotInstalled => {
                    if candidates.is_empty() {
                        clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                        return TailscaleReconcile::Done {
                            status: TailscaleListenerStatus::NotInstalled,
                            tunnel_verified: false,
                        };
                    }
                    None
                }
                TailscaleCliProbe::Unavailable => {
                    if candidates.is_empty() {
                        clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                        return TailscaleReconcile::Done {
                            status: TailscaleListenerStatus::Disconnected,
                            tunnel_verified: false,
                        };
                    }
                    None
                }
            };

            // Key staleness on the exact wanted candidate set (IPs, port, interface name,
            // interface index) AND observed OS tunnel eligibility (tracked separately from
            // `sock.tunnel_verified` so a conventional fallback when OS checks pass but socket
            // enforcement fails does not churn on unchanged refreshes). Track the previously
            // desired candidate set separately from successfully bound sockets so a repeated
            // bind failure on one family (e.g. persistent IPv6 AddrInUse) retries only the
            // missing bind without cancelling healthy working listeners on another family,
            // while any genuine candidate addition, removal, interface/index replacement, or
            // OS eligibility transition still clears and rebinds all sockets together at the
            // new `ts_epoch`.
            let wanted: BTreeMap<IpAddr, WantedTailscaleSocket> = candidates
                .iter()
                .filter(|c| !c.ip.is_unspecified())
                .map(|c| {
                    let os_tunnel_eligible = ts_can_verify
                        .as_ref()
                        .map(|check| (check)(c.ip, &c.interface));
                    (
                        c.ip,
                        WantedTailscaleSocket {
                            port: target.port,
                            interface: c.interface.clone(),
                            if_index: c.if_index,
                            os_tunnel_eligible,
                        },
                    )
                })
                .collect();
            let candidate_set_changed = !bound.bound.is_empty() && bound.wanted != wanted;
            let bound_stale = bound.bound.iter().any(|(ip, sock)| {
                wanted.get(ip)
                    != Some(&WantedTailscaleSocket {
                        port: sock.port,
                        interface: sock.interface.clone(),
                        if_index: sock.if_index,
                        os_tunnel_eligible: sock.os_tunnel_eligible,
                    })
            });
            if candidate_set_changed || bound_stale {
                clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
            }
            bound.wanted = wanted;

            let ts_epoch = if bound.bound.is_empty() {
                ts_binding_gen.fetch_add(1, Ordering::AcqRel) + 1
            } else {
                let current = ts_binding_gen.load(Ordering::Acquire);
                if current == 0 {
                    ts_binding_gen.fetch_add(1, Ordering::AcqRel) + 1
                } else {
                    current
                }
            };

            let mut first_conflict: Option<String> = None;
            let mut first_error: Option<String> = None;

            for candidate in &candidates {
                if candidate.ip.is_unspecified() {
                    continue;
                }
                if let Some(existing) = bound.bound.get(&candidate.ip) {
                    if existing.port == target.port
                        && existing.interface == candidate.interface
                        && existing.if_index == candidate.if_index
                    {
                        continue;
                    }
                }
                // Never bind 0.0.0.0 or ::; bind only explicit filtered Tailscale tunnel addresses.
                let addr = match candidate.ip {
                    IpAddr::V4(v4) => SocketAddr::V4(SocketAddrV4::new(v4, target.port)),
                    IpAddr::V6(v6) => SocketAddr::V6(SocketAddrV6::new(v6, target.port, 0, 0)),
                };
                let os_tunnel_eligible = bound
                    .wanted
                    .get(&candidate.ip)
                    .and_then(|w| w.os_tunnel_eligible);
                match (ts_binder)(addr, &candidate.interface) {
                    Ok((listener, tunnel_verified)) => {
                        let binding_cancel = CancellationToken::new();
                        let task = spawn_accept_loop(
                            listener,
                            RouteKind::Tailscale,
                            Some(candidate.interface.clone()),
                            candidate.if_index,
                            tunnel_verified,
                            test_tailscale_addrs,
                            ts_epoch,
                            limiter.clone(),
                            accepted_tx.clone(),
                            binding_cancel.clone(),
                        );
                        bound.bound.insert(
                            candidate.ip,
                            BoundSocket {
                                interface: candidate.interface.clone(),
                                if_index: candidate.if_index,
                                port: target.port,
                                tunnel_verified,
                                os_tunnel_eligible,
                                cancel: binding_cancel,
                                task,
                            },
                        );
                    }
                    Err(err) => {
                        if err.kind() == std::io::ErrorKind::AddrInUse {
                            first_conflict.get_or_insert_with(|| err.to_string());
                        } else {
                            first_error.get_or_insert_with(|| err.to_string());
                        }
                        log::warn!(
                            "remote direct: failed to bind tailscale {} ({}): {}",
                            addr,
                            candidate.interface,
                            err
                        );
                    }
                }
            }

            let post_bind_snap = *power_rx.borrow();
            if post_bind_snap.sleeping
                || post_bind_snap.generation != start_snap.generation
                || *wake_released_rx.borrow() < post_bind_snap.generation
            {
                clear_ts_bound(bound, ts_binding_gen, ts_tunnel_verified).await;
                return TailscaleReconcile::PowerChanged(*power_rx.borrow_and_update());
            }

            let all_verified = !bound.bound.is_empty()
                && bound.bound.len() == bound.wanted.len()
                && bound.bound.values().all(|sock| sock.tunnel_verified);
            ts_tunnel_verified.store(all_verified, Ordering::Release);
            for candidate in &candidates {
                if let Some(sock) = bound.bound.get(&candidate.ip) {
                    return TailscaleReconcile::Done {
                        status: TailscaleListenerStatus::Listening {
                            interface: sock.interface.clone(),
                            magic_dns,
                            ipv4: candidate.ip.to_string(),
                            port: sock.port,
                        },
                        tunnel_verified: all_verified,
                    };
                }
            }
            ts_tunnel_verified.store(false, Ordering::Release);
            if let Some(error) = first_conflict {
                TailscaleReconcile::Done {
                    status: TailscaleListenerStatus::PortConflict {
                        port: target.port,
                        error,
                    },
                    tunnel_verified: false,
                }
            } else {
                TailscaleReconcile::Done {
                    status: TailscaleListenerStatus::Error {
                        message: first_error
                            .unwrap_or_else(|| "Could not bind Tailscale listener".into()),
                    },
                    tunnel_verified: false,
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        async fn reconcile_routes(
            run_lan: bool,
            run_ts: bool,
            target: &ListenerTarget,
            power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
            wake_released_rx: &mut watch::Receiver<u64>,
            lan_bound: &mut BTreeMap<Ipv4Addr, BoundSocket>,
            ts_bound: &mut TailscaleBindState,
            lan_provider: &LanInterfaceProvider,
            ts_provider: &TailscaleInterfaceProvider,
            ts_cli_probe: &TailscaleCliProbeFn,
            ts_binder: &TailscaleBindFn,
            ts_can_verify: &Option<TailscaleTunnelVerifyFn>,
            test_tailscale_addrs: Option<(IpAddr, IpAddr)>,
            limiter: &Arc<IpLimiter>,
            binding_gen: &Arc<std::sync::atomic::AtomicU64>,
            ts_binding_gen: &Arc<std::sync::atomic::AtomicU64>,
            ts_tunnel_verified: &Arc<AtomicBool>,
            accepted_tx: &mpsc::Sender<AcceptedDirect>,
            rebind_burst_start: &mut Option<Instant>,
            rebind_at: &mut Option<Instant>,
            current_status: &mut DirectListenerStatus,
            status_tx: &watch::Sender<DirectListenerStatus>,
            sleep_gate: &Arc<DirectSleepGate>,
            cancel: &CancellationToken,
        ) -> bool {
            let mut do_lan = run_lan;
            let mut do_ts = run_ts;
            loop {
                let snap = *power_rx.borrow_and_update();
                let blocked = snap.sleeping || *wake_released_rx.borrow() < snap.generation;
                if blocked {
                    park_for_sleep(
                        snap,
                        lan_bound,
                        ts_bound,
                        ts_binding_gen,
                        ts_tunnel_verified,
                        rebind_burst_start,
                        rebind_at,
                        target,
                        current_status,
                        status_tx,
                        sleep_gate,
                    )
                    .await;
                    return true;
                }
                let _ = wake_released_rx.borrow_and_update();
                if do_lan {
                    current_status.lan = reconcile_lan(
                        target,
                        false,
                        lan_bound,
                        lan_provider,
                        limiter,
                        binding_gen,
                        accepted_tx,
                    )
                    .await;
                }
                if do_ts {
                    match reconcile_tailscale(
                        target,
                        power_rx,
                        wake_released_rx,
                        ts_bound,
                        ts_provider,
                        ts_cli_probe,
                        ts_binder,
                        ts_can_verify,
                        test_tailscale_addrs,
                        limiter,
                        ts_binding_gen,
                        ts_tunnel_verified,
                        accepted_tx,
                        cancel,
                    )
                    .await
                    {
                        TailscaleReconcile::Done {
                            status,
                            tunnel_verified,
                        } => {
                            current_status.tailscale = status;
                            current_status.tailscale_tunnel_verified = tunnel_verified;
                            current_status.tailscale_binding_generation =
                                ts_binding_gen.load(Ordering::Acquire);
                            current_status.tailscale_probe_generation =
                                current_status.tailscale_probe_generation.saturating_add(1);
                        }
                        TailscaleReconcile::Cancelled => {
                            clear_bound(lan_bound).await;
                            clear_ts_bound(ts_bound, ts_binding_gen, ts_tunnel_verified).await;
                            *current_status = DirectListenerStatus::default();
                            status_tx.send_replace(current_status.clone());
                            return false;
                        }
                        TailscaleReconcile::PowerChanged(next_snap) => {
                            let next_blocked = next_snap.sleeping
                                || *wake_released_rx.borrow() < next_snap.generation;
                            if next_blocked {
                                park_for_sleep(
                                    next_snap,
                                    lan_bound,
                                    ts_bound,
                                    ts_binding_gen,
                                    ts_tunnel_verified,
                                    rebind_burst_start,
                                    rebind_at,
                                    target,
                                    current_status,
                                    status_tx,
                                    sleep_gate,
                                )
                                .await;
                                return true;
                            }
                            if next_snap.last_sleep_gen > 0 {
                                sleep_gate.mark_parked(next_snap.last_sleep_gen);
                            }
                            do_lan = true;
                            do_ts = true;
                            continue;
                        }
                    }
                }
                let final_snap = *power_rx.borrow();
                if final_snap.sleeping || *wake_released_rx.borrow() < final_snap.generation {
                    let final_snap = *power_rx.borrow_and_update();
                    park_for_sleep(
                        final_snap,
                        lan_bound,
                        ts_bound,
                        ts_binding_gen,
                        ts_tunnel_verified,
                        rebind_burst_start,
                        rebind_at,
                        target,
                        current_status,
                        status_tx,
                        sleep_gate,
                    )
                    .await;
                    return true;
                }
                status_tx.send_if_modified(|cur| {
                    if *cur != *current_status {
                        *cur = current_status.clone();
                        true
                    } else {
                        false
                    }
                });
                return true;
            }
        }

        let mut current_status = DirectListenerStatus::default();
        if !reconcile_routes(
            true,
            true,
            &target,
            &mut power_rx,
            &mut wake_released_rx,
            &mut lan_bound,
            &mut ts_bound,
            &lan_provider,
            &ts_provider,
            &ts_cli_probe,
            &ts_binder,
            &ts_can_verify,
            test_tailscale_addrs,
            &limiter,
            &binding_gen,
            &ts_binding_gen,
            &ts_tunnel_verified,
            &accepted_tx,
            &mut rebind_burst_start,
            &mut rebind_at,
            &mut current_status,
            &status_tx,
            &sleep_gate,
            &cancel,
        )
        .await
        {
            return;
        }
        status_tx.send_replace(current_status.clone());

        loop {
            let rebind_sleep = async {
                match rebind_at {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };

            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    clear_bound(&mut lan_bound).await;
                    clear_ts_bound(&mut ts_bound, &ts_binding_gen, &ts_tunnel_verified).await;
                    status_tx.send_replace(DirectListenerStatus::default());
                    break;
                }
                changed = power_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    rebind_burst_start = None;
                    rebind_at = None;
                    if !reconcile_routes(
                        true,
                        true,
                        &target,
                        &mut power_rx,
                        &mut wake_released_rx,
                        &mut lan_bound,
                        &mut ts_bound,
                        &lan_provider,
                        &ts_provider,
                        &ts_cli_probe,
                        &ts_binder,
                        &ts_can_verify,
                        test_tailscale_addrs,
                        &limiter,
                        &binding_gen,
                        &ts_binding_gen,
                        &ts_tunnel_verified,
                        &accepted_tx,
                        &mut rebind_burst_start,
                        &mut rebind_at,
                        &mut current_status,
                        &status_tx,
                        &sleep_gate,
                        &cancel,
                    )
                    .await
                    {
                        break;
                    }
                }
                _ = async {
                    if wake_released_rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                } => {
                    let _ = wake_released_rx.borrow_and_update();
                    rebind_burst_start = None;
                    rebind_at = None;
                    if !reconcile_routes(
                        true,
                        true,
                        &target,
                        &mut power_rx,
                        &mut wake_released_rx,
                        &mut lan_bound,
                        &mut ts_bound,
                        &lan_provider,
                        &ts_provider,
                        &ts_cli_probe,
                        &ts_binder,
                        &ts_can_verify,
                        test_tailscale_addrs,
                        &limiter,
                        &binding_gen,
                        &ts_binding_gen,
                        &ts_tunnel_verified,
                        &accepted_tx,
                        &mut rebind_burst_start,
                        &mut rebind_at,
                        &mut current_status,
                        &status_tx,
                        &sleep_gate,
                        &cancel,
                    )
                    .await
                    {
                        break;
                    }
                }
                msg = control_rx.recv() => {
                    let Some(msg) = msg else { break; };
                    match msg {
                        ControlMsg::Configure { target: next_target, scope, reply } => {
                            let port_changed = next_target.port != target.port;
                            let run_lan = port_changed
                                || matches!(scope, ReconcileScope::All | ReconcileScope::Lan)
                                || next_target.lan_enabled != target.lan_enabled;
                            let run_ts = port_changed
                                || matches!(scope, ReconcileScope::All | ReconcileScope::Tailscale)
                                || next_target.tailscale_enabled != target.tailscale_enabled;
                            target = next_target;
                            if (run_lan && run_ts)
                                || (!target.lan_enabled && !target.tailscale_enabled)
                            {
                                rebind_burst_start = None;
                                rebind_at = None;
                            }
                            let alive = reconcile_routes(
                                run_lan,
                                run_ts,
                                &target,
                                &mut power_rx,
                                &mut wake_released_rx,
                                &mut lan_bound,
                                &mut ts_bound,
                                &lan_provider,
                                &ts_provider,
                                &ts_cli_probe,
                                &ts_binder,
                                &ts_can_verify,
                                test_tailscale_addrs,
                                &limiter,
                                &binding_gen,
                                &ts_binding_gen,
                                &ts_tunnel_verified,
                                &accepted_tx,
                                &mut rebind_burst_start,
                                &mut rebind_at,
                                &mut current_status,
                                &status_tx,
                                &sleep_gate,
                                &cancel,
                            )
                            .await;
                            let _ = reply.send(current_status.clone());
                            if !alive {
                                break;
                            }
                        }
                        #[cfg(test)]
                        ControlMsg::TriggerRebind { reply } => {
                            rebind_burst_start = None;
                            rebind_at = None;
                            let alive = reconcile_routes(
                                true,
                                true,
                                &target,
                                &mut power_rx,
                                &mut wake_released_rx,
                                &mut lan_bound,
                                &mut ts_bound,
                                &lan_provider,
                                &ts_provider,
                                &ts_cli_probe,
                                &ts_binder,
                                &ts_can_verify,
                                test_tailscale_addrs,
                                &limiter,
                                &binding_gen,
                                &ts_binding_gen,
                                &ts_tunnel_verified,
                                &accepted_tx,
                                &mut rebind_burst_start,
                                &mut rebind_at,
                                &mut current_status,
                                &status_tx,
                                &sleep_gate,
                                &cancel,
                            )
                            .await;
                            let _ = reply.send(current_status.clone());
                            if !alive {
                                break;
                            }
                        }
                    }
                }
                _ = async {
                    if net_rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                } => {
                    let _ = *net_rx.borrow_and_update();
                    if (target.lan_enabled || target.tailscale_enabled) && !power_rx.borrow().sleeping {
                        let now = Instant::now();
                        let start = *rebind_burst_start.get_or_insert(now);
                        let cap = start + liveness::MAX_DEBOUNCE;
                        rebind_at = Some((now + DIRECT_REBIND_DEBOUNCE).min(cap));
                    }
                }
                _ = rebind_sleep => {
                    rebind_burst_start = None;
                    rebind_at = None;
                    if !reconcile_routes(
                        true,
                        true,
                        &target,
                        &mut power_rx,
                        &mut wake_released_rx,
                        &mut lan_bound,
                        &mut ts_bound,
                        &lan_provider,
                        &ts_provider,
                        &ts_cli_probe,
                        &ts_binder,
                        &ts_can_verify,
                        test_tailscale_addrs,
                        &limiter,
                        &binding_gen,
                        &ts_binding_gen,
                        &ts_tunnel_verified,
                        &accepted_tx,
                        &mut rebind_burst_start,
                        &mut rebind_at,
                        &mut current_status,
                        &status_tx,
                        &sleep_gate,
                        &cancel,
                    )
                    .await
                    {
                        break;
                    }
                }
            }
        }
    });

    (
        DirectListenerHandle {
            control_tx,
            status_rx,
            ts_binding_gen: handle_ts_binding_gen,
            ts_tunnel_verified: handle_ts_tunnel_verified,
        },
        accepted_rx,
    )
}

fn bind_tcp_listener(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let std_listener = std::net::TcpListener::bind(addr)?;
    std_listener.set_nonblocking(true)?;
    TcpListener::from_std(std_listener)
}

#[allow(clippy::too_many_arguments)]
fn spawn_accept_loop(
    listener: TcpListener,
    route: RouteKind,
    tunnel_interface: Option<String>,
    tunnel_if_index: Option<u32>,
    tunnel_verified: bool,
    test_tailscale_addrs: Option<(IpAddr, IpAddr)>,
    binding_generation: u64,
    limiter: Arc<IpLimiter>,
    accepted_tx: mpsc::Sender<AcceptedDirect>,
    binding_cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let (tcp, peer) = match listener.accept().await {
                Ok(pair) => pair,
                Err(err) => {
                    log::debug!("remote direct accept error: {err}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            let Ok(local_addr) = tcp.local_addr() else {
                drop(tcp);
                continue;
            };
            let Some((open_guard, handshake_guard)) = limiter.try_acquire(peer.ip()) else {
                // Gate 1: immediately drop over-limit connections with zero bytes sent.
                drop(tcp);
                continue;
            };
            let verified_if_index = if route == RouteKind::Tailscale && tunnel_verified {
                if test_tailscale_addrs.is_some() {
                    tunnel_if_index.filter(|&idx| idx > 0)
                } else {
                    tunnel_interface.as_deref().and_then(|iface| {
                        super::tailscale::verify_accepted_tunnel_socket(
                            &tcp,
                            iface,
                            tunnel_if_index,
                            local_addr,
                        )
                    })
                }
            } else {
                None
            };
            let accepted_tunnel_verified =
                tunnel_interface.is_some() && verified_if_index.is_some();
            let (meta_local_addr, meta_peer_addr) = match test_tailscale_addrs {
                Some((local_ip, peer_ip)) => (
                    SocketAddr::new(local_ip, local_addr.port()),
                    SocketAddr::new(peer_ip, peer.port()),
                ),
                None => (local_addr, peer),
            };
            let socket_meta = DirectSocketMeta {
                local_addr: meta_local_addr,
                peer_addr: meta_peer_addr,
                tunnel_interface: tunnel_interface.clone(),
                tunnel_if_index: verified_if_index,
                tunnel_verified: accepted_tunnel_verified,
                binding_generation,
            };
            let deadline = Instant::now() + DIRECT_HANDSHAKE_TIMEOUT;
            let accepted_tx = accepted_tx.clone();
            let binding_cancel = binding_cancel.clone();
            tokio::spawn(async move {
                let stream = tokio::select! {
                    biased;
                    _ = binding_cancel.cancelled() => return,
                    stream = accept_direct_websocket(tcp, deadline) => match stream {
                        Some(stream) => stream,
                        None => return,
                    },
                };
                if binding_cancel.is_cancelled() || Instant::now() >= deadline {
                    return;
                }
                let accepted = AcceptedDirect {
                    stream,
                    route,
                    socket_meta,
                    deadline,
                    binding_cancel: binding_cancel.clone(),
                    open_guard,
                    handshake_guard,
                };
                tokio::select! {
                    biased;
                    _ = binding_cancel.cancelled() => {}
                    _ = tokio::time::sleep_until(deadline) => {}
                    res = accepted_tx.send(accepted) => {
                        let _ = res;
                    }
                }
            });
        }
    })
}

pub(super) async fn reject_busy(mut stream: DirectWebSocket) {
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        stream.send(Message::Binary(
            runner_core::companion::channel::Reject::Busy.frame().into(),
        )),
    )
    .await;
    let _ = tokio::time::timeout(Duration::from_millis(200), stream.close(None)).await;
}

pub(super) async fn pump_direct_ws(
    stream: DirectWebSocket,
    mut writer_rx: mpsc::Receiver<Message>,
    on_binary: impl FnMut(Vec<u8>) -> bool + Send + 'static,
) -> (JoinHandle<()>, JoinHandle<()>) {
    let (mut ws_sink, mut ws_stream) = stream.split();
    let (control_tx, mut control_rx) = mpsc::channel::<Message>(8);
    let writer_dead = CancellationToken::new();
    let writer_dead_rx = writer_dead.clone();
    let reader_timed_out = CancellationToken::new();
    let reader_timed_out_rx = reader_timed_out.clone();

    let writer = tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                biased;
                _ = reader_timed_out_rx.cancelled() => return,
                Some(control) = control_rx.recv() => control,
                item = writer_rx.recv() => match item {
                    Some(msg) => msg,
                    None => break,
                },
            };
            let send_failed = tokio::select! {
                biased;
                _ = reader_timed_out_rx.cancelled() => return,
                res = tokio::time::timeout(Duration::from_secs(10), ws_sink.send(msg)) => {
                    res.map_or(true, |r| r.is_err())
                }
            };
            if send_failed {
                writer_dead.cancel();
                return;
            }
        }
        if reader_timed_out_rx.is_cancelled() {
            return;
        }
        let _ = tokio::time::timeout(
            Duration::from_millis(500),
            ws_sink.send(Message::Close(None)),
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_millis(500), ws_sink.flush()).await;
    });

    let mut on_binary = on_binary;
    let reader = tokio::spawn(async move {
        let mut last_received = Instant::now();
        let mut awaiting_pong: Option<Instant> = None;
        loop {
            let deadline = awaiting_pong.unwrap_or(last_received + DIRECT_IDLE_PING);
            let frame = tokio::select! {
                biased;
                _ = writer_dead_rx.cancelled() => break,
                frame = ws_stream.next() => match frame {
                    Some(frame) => frame,
                    None => break,
                },
                _ = tokio::time::sleep_until(deadline) => {
                    if awaiting_pong.is_some() {
                        reader_timed_out.cancel();
                        break;
                    }
                    match control_tx.try_send(Message::Ping(Vec::new().into())) {
                        Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {
                            awaiting_pong = Some(Instant::now() + DIRECT_PONG_TIMEOUT);
                            continue;
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            reader_timed_out.cancel();
                            break;
                        }
                    }
                }
            };
            match frame {
                Ok(Message::Binary(bytes)) => {
                    last_received = Instant::now();
                    awaiting_pong = None;
                    if !on_binary(bytes.to_vec()) {
                        break;
                    }
                }
                Ok(Message::Ping(payload)) => {
                    last_received = Instant::now();
                    awaiting_pong = None;
                    let _ = control_tx.try_send(Message::Pong(payload));
                }
                Ok(Message::Pong(_)) => {
                    last_received = Instant::now();
                    awaiting_pong = None;
                }
                Ok(Message::Close(_)) | Ok(Message::Text(_)) | Err(_) => break,
                Ok(_) => {}
            }
        }
    });

    (reader, writer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn address_filter_keeps_only_private_lan_ipv4_and_drops_virtual_interfaces() {
        let input: Vec<(String, IpAddr)> = vec![
            ("lo0".into(), "127.0.0.1".parse().unwrap()),
            ("en0".into(), "192.168.1.42".parse().unwrap()),
            ("en1".into(), "10.0.1.9".parse().unwrap()),
            ("eth0".into(), "172.16.4.2".parse().unwrap()),
            ("en2".into(), "172.32.0.1".parse().unwrap()), // public, not 172.16/12
            ("en3".into(), "169.254.1.2".parse().unwrap()), // link-local
            ("en4".into(), "100.64.1.2".parse().unwrap()), // CGNAT / Tailscale
            ("en5".into(), "100.100.100.100".parse().unwrap()), // CGNAT
            ("en6".into(), "8.8.8.8".parse().unwrap()),    // public
            ("en7".into(), "0.0.0.0".parse().unwrap()),    // wildcard
            ("en8".into(), "fe80::1".parse().unwrap()),    // IPv6
            ("en9".into(), "fd00::1".parse().unwrap()),    // IPv6 ULA
            ("utun3".into(), "10.8.0.2".parse().unwrap()),
            ("awdl0".into(), "192.168.50.1".parse().unwrap()),
            ("llw0".into(), "192.168.50.2".parse().unwrap()),
            ("ap1".into(), "192.168.50.3".parse().unwrap()),
            ("anpi0".into(), "192.168.50.4".parse().unwrap()),
            ("bridge100".into(), "192.168.64.1".parse().unwrap()),
            ("br-a1b2c3d4e5f6".into(), "172.18.0.1".parse().unwrap()),
            ("BR-00ffaa".into(), "172.19.0.1".parse().unwrap()),
            ("br0".into(), "192.168.10.2".parse().unwrap()),
            ("docker0".into(), "172.17.0.1".parse().unwrap()),
            ("veth1234".into(), "172.18.0.2".parse().unwrap()),
            ("virbr0".into(), "192.168.122.1".parse().unwrap()),
            ("tailscale0".into(), "10.99.0.1".parse().unwrap()),
            ("wg0".into(), "10.10.10.1".parse().unwrap()),
            ("zt0".into(), "10.147.17.1".parse().unwrap()),
            ("vmnet8".into(), "192.168.200.1".parse().unwrap()),
            ("vboxnet0".into(), "192.168.56.1".parse().unwrap()),
            ("vEthernet (WSL)".into(), "172.24.0.1".parse().unwrap()),
        ];
        let kept = filter_lan_interfaces(input);
        let kept_pairs: Vec<(&str, String)> = kept
            .iter()
            .map(|c| (c.interface.as_str(), c.ipv4.to_string()))
            .collect();
        assert_eq!(
            kept_pairs,
            vec![
                ("en0", "192.168.1.42".to_owned()),
                ("eth0", "172.16.4.2".to_owned()),
                ("en1", "10.0.1.9".to_owned()),
                ("br0", "192.168.10.2".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn gate_rejects_wrong_path_origin_and_plain_http_with_zero_bytes() {
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let addr = listener.local_addr().unwrap();

        let requests = [
            "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            "GET /other HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            "GET /runner/v1/channel?extra=1 HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            "GET /runner/v1/channel HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        ];

        for raw in requests {
            let listener_clone = Arc::clone(&listener);
            let server = tokio::spawn(async move {
                let (tcp, _) = listener_clone.accept().await.unwrap();
                let accepted =
                    accept_direct_websocket(tcp, Instant::now() + Duration::from_secs(2)).await;
                assert!(accepted.is_none(), "request must be rejected: {raw:?}");
            });
            let mut client = TcpStream::connect(addr).await.unwrap();
            client.write_all(raw.as_bytes()).await.unwrap();
            let mut reply = Vec::new();
            let _ = client.read_to_end(&mut reply).await;
            server.await.unwrap();
            assert!(
                reply.is_empty(),
                "rejected request must receive zero bytes, got {:?} for {raw:?}",
                String::from_utf8_lossy(&reply)
            );
        }

        // Valid upgrade on /runner/v1/channel without Origin succeeds.
        let listener_clone = Arc::clone(&listener);
        let server = tokio::spawn(async move {
            let (tcp, _) = listener_clone.accept().await.unwrap();
            accept_direct_websocket(tcp, Instant::now() + Duration::from_secs(2))
                .await
                .expect("valid direct upgrade must succeed");
        });
        let req = tokio_tungstenite::tungstenite::http::Request::builder()
            .uri(format!("ws://{addr}{CHANNEL_PATH}"))
            .header("Host", addr.to_string())
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header(
                "Sec-WebSocket-Key",
                tokio_tungstenite::tungstenite::handshake::client::generate_key(),
            )
            .body(())
            .unwrap();
        let tcp = TcpStream::connect(addr).await.unwrap();
        let (_ws, _resp) = tokio_tungstenite::client_async(req, tcp).await.unwrap();
        server.await.unwrap();
    }

    #[test]
    fn per_ip_limiter_enforces_open_and_handshake_caps() {
        let limiter = Arc::new(IpLimiter::default());
        let ip: IpAddr = "192.168.1.99".parse().unwrap();
        let other: IpAddr = "192.168.1.100".parse().unwrap();

        // At most 2 unfinished handshakes per remote IP.
        let (o1, h1) = limiter.try_acquire(ip).unwrap();
        let (o2, h2) = limiter.try_acquire(ip).unwrap();
        assert!(limiter.try_acquire(ip).is_none());
        // Different IP is unaffected.
        let (_other_o, _other_h) = limiter.try_acquire(other).unwrap();

        // Completing handshakes releases handshake slots while keeping open slots up to 8.
        drop(h1);
        drop(h2);
        let mut opens = vec![o1, o2];
        for _ in 2..MAX_OPEN_PER_IP {
            let (o, h) = limiter.try_acquire(ip).unwrap();
            drop(h);
            opens.push(o);
        }
        // 9th open connection is rejected even with 0 active handshakes.
        assert!(limiter.try_acquire(ip).is_none());

        drop(opens.pop());
        let (_o, _h) = limiter.try_acquire(ip).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_upgrade_times_out_at_ten_seconds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _client = TcpStream::connect(addr).await.unwrap();
        let (tcp, _) = listener.accept().await.unwrap();

        let deadline = Instant::now() + DIRECT_HANDSHAKE_TIMEOUT;
        let mut task = tokio::spawn(async move { accept_direct_websocket(tcp, deadline).await });

        tokio::time::advance(Duration::from_secs(9)).await;
        tokio::task::yield_now().await;
        assert!(!task.is_finished());

        tokio::time::advance(Duration::from_secs(1)).await;
        let result = (&mut task).await.unwrap();
        assert!(result.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn rebinds_on_debounced_network_change_and_handles_sleep_wake_and_port_conflict() {
        let signal = Arc::new(liveness::Signal::default());
        let (wake_tx, wake_rx) = watch::channel(0u64);
        let sleep_gate = DirectSleepGate::new();
        let cancel = CancellationToken::new();

        // Pick an ephemeral port on 127.0.0.1 by binding and releasing; use a custom provider
        // returning 127.0.0.1 so this test never depends on host Wi-Fi interfaces.
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let interfaces = Arc::new(Mutex::new(Vec::<InterfaceCandidate>::new()));
        let provider_ifaces = interfaces.clone();
        let (handle, _accepted_rx) = spawn_with_providers(
            ListenerTarget {
                lan_enabled: true,
                tailscale_enabled: false,
                port,
            },
            signal.clone(),
            wake_rx,
            sleep_gate.clone(),
            cancel.clone(),
            Arc::new(move || Ok(provider_ifaces.lock().unwrap().clone())),
            Arc::new(|| Ok(Vec::new())),
            Arc::new(|| Box::pin(async { TailscaleCliProbe::NotInstalled })),
        );

        let mut status_rx = handle.subscribe_status();
        // Wait for initial NoNetwork state.
        let status = handle.trigger_rebind().await;
        assert_eq!(status.lan, LanListenerStatus::NoNetwork);

        // Add interface and fire network change; must debounce 500ms before rebinding.
        interfaces.lock().unwrap().push(InterfaceCandidate {
            interface: "en0".into(),
            ipv4: Ipv4Addr::LOCALHOST,
        });
        let _ = status_rx.borrow_and_update();
        signal.fire();
        tokio::time::advance(Duration::from_millis(400)).await;
        tokio::task::yield_now().await;
        assert_eq!(handle.status().lan, LanListenerStatus::NoNetwork);

        tokio::time::advance(Duration::from_millis(100)).await;
        status_rx.changed().await.unwrap();
        assert_eq!(
            handle.status().lan,
            LanListenerStatus::Listening {
                interface: "en0".into(),
                ipv4: "127.0.0.1".into(),
                port,
            }
        );

        // Sleep closes listening socket and marks sleep_gate parked.
        let snap = signal.enter_sleep(liveness::SleepOrigin::WillSleep, None, None);
        sleep_gate
            .wait_parked(snap.generation, Instant::now() + Duration::from_secs(1))
            .await;
        assert_eq!(handle.status().lan, LanListenerStatus::Off);

        // While sleeping, another process grabs the port -> wake reports PortConflict.
        let blocker =
            std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).unwrap();
        let wake = signal.enter_wake();
        wake_tx.send_replace(wake.generation);
        status_rx
            .wait_for(|s| matches!(s.lan, LanListenerStatus::PortConflict { .. }))
            .await
            .unwrap();
        assert!(matches!(
            handle.status().lan,
            LanListenerStatus::PortConflict { port: p, .. } if p == port
        ));

        // Free port and rebind -> Listening again.
        drop(blocker);
        let status = handle.trigger_rebind().await;
        assert_eq!(
            status.lan,
            LanListenerStatus::Listening {
                interface: "en0".into(),
                ipv4: "127.0.0.1".into(),
                port,
            }
        );

        cancel.cancel();
    }

    #[test]
    fn tailscale_address_filter_keeps_only_tailscale_ips_on_tunnel_adapters() {
        let input: Vec<(String, IpAddr, bool)> = vec![
            ("utun4".into(), "100.88.14.2".parse().unwrap(), true),
            (
                "utun4".into(),
                "fd7a:115c:a1e0::1234".parse().unwrap(),
                true,
            ),
            ("tailscale0".into(), "100.64.0.1".parse().unwrap(), true),
            ("Tailscale".into(), "100.127.255.254".parse().unwrap(), true),
            (
                "Tailscale Tunnel".into(),
                "100.90.1.2".parse().unwrap(),
                true,
            ),
            (
                "Tailscale WireGuard".into(),
                "100.90.1.3".parse().unwrap(),
                true,
            ),
            // Down / inactive tunnel adapters must be rejected even with Tailscale IPs.
            ("utun12".into(), "100.88.14.9".parse().unwrap(), false),
            ("tailscale1".into(), "100.88.14.10".parse().unwrap(), false),
            ("Tailscale".into(), "100.88.14.11".parse().unwrap(), false),
            // Lookalike virtual/bridge adapters containing "tailscale" must be rejected.
            (
                "vEthernet (Tailscale)".into(),
                "100.88.14.4".parse().unwrap(),
                true,
            ),
            ("br-tailscale".into(), "100.88.14.5".parse().unwrap(), true),
            (
                "docker-tailscale".into(),
                "100.88.14.6".parse().unwrap(),
                true,
            ),
            (
                "tailscale-bridge".into(),
                "100.88.14.7".parse().unwrap(),
                true,
            ),
            ("utun-fake".into(), "100.88.14.8".parse().unwrap(), true),
            // Non-Tailscale IPs or non-tunnel adapters.
            ("utun3".into(), "10.8.0.2".parse().unwrap(), true), // non-CGNAT VPN on utun
            ("utun5".into(), "198.18.0.1".parse().unwrap(), true), // proxy fake-IP on utun
            ("utun6".into(), "fe80::1".parse().unwrap(), true),  // IPv6 link-local on utun
            ("utun7".into(), "fd00::1".parse().unwrap(), true),  // non-Tailscale ULA on utun
            ("en0".into(), "100.88.14.3".parse().unwrap(), true), // CGNAT on non-tunnel adapter
            ("docker0".into(), "100.64.0.2".parse().unwrap(), true),
            ("utun8".into(), "100.63.255.255".parse().unwrap(), true), // below 100.64.0.0/10
            ("utun9".into(), "100.128.0.0".parse().unwrap(), true),    // above 100.64.0.0/10
            ("utun10".into(), "0.0.0.0".parse().unwrap(), true),
            ("utun11".into(), "::".parse().unwrap(), true),
            ("lo0".into(), "127.0.0.1".parse().unwrap(), true),
            ("en0".into(), "192.168.1.42".parse().unwrap(), true),
        ];
        let kept = filter_tailscale_interfaces(input);
        let kept_pairs: Vec<(&str, String)> = kept
            .iter()
            .map(|c| (c.interface.as_str(), c.ip.to_string()))
            .collect();
        assert_eq!(
            kept_pairs,
            vec![
                ("Tailscale", "100.127.255.254".to_owned()),
                ("tailscale0", "100.64.0.1".to_owned()),
                ("Tailscale Tunnel", "100.90.1.2".to_owned()),
                ("Tailscale WireGuard", "100.90.1.3".to_owned()),
                ("utun4", "100.88.14.2".to_owned()),
                ("utun4", "fd7a:115c:a1e0::1234".to_owned()),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn tailscale_pending_cli_probe_aborts_on_sleep_parks_both_listeners_and_rebinds_on_wake()
    {
        let signal = Arc::new(liveness::Signal::default());
        let (wake_tx, wake_rx) = watch::channel(0u64);
        let sleep_gate = DirectSleepGate::new();
        let cancel = CancellationToken::new();

        let probe_sock = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe_sock.local_addr().unwrap().port();
        drop(probe_sock);

        let probe_started = Arc::new(tokio::sync::Notify::new());
        let probe_release = Arc::new(tokio::sync::Notify::new());
        let block_probe = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let probe_dropped = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        struct DropCounter(Arc<std::sync::atomic::AtomicUsize>);
        impl Drop for DropCounter {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let lan_p = Arc::new(move || {
            Ok(vec![InterfaceCandidate {
                interface: "en0".into(),
                ipv4: Ipv4Addr::LOCALHOST,
            }])
        });
        let ts_p = Arc::new(move || {
            Ok(vec![TailscaleCandidate {
                interface: "utun4".into(),
                ip: IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
                if_index: Some(4),
            }])
        });
        let started_c = probe_started.clone();
        let release_c = probe_release.clone();
        let block_c = block_probe.clone();
        let dropped_c = probe_dropped.clone();
        let cli_p: TailscaleCliProbeFn = Arc::new(move || {
            let started = started_c.clone();
            let release = release_c.clone();
            let should_block = block_c.load(Ordering::Relaxed);
            let dropped = dropped_c.clone();
            Box::pin(async move {
                if should_block {
                    let _guard = DropCounter(dropped);
                    started.notify_one();
                    release.notified().await;
                }
                TailscaleCliProbe::Running {
                    magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                    ips: vec![IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)],
                }
            })
        });

        let (handle, _accepted_rx) = spawn_with_providers(
            ListenerTarget {
                lan_enabled: true,
                tailscale_enabled: true,
                port,
            },
            signal.clone(),
            wake_rx,
            sleep_gate.clone(),
            cancel.clone(),
            lan_p,
            ts_p,
            cli_p,
        );
        let initial = handle.trigger_rebind().await;
        assert!(matches!(initial.lan, LanListenerStatus::Listening { .. }));
        assert!(matches!(
            initial.tailscale,
            TailscaleListenerStatus::Listening { .. }
        ));

        // Case 1: Sleep interrupts a pending CLI probe during a network rebind well inside
        // the 1200ms sleep budget, parking BOTH LAN and Tailscale and discarding stale probe.
        block_probe.store(true, Ordering::Relaxed);
        let mut status_rx = handle.subscribe_status();
        let _ = status_rx.borrow_and_update();
        signal.fire();
        tokio::time::advance(DIRECT_REBIND_DEBOUNCE).await;
        probe_started.notified().await;

        let sleep_start = Instant::now();
        let snap = signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            None,
            Some(Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        sleep_gate
            .wait_parked(snap.generation, snap.close_deadline())
            .await;
        assert!(
            sleep_start.elapsed() < Duration::from_millis(500),
            "sleep must park immediately without waiting on 1500ms CLI probe"
        );
        assert_eq!(handle.status().lan, LanListenerStatus::Off);
        assert_eq!(handle.status().tailscale, TailscaleListenerStatus::Off);
        assert_eq!(probe_dropped.load(Ordering::Relaxed), 1);
        // Releasing the stale notify after sleep must not rebind or publish stale Listening.
        probe_release.notify_waiters();
        tokio::task::yield_now().await;
        assert_eq!(handle.status().lan, LanListenerStatus::Off);
        assert_eq!(handle.status().tailscale, TailscaleListenerStatus::Off);

        // Wake rebinds both cleanly once probe is unblocked.
        block_probe.store(false, Ordering::Relaxed);
        let wake = signal.enter_wake();
        wake_tx.send_replace(wake.generation);
        status_rx
            .wait_for(|s| {
                matches!(s.lan, LanListenerStatus::Listening { .. })
                    && matches!(s.tailscale, TailscaleListenerStatus::Listening { .. })
            })
            .await
            .unwrap();

        // Case 2: Sleep interrupts a pending CLI probe during configure_scoped too!
        block_probe.store(true, Ordering::Relaxed);
        let h2 = handle.clone();
        let cfg_task = tokio::spawn(async move {
            h2.configure_scoped(
                ListenerTarget {
                    lan_enabled: true,
                    tailscale_enabled: true,
                    port,
                },
                ReconcileScope::Tailscale,
            )
            .await
        });
        probe_started.notified().await;
        let sleep_start2 = Instant::now();
        let snap2 = signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            None,
            Some(Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        sleep_gate
            .wait_parked(snap2.generation, snap2.close_deadline())
            .await;
        assert!(
            sleep_start2.elapsed() < Duration::from_millis(500),
            "configure_scoped sleep must park immediately without waiting on 1500ms CLI probe"
        );
        let cfg_reply = cfg_task.await.unwrap();
        assert_eq!(cfg_reply.lan, LanListenerStatus::Off);
        assert_eq!(cfg_reply.tailscale, TailscaleListenerStatus::Off);
        assert_eq!(handle.status().lan, LanListenerStatus::Off);
        assert_eq!(handle.status().tailscale, TailscaleListenerStatus::Off);

        // Case 3: Deferred wake release (unreleased wake parks first, then coordinator releases
        // wake later WITHOUT firing any network refresh) must rebind BOTH sockets.
        block_probe.store(false, Ordering::Relaxed);
        let wake2 = signal.enter_wake();
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(handle.status().lan, LanListenerStatus::Off);
        assert_eq!(handle.status().tailscale, TailscaleListenerStatus::Off);
        wake_tx.send_replace(wake2.generation);
        tokio::time::timeout(
            Duration::from_secs(2),
            status_rx.wait_for(|s| {
                matches!(s.lan, LanListenerStatus::Listening { .. })
                    && matches!(s.tailscale, TailscaleListenerStatus::Listening { .. })
            }),
        )
        .await
        .expect("deferred wake release without network refresh must rebind both listeners")
        .unwrap();

        // Case 4: Wake release arriving while park_for_sleep is still clearing bound sockets
        // (after reconcile_routes already saw released < generation) must NOT strand both
        // sockets Off — the unseen wake release must trigger an immediate rebind without refresh.
        let _ = status_rx.borrow_and_update();
        let _ = signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            None,
            Some(Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        let wake3 = signal.enter_wake();
        // Yield once so listener enters park_for_sleep (clearing bound sockets) while released < wake3.gen.
        tokio::task::yield_now().await;
        wake_tx.send_replace(wake3.generation);
        tokio::time::timeout(Duration::from_secs(2), async {
            status_rx.changed().await.unwrap();
            status_rx
                .wait_for(|s| {
                    matches!(s.lan, LanListenerStatus::Listening { .. })
                        && matches!(s.tailscale, TailscaleListenerStatus::Listening { .. })
                })
                .await
                .unwrap();
        })
        .await
        .expect("wake release racing park_for_sleep must publish a fresh Listening update");

        // Case 5: Newer sleep arriving concurrently with a wake release must NEVER be swallowed —
        // both sockets must park immediately and mark sleep_gate parked.
        let snap4 = signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            None,
            Some(Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        sleep_gate
            .wait_parked(snap4.generation, snap4.close_deadline())
            .await;
        let wake4 = signal.enter_wake();
        tokio::task::yield_now().await;
        wake_tx.send_replace(wake4.generation);
        let snap5 = signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            None,
            Some(Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        let sleep_start5 = Instant::now();
        sleep_gate
            .wait_parked(snap5.generation, snap5.close_deadline())
            .await;
        assert!(
            sleep_start5.elapsed() < Duration::from_millis(500),
            "newer sleep concurrent with wake release must park immediately"
        );
        assert_eq!(handle.status().lan, LanListenerStatus::Off);
        assert_eq!(handle.status().tailscale, TailscaleListenerStatus::Off);

        cancel.cancel();
    }

    #[test]
    fn tailscale_status_json_parses_running_magic_dns_and_non_running_states() {
        let running = br#"{
            "BackendState": "Running",
            "Self": {
                "DNSName": "Mac-Studio.tail1a2b.ts.net.",
                "TailscaleIPs": ["100.88.14.2", "fd7a:115c:a1e0::1", "192.168.1.5"]
            }
        }"#;
        assert_eq!(
            parse_tailscale_status_json(running),
            TailscaleCliProbe::Running {
                magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                ips: vec![
                    "100.88.14.2".parse().unwrap(),
                    "fd7a:115c:a1e0::1".parse().unwrap(),
                ],
            }
        );

        let no_dns =
            br#"{"BackendState":"Running","Self":{"DNSName":"","TailscaleIPs":["100.64.1.9"]}}"#;
        assert_eq!(
            parse_tailscale_status_json(no_dns),
            TailscaleCliProbe::Running {
                magic_dns: None,
                ips: vec!["100.64.1.9".parse().unwrap()],
            }
        );

        for state in [
            "Stopped",
            "NeedsLogin",
            "NoState",
            "Starting",
            "NeedsMachineAuth",
        ] {
            let payload = format!(r#"{{"BackendState":"{state}","Self":null}}"#);
            assert_eq!(
                parse_tailscale_status_json(payload.as_bytes()),
                TailscaleCliProbe::Disconnected,
                "state {state} must map to Disconnected"
            );
        }

        assert_eq!(
            parse_tailscale_status_json(b"{not json"),
            TailscaleCliProbe::Unavailable
        );
        assert_eq!(
            normalize_magic_dns("host.tail1a2b.ts.net."),
            Some("host.tail1a2b.ts.net".into())
        );
        assert_eq!(normalize_magic_dns("100.88.14.2"), None);
        assert_eq!(normalize_magic_dns("singlelabel"), None);
        assert_eq!(normalize_magic_dns("-bad.ts.net."), None);
    }

    #[tokio::test(start_paused = true)]
    async fn tailscale_states_fallback_and_lan_independence() {
        let signal = Arc::new(liveness::Signal::default());
        let (wake_tx, wake_rx) = watch::channel(0u64);
        let sleep_gate = DirectSleepGate::new();
        let cancel = CancellationToken::new();

        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let lan_ifaces = Arc::new(Mutex::new(vec![InterfaceCandidate {
            interface: "en0".into(),
            ipv4: Ipv4Addr::LOCALHOST,
        }]));
        let ts_ifaces = Arc::new(Mutex::new(Vec::<TailscaleCandidate>::new()));
        let cli_state = Arc::new(Mutex::new(TailscaleCliProbe::NotInstalled));
        let cli_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let lan_p = lan_ifaces.clone();
        let ts_p = ts_ifaces.clone();
        let cli_p = cli_state.clone();
        let cli_count = cli_calls.clone();

        let (handle, _accepted_rx) = spawn_with_providers(
            ListenerTarget {
                lan_enabled: true,
                tailscale_enabled: false,
                port,
            },
            signal.clone(),
            wake_rx,
            sleep_gate.clone(),
            cancel.clone(),
            Arc::new(move || Ok(lan_p.lock().unwrap().clone())),
            Arc::new(move || Ok(ts_p.lock().unwrap().clone())),
            Arc::new(move || {
                let cli_p = cli_p.clone();
                let cli_count = cli_count.clone();
                Box::pin(async move {
                    cli_count.fetch_add(1, Ordering::Relaxed);
                    cli_p.lock().unwrap().clone()
                })
            }),
        );

        let initial = handle.trigger_rebind().await;
        assert!(matches!(initial.lan, LanListenerStatus::Listening { .. }));
        assert_eq!(initial.tailscale, TailscaleListenerStatus::Off);
        assert_eq!(
            cli_calls.load(Ordering::Relaxed),
            0,
            "Tailscale Off must not run CLI probe"
        );

        // Enable Tailscale with no interfaces and CLI missing -> NotInstalled; LAN stays untouched.
        let s = handle
            .configure_scoped(
                ListenerTarget {
                    lan_enabled: true,
                    tailscale_enabled: true,
                    port,
                },
                ReconcileScope::Tailscale,
            )
            .await;
        assert!(matches!(s.lan, LanListenerStatus::Listening { .. }));
        assert_eq!(s.tailscale, TailscaleListenerStatus::NotInstalled);

        // CLI installed but stopped -> Disconnected.
        *cli_state.lock().unwrap() = TailscaleCliProbe::Disconnected;
        let s = handle
            .configure_scoped(
                ListenerTarget {
                    lan_enabled: true,
                    tailscale_enabled: true,
                    port,
                },
                ReconcileScope::Tailscale,
            )
            .await;
        assert_eq!(s.tailscale, TailscaleListenerStatus::Disconnected);

        // Disable LAN only; Tailscale stays Disconnected without extra CLI probe.
        let calls_before_lan = cli_calls.load(Ordering::Relaxed);
        let s = handle
            .configure_scoped(
                ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: true,
                    port,
                },
                ReconcileScope::Lan,
            )
            .await;
        assert_eq!(s.lan, LanListenerStatus::Off);
        assert_eq!(s.tailscale, TailscaleListenerStatus::Disconnected);
        assert_eq!(cli_calls.load(Ordering::Relaxed), calls_before_lan);

        // Graceful fallback: CLI NotInstalled, but tunnel interface is present -> Listening with magic_dns: None.
        *cli_state.lock().unwrap() = TailscaleCliProbe::NotInstalled;
        ts_ifaces.lock().unwrap().push(TailscaleCandidate {
            interface: "utun4".into(),
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            if_index: Some(4),
        });
        let s = handle
            .configure_scoped(
                ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: true,
                    port,
                },
                ReconcileScope::Tailscale,
            )
            .await;
        assert_eq!(
            s.tailscale,
            TailscaleListenerStatus::Listening {
                interface: "utun4".into(),
                magic_dns: None,
                ipv4: "127.0.0.1".into(),
                port,
            }
        );
        let endpoints = (handle.endpoint_provider())();
        assert_eq!(endpoints.0, None);
        assert_eq!(
            endpoints.1,
            Some(DirectEndpoint {
                address: "127.0.0.1".into(),
                port,
            })
        );

        // CLI Running with MagicDNS -> Listening surfaces MagicDNS and endpoint_provider prefers it over IP.
        *cli_state.lock().unwrap() = TailscaleCliProbe::Running {
            magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
            ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        };
        let s = handle.trigger_rebind().await;
        assert_eq!(
            s.tailscale,
            TailscaleListenerStatus::Listening {
                interface: "utun4".into(),
                magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                ipv4: "127.0.0.1".into(),
                port,
            }
        );
        let endpoints = (handle.endpoint_provider())();
        assert_eq!(
            endpoints.1,
            Some(DirectEndpoint {
                address: "mac-studio.tail1a2b.ts.net".into(),
                port,
            })
        );

        // Sleep clears Tailscale listener; wake restores Listening.
        let mut status_rx = handle.subscribe_status();
        let snap = signal.enter_sleep(liveness::SleepOrigin::WillSleep, None, None);
        sleep_gate
            .wait_parked(snap.generation, Instant::now() + Duration::from_secs(1))
            .await;
        assert_eq!(handle.status().tailscale, TailscaleListenerStatus::Off);

        let wake = signal.enter_wake();
        wake_tx.send_replace(wake.generation);
        status_rx
            .wait_for(|s| matches!(s.tailscale, TailscaleListenerStatus::Listening { .. }))
            .await
            .unwrap();

        // Pre-bound blocker guarantees PortConflict with zero TOCTOU race; debounced
        // network change recovers Tailscale after 500ms once the blocker is dropped.
        let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let conflict_port = blocker.local_addr().unwrap().port();
        let s = handle
            .configure_scoped(
                ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: true,
                    port: conflict_port,
                },
                ReconcileScope::Tailscale,
            )
            .await;
        assert!(matches!(
            s.tailscale,
            TailscaleListenerStatus::PortConflict { port, .. } if port == conflict_port
        ));
        drop(blocker);

        let _ = status_rx.borrow_and_update();
        signal.fire();
        tokio::time::advance(Duration::from_millis(400)).await;
        tokio::task::yield_now().await;
        assert!(matches!(
            handle.status().tailscale,
            TailscaleListenerStatus::PortConflict { .. }
        ));
        tokio::time::advance(Duration::from_millis(100)).await;
        status_rx.changed().await.unwrap();
        assert!(matches!(
            handle.status().tailscale,
            TailscaleListenerStatus::Listening { port, .. } if port == conflict_port
        ));

        // Provider error maps to TailscaleListenerStatus::Error.
        cancel.cancel();
    }

    #[tokio::test]
    async fn tailscale_provider_error_and_simultaneous_lan_tailscale_independence() {
        let signal = Arc::new(liveness::Signal::default());
        let (_wake_tx, wake_rx) = watch::channel(0u64);
        let sleep_gate = DirectSleepGate::new();
        let cancel = CancellationToken::new();

        // Reserve a port free on both 127.0.0.1 and ::1 (or test error status first).
        let (err_handle, _err_rx) = spawn_with_providers(
            ListenerTarget {
                lan_enabled: false,
                tailscale_enabled: true,
                port: 0,
            },
            signal.clone(),
            wake_rx.clone(),
            sleep_gate.clone(),
            cancel.clone(),
            Arc::new(|| Ok(Vec::new())),
            Arc::new(|| Err("interface enumeration failed".into())),
            Arc::new(|| Box::pin(async { TailscaleCliProbe::NotInstalled })),
        );
        let err_status = err_handle.trigger_rebind().await;
        assert_eq!(
            err_status.tailscale,
            TailscaleListenerStatus::Error {
                message: "interface enumeration failed".into(),
            }
        );

        // Pick a free port on 127.0.0.1 and check if ::1 can bind the same port.
        let mut chosen_port = None;
        for _ in 0..16 {
            let Ok(v4) = std::net::TcpListener::bind("127.0.0.1:0") else {
                continue;
            };
            let port = v4.local_addr().unwrap().port();
            if std::net::TcpListener::bind(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::LOCALHOST,
                port,
                0,
                0,
            )))
            .is_ok()
            {
                chosen_port = Some(port);
                break;
            }
        }
        let Some(port) = chosen_port else {
            cancel.cancel();
            return;
        };

        let (handle, mut accepted_rx) = spawn_with_providers(
            ListenerTarget {
                lan_enabled: true,
                tailscale_enabled: true,
                port,
            },
            signal.clone(),
            wake_rx,
            sleep_gate.clone(),
            cancel.clone(),
            Arc::new(|| {
                Ok(vec![InterfaceCandidate {
                    interface: "en0".into(),
                    ipv4: Ipv4Addr::LOCALHOST,
                }])
            }),
            Arc::new(|| {
                Ok(vec![TailscaleCandidate {
                    interface: "utun4".into(),
                    ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
                    if_index: Some(4),
                }])
            }),
            Arc::new(|| {
                Box::pin(async {
                    TailscaleCliProbe::Running {
                        magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                        ips: vec![IpAddr::V6(Ipv6Addr::LOCALHOST)],
                    }
                })
            }),
        );

        let status = handle.trigger_rebind().await;
        assert!(matches!(status.lan, LanListenerStatus::Listening { .. }));
        assert!(matches!(
            status.tailscale,
            TailscaleListenerStatus::Listening {
                magic_dns: Some(ref dns),
                ..
            } if dns == "mac-studio.tail1a2b.ts.net"
        ));

        let connect_ws = |addr: SocketAddr| async move {
            let host = match addr {
                SocketAddr::V4(v4) => v4.to_string(),
                SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
            };
            let req = tokio_tungstenite::tungstenite::http::Request::builder()
                .uri(format!("ws://{host}{CHANNEL_PATH}"))
                .header("Host", host)
                .header("Connection", "Upgrade")
                .header("Upgrade", "websocket")
                .header("Sec-WebSocket-Version", "13")
                .header(
                    "Sec-WebSocket-Key",
                    tokio_tungstenite::tungstenite::handshake::client::generate_key(),
                )
                .body(())
                .unwrap();
            let tcp = TcpStream::connect(addr).await.unwrap();
            tokio_tungstenite::client_async(req, tcp).await.unwrap().0
        };

        let lan_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
        let ts_addr = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, port, 0, 0));

        // Both LAN and Tailscale accept connections on the shared port with distinct RouteKind tags.
        let _c_lan = connect_ws(lan_addr).await;
        let accepted_lan = accepted_rx.recv().await.unwrap();
        assert_eq!(accepted_lan.route, RouteKind::Lan);
        drop(accepted_lan);

        let _c_ts = connect_ws(ts_addr).await;
        let accepted_ts = accepted_rx.recv().await.unwrap();
        assert_eq!(accepted_ts.route, RouteKind::Tailscale);
        drop(accepted_ts);

        // Turning Tailscale off closes Tailscale while LAN remains bound and accepting.
        let s = handle
            .configure_scoped(
                ListenerTarget {
                    lan_enabled: true,
                    tailscale_enabled: false,
                    port,
                },
                ReconcileScope::Tailscale,
            )
            .await;
        assert!(matches!(s.lan, LanListenerStatus::Listening { .. }));
        assert_eq!(s.tailscale, TailscaleListenerStatus::Off);
        assert!(TcpStream::connect(ts_addr).await.is_err());
        let _c_lan2 = connect_ws(lan_addr).await;
        let accepted_lan2 = accepted_rx.recv().await.unwrap();
        assert_eq!(accepted_lan2.route, RouteKind::Lan);
        drop(accepted_lan2);

        // Turning Tailscale back on and LAN off closes LAN while Tailscale remains bound and accepting.
        let _ = handle
            .configure_scoped(
                ListenerTarget {
                    lan_enabled: true,
                    tailscale_enabled: true,
                    port,
                },
                ReconcileScope::Tailscale,
            )
            .await;
        let s = handle
            .configure_scoped(
                ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: true,
                    port,
                },
                ReconcileScope::Lan,
            )
            .await;
        assert_eq!(s.lan, LanListenerStatus::Off);
        assert!(matches!(
            s.tailscale,
            TailscaleListenerStatus::Listening { .. }
        ));
        assert!(TcpStream::connect(lan_addr).await.is_err());
        let _c_ts2 = connect_ws(ts_addr).await;
        let accepted_ts2 = accepted_rx.recv().await.unwrap();
        assert_eq!(accepted_ts2.route, RouteKind::Tailscale);
        drop(accepted_ts2);

        cancel.cancel();
    }

    #[tokio::test]
    async fn detached_upgrade_retires_when_binding_stops_or_rebinds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limiter = Arc::new(IpLimiter::default());
        let (accepted_tx, mut accepted_rx) = mpsc::channel::<AcceptedDirect>(4);
        let binding_cancel = CancellationToken::new();
        let accept_task = spawn_accept_loop(
            listener,
            RouteKind::Lan,
            None,
            None,
            false,
            None,
            1,
            limiter.clone(),
            accepted_tx,
            binding_cancel.clone(),
        );

        // Open a raw TCP socket and hold the HTTP upgrade before sending headers.
        let mut client = TcpStream::connect(addr).await.unwrap();
        // Wait until the accept loop has acquired a handshake slot for 127.0.0.1.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let count = limiter
                    .counts
                    .lock()
                    .unwrap()
                    .get(&IpAddr::V4(Ipv4Addr::LOCALHOST))
                    .map(|c| c.handshaking)
                    .unwrap_or(0);
                if count == 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("accept loop should acquire handshake slot");

        // Stop/retire the binding while the detached upgrade task is in flight.
        let bound = BoundSocket {
            interface: "en0".into(),
            if_index: None,
            port: addr.port(),
            tunnel_verified: false,
            os_tunnel_eligible: None,
            cancel: binding_cancel,
            task: accept_task,
        };
        bound.stop().await;

        // Now send a valid WebSocket upgrade on the old socket; it must be retired and never admitted.
        let req = format!(
            "GET {CHANNEL_PATH} HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {}\r\n\r\n",
            tokio_tungstenite::tungstenite::handshake::client::generate_key()
        );
        let _ = client.write_all(req.as_bytes()).await;

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let count = limiter
                    .counts
                    .lock()
                    .unwrap()
                    .get(&IpAddr::V4(Ipv4Addr::LOCALHOST))
                    .map(|c| c.open + c.handshaking)
                    .unwrap_or(0);
                if count == 0 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("retired upgrade must release per-IP guards");
        assert!(
            accepted_rx.try_recv().is_err(),
            "retired binding must never deliver an upgraded socket"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn full_handoff_queue_bounds_queued_time_by_handshake_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limiter = Arc::new(IpLimiter::default());
        let (accepted_tx, mut accepted_rx) = mpsc::channel::<AcceptedDirect>(1);
        let binding_cancel = CancellationToken::new();
        let accept_task = spawn_accept_loop(
            listener,
            RouteKind::Lan,
            None,
            None,
            false,
            None,
            1,
            limiter.clone(),
            accepted_tx,
            binding_cancel.clone(),
        );

        let connect_ws = || async move {
            let req = tokio_tungstenite::tungstenite::http::Request::builder()
                .uri(format!("ws://{addr}{CHANNEL_PATH}"))
                .header("Host", addr.to_string())
                .header("Connection", "Upgrade")
                .header("Upgrade", "websocket")
                .header("Sec-WebSocket-Version", "13")
                .header(
                    "Sec-WebSocket-Key",
                    tokio_tungstenite::tungstenite::handshake::client::generate_key(),
                )
                .body(())
                .unwrap();
            let tcp = TcpStream::connect(addr).await.unwrap();
            tokio_tungstenite::client_async(req, tcp).await.unwrap().0
        };

        // Fill the single queue slot and leave it undrained.
        let _c1 = connect_ws().await;
        // Connect a second peer that completes WS upgrade and blocks on full `accepted_tx`.
        let _c2 = connect_ws().await;
        for _ in 0..50 {
            let open = limiter
                .counts
                .lock()
                .unwrap()
                .get(&IpAddr::V4(Ipv4Addr::LOCALHOST))
                .map(|c| c.open)
                .unwrap_or(0);
            if open == 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            limiter
                .counts
                .lock()
                .unwrap()
                .get(&IpAddr::V4(Ipv4Addr::LOCALHOST))
                .map(|c| c.open),
            Some(2)
        );

        // Advance past DIRECT_HANDSHAKE_TIMEOUT: the blocked 2nd handoff must time out and release its slot.
        tokio::time::advance(DIRECT_HANDSHAKE_TIMEOUT + Duration::from_millis(10)).await;
        for _ in 0..50 {
            let open = limiter
                .counts
                .lock()
                .unwrap()
                .get(&IpAddr::V4(Ipv4Addr::LOCALHOST))
                .map(|c| c.open)
                .unwrap_or(0);
            if open == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            limiter
                .counts
                .lock()
                .unwrap()
                .get(&IpAddr::V4(Ipv4Addr::LOCALHOST))
                .map(|c| c.open),
            Some(1),
            "blocked handoff past handshake deadline must drop and release its per-IP permit"
        );

        // First queued item is now also past its deadline; draining it leaves the queue empty.
        let first = accepted_rx.try_recv().unwrap();
        assert!(Instant::now() >= first.deadline);
        drop(first);
        assert!(accepted_rx.try_recv().is_err());

        binding_cancel.cancel();
        accept_task.abort();
    }

    #[tokio::test]
    async fn tailscale_same_ip_interface_or_index_change_rebinds_cancels_old_gen_and_tracks_readiness(
    ) {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let signal = Arc::new(liveness::Signal::default());
        let (_wake_tx, wake_rx) = watch::channel(0u64);
        let sleep_gate = DirectSleepGate::new();
        let cancel = CancellationToken::new();

        let candidates = Arc::new(Mutex::new(vec![TailscaleCandidate {
            interface: "utun4".into(),
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            if_index: Some(4),
        }]));
        let verified_flag = Arc::new(AtomicBool::new(true));
        let bind_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let cand_c = candidates.clone();
        let ver_c = verified_flag.clone();
        let binds_c = bind_count.clone();
        let (handle, mut accepted_rx) = spawn_with_providers_and_binder(
            ListenerTarget {
                lan_enabled: false,
                tailscale_enabled: true,
                port,
            },
            signal.clone(),
            wake_rx,
            sleep_gate,
            cancel.clone(),
            Arc::new(|| Ok(Vec::new())),
            Arc::new(move || Ok(cand_c.lock().unwrap().clone())),
            Arc::new(|| {
                Box::pin(async {
                    TailscaleCliProbe::Running {
                        magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                        ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                    }
                })
            }),
            Arc::new(move |addr, _iface| {
                binds_c.fetch_add(1, Ordering::SeqCst);
                let listener = bind_tcp_listener(addr)?;
                Ok((listener, ver_c.load(Ordering::Acquire)))
            }),
            None,
            None,
        );

        let mut status_rx = handle.subscribe_status();
        let s1 = tokio::time::timeout(
            Duration::from_secs(2),
            status_rx
                .wait_for(|s| matches!(s.tailscale, TailscaleListenerStatus::Listening { .. })),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        assert!(s1.tailscale_tunnel_verified);
        assert_eq!(bind_count.load(Ordering::SeqCst), 1);

        let connect_ws = |addr: SocketAddr| async move {
            let req = tokio_tungstenite::tungstenite::http::Request::builder()
                .uri(format!("ws://{addr}{CHANNEL_PATH}"))
                .header("Host", addr.to_string())
                .header("Connection", "Upgrade")
                .header("Upgrade", "websocket")
                .header("Sec-WebSocket-Version", "13")
                .header(
                    "Sec-WebSocket-Key",
                    tokio_tungstenite::tungstenite::handshake::client::generate_key(),
                )
                .body(())
                .unwrap();
            let tcp = TcpStream::connect(addr).await.unwrap();
            tokio_tungstenite::client_async(req, tcp).await.unwrap().0
        };

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        let c1 = connect_ws(addr).await;
        let accepted1 = accepted_rx.recv().await.unwrap();
        assert_eq!(
            accepted1.socket_meta.tunnel_interface.as_deref(),
            Some("utun4")
        );
        let gen1 = accepted1.socket_meta.binding_generation;
        let cancel1 = accepted1.binding_cancel.clone();
        assert!(!cancel1.is_cancelled());
        drop((c1, accepted1));

        // 1. Replace utun4 -> utun5 retaining the EXACT same IP and port.
        *candidates.lock().unwrap() = vec![TailscaleCandidate {
            interface: "utun5".into(),
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            if_index: Some(5),
        }];
        let s2 = handle.trigger_rebind().await;
        assert!(
            cancel1.is_cancelled(),
            "old binding_cancel must be cancelled on same-IP interface replacement"
        );
        assert_eq!(bind_count.load(Ordering::SeqCst), 2);
        assert!(s2.tailscale_tunnel_verified);
        assert!(matches!(
            s2.tailscale,
            TailscaleListenerStatus::Listening { ref interface, .. } if interface == "utun5"
        ));

        let c2 = connect_ws(addr).await;
        let accepted2 = accepted_rx.recv().await.unwrap();
        assert_eq!(
            accepted2.socket_meta.tunnel_interface.as_deref(),
            Some("utun5")
        );
        let gen2 = accepted2.socket_meta.binding_generation;
        let cancel2 = accepted2.binding_cancel.clone();
        assert!(gen2 > gen1);
        assert!(!cancel2.is_cancelled());
        drop((c2, accepted2));

        // 2. Same interface name "utun5" recreated with a new if_index (5 -> 11) and fallback
        //    to conventional unverified bind (verified_flag = false): must rebind, cancel gen2,
        //    and distinguish conventional fallback readiness from verified tunnel readiness.
        verified_flag.store(false, Ordering::Release);
        *candidates.lock().unwrap() = vec![TailscaleCandidate {
            interface: "utun5".into(),
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            if_index: Some(11),
        }];
        let s3 = handle.trigger_rebind().await;
        assert!(
            cancel2.is_cancelled(),
            "old binding_cancel must be cancelled when if_index changes with same name/IP"
        );
        assert_eq!(bind_count.load(Ordering::SeqCst), 3);
        assert!(matches!(
            s3.tailscale,
            TailscaleListenerStatus::Listening { ref interface, .. } if interface == "utun5"
        ));
        assert!(
            !s3.tailscale_tunnel_verified,
            "conventional fallback listener must report tailscale_tunnel_verified = false"
        );

        let _c3 = connect_ws(addr).await;
        let accepted3 = accepted_rx.recv().await.unwrap();
        assert!(accepted3.socket_meta.binding_generation > gen2);
        assert!(!accepted3.socket_meta.tunnel_verified);

        cancel.cancel();
    }

    #[tokio::test]
    async fn tailscale_mixed_family_refresh_and_conventional_listener_never_promoted() {
        let pick_dual_port = || -> Option<u16> {
            for _ in 0..16 {
                let probe_v4 = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
                let port = probe_v4.local_addr().ok()?.port();
                let probe_v6 = std::net::TcpListener::bind(SocketAddr::new(
                    IpAddr::V6(Ipv6Addr::LOCALHOST),
                    port,
                ));
                if probe_v6.is_ok() {
                    drop(probe_v6);
                    drop(probe_v4);
                    return Some(port);
                }
            }
            None
        };
        if pick_dual_port().is_none() {
            return;
        }

        let connect_ws = |addr: SocketAddr| async move {
            let host = match addr {
                SocketAddr::V4(v4) => format!("{}:{}", v4.ip(), v4.port()),
                SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
            };
            let req = tokio_tungstenite::tungstenite::http::Request::builder()
                .uri(format!("ws://{host}{CHANNEL_PATH}"))
                .header("Host", host)
                .header("Connection", "Upgrade")
                .header("Upgrade", "websocket")
                .header("Sec-WebSocket-Version", "13")
                .header(
                    "Sec-WebSocket-Key",
                    tokio_tungstenite::tungstenite::handshake::client::generate_key(),
                )
                .body(())
                .unwrap();
            let tcp = TcpStream::connect(addr).await.unwrap();
            tokio_tungstenite::client_async(req, tcp).await.unwrap().0
        };

        let v4_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let v6_ip = IpAddr::V6(Ipv6Addr::LOCALHOST);

        // 1. Mixed-family bound listeners in BOTH orders (`[v4 unverified, v6 verified]` and
        //    `[v4 verified, v6 unverified]`) keep both listeners serving ordinary traffic while
        //    reporting `tailscale_tunnel_verified = false`, yet preserve each socket's own
        //    per-connection `tunnel_verified` proof (never promoting a conventional listener,
        //    and keeping verified-socket explicit node learning independent of host-wide status).
        for (v4_ok, v6_ok) in [(false, true), (true, false)] {
            let port = pick_dual_port().expect("free dual-stack loopback port");
            let signal = Arc::new(liveness::Signal::default());
            let (_wake_tx, wake_rx) = watch::channel(0u64);
            let sleep_gate = DirectSleepGate::new();
            let cancel = CancellationToken::new();
            let v4_flag = Arc::new(AtomicBool::new(v4_ok));
            let v6_flag = Arc::new(AtomicBool::new(v6_ok));
            let bind_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

            let v4_b = v4_flag.clone();
            let v6_b = v6_flag.clone();
            let v4_c = v4_flag.clone();
            let v6_c = v6_flag.clone();
            let binds_c = bind_count.clone();
            let (handle, mut accepted_rx) = spawn_with_providers_and_binder(
                ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: true,
                    port,
                },
                signal,
                wake_rx,
                sleep_gate,
                cancel.clone(),
                Arc::new(|| Ok(Vec::new())),
                Arc::new(move || {
                    Ok(vec![
                        TailscaleCandidate {
                            interface: "utun4".into(),
                            ip: v4_ip,
                            if_index: Some(4),
                        },
                        TailscaleCandidate {
                            interface: "utun4".into(),
                            ip: v6_ip,
                            if_index: Some(4),
                        },
                    ])
                }),
                Arc::new(move || {
                    Box::pin(async move {
                        TailscaleCliProbe::Running {
                            magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                            ips: vec![v4_ip, v6_ip],
                        }
                    })
                }),
                Arc::new(move |addr, _iface| {
                    binds_c.fetch_add(1, Ordering::SeqCst);
                    let listener = bind_tcp_listener(addr)?;
                    let ok = if addr.is_ipv6() {
                        v6_b.load(Ordering::Acquire)
                    } else {
                        v4_b.load(Ordering::Acquire)
                    };
                    Ok((listener, ok))
                }),
                Some(Arc::new(move |ip, _iface| {
                    if ip.is_ipv6() {
                        v6_c.load(Ordering::Acquire)
                    } else {
                        v4_c.load(Ordering::Acquire)
                    }
                })),
                Some((
                    IpAddr::V4(Ipv4Addr::new(100, 64, 0, 10)),
                    IpAddr::V4(Ipv4Addr::new(100, 64, 0, 20)),
                )),
            );

            let mut status_rx = handle.subscribe_status();
            let s1 = tokio::time::timeout(
                Duration::from_secs(2),
                status_rx
                    .wait_for(|s| matches!(s.tailscale, TailscaleListenerStatus::Listening { .. })),
            )
            .await
            .unwrap()
            .unwrap()
            .clone();
            assert!(!s1.tailscale_tunnel_verified);
            assert!(!handle.tailscale_tunnel_verified());
            assert_eq!(bind_count.load(Ordering::SeqCst), 2);

            for (dial_ip, expected_socket_verified) in [(v4_ip, v4_ok), (v6_ip, v6_ok)] {
                let _ws = connect_ws(SocketAddr::new(dial_ip, port)).await;
                let accepted = accepted_rx.recv().await.unwrap();
                assert_eq!(
                    accepted.socket_meta.tunnel_verified, expected_socket_verified,
                    "per-connection socket proof on {dial_ip} must stay independent of host-wide all_verified"
                );
            }

            // Unchanged refresh must NOT churn bound sockets.
            let _ = handle.trigger_rebind().await;
            assert_eq!(bind_count.load(Ordering::SeqCst), 2);

            // Refresh when the blocked family becomes verified at the SAME IP/interface/if_index
            // must cleanly rebind both sockets with verified tunnel binding and bump generation!
            v4_flag.store(true, Ordering::Release);
            v6_flag.store(true, Ordering::Release);
            let s2 = handle.trigger_rebind().await;
            assert!(s2.tailscale_tunnel_verified);
            assert!(s2.tailscale_binding_generation > s1.tailscale_binding_generation);
            assert_eq!(bind_count.load(Ordering::SeqCst), 4);

            let _ws_v4 = connect_ws(SocketAddr::new(v4_ip, port)).await;
            let acc_v4 = accepted_rx.recv().await.unwrap();
            assert!(acc_v4.socket_meta.tunnel_verified);
            let prev_cancel = acc_v4.binding_cancel.clone();

            // Refresh when forwarding turns back ON for one family at the SAME IP/interface/if_index
            // must cancel old generation, rebind, and drop `tailscale_tunnel_verified` to false!
            v4_flag.store(v4_ok, Ordering::Release);
            v6_flag.store(v6_ok, Ordering::Release);
            let s3 = handle.trigger_rebind().await;
            assert!(prev_cancel.is_cancelled());
            assert!(!s3.tailscale_tunnel_verified);
            assert!(s3.tailscale_binding_generation > s2.tailscale_binding_generation);
            assert_eq!(bind_count.load(Ordering::SeqCst), 6);

            cancel.cancel();
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                status_rx.wait_for(|s| s.tailscale == TailscaleListenerStatus::Off),
            )
            .await;
        }

        // 2. When OS eligibility check passes (`ts_can_verify = true`) but socket enforcement
        //    falls back to conventional (`ts_binder` returns `false`), unchanged refreshes must
        //    keep `bind_count` and `tailscale_binding_generation` stable (no churn cancelling
        //    ordinary handshakes) and NEVER promote the conventional listener to verified!
        {
            let port = pick_dual_port().expect("free dual-stack loopback port");
            let signal = Arc::new(liveness::Signal::default());
            let (_wake_tx, wake_rx) = watch::channel(0u64);
            let sleep_gate = DirectSleepGate::new();
            let cancel = CancellationToken::new();
            let bind_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let binds_c = bind_count.clone();
            let (handle, mut accepted_rx) = spawn_with_providers_and_binder(
                ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: true,
                    port,
                },
                signal,
                wake_rx,
                sleep_gate,
                cancel.clone(),
                Arc::new(|| Ok(Vec::new())),
                Arc::new(move || {
                    Ok(vec![TailscaleCandidate {
                        interface: "utun4".into(),
                        ip: v4_ip,
                        if_index: Some(4),
                    }])
                }),
                Arc::new(move || {
                    Box::pin(async move {
                        TailscaleCliProbe::Running {
                            magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                            ips: vec![v4_ip],
                        }
                    })
                }),
                Arc::new(move |addr, _iface| {
                    binds_c.fetch_add(1, Ordering::SeqCst);
                    let listener = bind_tcp_listener(addr)?;
                    Ok((listener, false))
                }),
                Some(Arc::new(|_ip, _iface| true)),
                Some((
                    IpAddr::V4(Ipv4Addr::new(100, 64, 0, 10)),
                    IpAddr::V4(Ipv4Addr::new(100, 64, 0, 20)),
                )),
            );

            let mut status_rx = handle.subscribe_status();
            let s1 = tokio::time::timeout(
                Duration::from_secs(2),
                status_rx
                    .wait_for(|s| matches!(s.tailscale, TailscaleListenerStatus::Listening { .. })),
            )
            .await
            .unwrap()
            .unwrap()
            .clone();
            assert!(!s1.tailscale_tunnel_verified);
            assert_eq!(bind_count.load(Ordering::SeqCst), 1);

            let s2 = handle.trigger_rebind().await;
            assert!(!s2.tailscale_tunnel_verified);
            assert_eq!(
                s2.tailscale_binding_generation,
                s1.tailscale_binding_generation
            );
            assert_eq!(
                bind_count.load(Ordering::SeqCst),
                1,
                "conventional fallback with check=true/binder=false must not churn on unchanged refresh"
            );

            let _ws = connect_ws(SocketAddr::new(v4_ip, port)).await;
            let accepted = accepted_rx.recv().await.unwrap();
            assert!(!accepted.socket_meta.tunnel_verified);

            cancel.cancel();
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                status_rx.wait_for(|s| s.tailscale == TailscaleListenerStatus::Off),
            )
            .await;
        }

        // 3. Adding a second conventional family after binding verified IPv4:
        //    (a) a genuine candidate addition rebinds all sockets together at a new generation;
        //    (b) if the added IPv6 fails with persistent AddrInUse, unchanged refreshes retry ONLY
        //        the missing IPv6 bind without cancelling healthy IPv4 handshakes or bumping
        //        `tailscale_binding_generation`;
        //    (c) once IPv6 succeeds binding on a later unchanged refresh, it joins at the SAME
        //        generation without disturbing the working IPv4 listener, keeping per-socket proof
        //        independent (`v4 verified`, `v6 unverified`) and `tailscale_tunnel_verified = false`.
        {
            let port = pick_dual_port().expect("free dual-stack loopback port");
            let signal = Arc::new(liveness::Signal::default());
            let (_wake_tx, wake_rx) = watch::channel(0u64);
            let sleep_gate = DirectSleepGate::new();
            let cancel = CancellationToken::new();
            let candidates = Arc::new(Mutex::new(vec![TailscaleCandidate {
                interface: "utun4".into(),
                ip: v4_ip,
                if_index: Some(4),
            }]));
            let fail_v6_addr_in_use = Arc::new(AtomicBool::new(true));
            let v4_binds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let v6_binds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let cands_p = candidates.clone();
            let cands_cli = candidates.clone();
            let fail_v6_c = fail_v6_addr_in_use.clone();
            let v4_binds_c = v4_binds.clone();
            let v6_binds_c = v6_binds.clone();
            let (handle, mut accepted_rx) = spawn_with_providers_and_binder(
                ListenerTarget {
                    lan_enabled: false,
                    tailscale_enabled: true,
                    port,
                },
                signal,
                wake_rx,
                sleep_gate,
                cancel.clone(),
                Arc::new(|| Ok(Vec::new())),
                Arc::new(move || Ok(cands_p.lock().unwrap().clone())),
                Arc::new(move || {
                    let ips: Vec<IpAddr> = cands_cli.lock().unwrap().iter().map(|c| c.ip).collect();
                    Box::pin(async move {
                        TailscaleCliProbe::Running {
                            magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                            ips,
                        }
                    })
                }),
                Arc::new(move |addr, _iface| {
                    if addr.is_ipv6() {
                        v6_binds_c.fetch_add(1, Ordering::SeqCst);
                        if fail_v6_c.load(Ordering::Acquire) {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::AddrInUse,
                                "simulated persistent IPv6 port conflict",
                            ));
                        }
                    } else {
                        v4_binds_c.fetch_add(1, Ordering::SeqCst);
                    }
                    let listener = bind_tcp_listener(addr)?;
                    Ok((listener, !addr.is_ipv6()))
                }),
                Some(Arc::new(|ip, _iface| !ip.is_ipv6())),
                Some((
                    IpAddr::V4(Ipv4Addr::new(100, 64, 0, 10)),
                    IpAddr::V4(Ipv4Addr::new(100, 64, 0, 20)),
                )),
            );

            let mut status_rx = handle.subscribe_status();
            let s1 = tokio::time::timeout(
                Duration::from_secs(2),
                status_rx
                    .wait_for(|s| matches!(s.tailscale, TailscaleListenerStatus::Listening { .. })),
            )
            .await
            .unwrap()
            .unwrap()
            .clone();
            assert!(s1.tailscale_tunnel_verified);
            assert_eq!(v4_binds.load(Ordering::SeqCst), 1);
            assert_eq!(v6_binds.load(Ordering::SeqCst), 0);

            // (a) Add conventional IPv6 candidate alongside verified IPv4 while IPv6 hits AddrInUse.
            candidates.lock().unwrap().push(TailscaleCandidate {
                interface: "utun4".into(),
                ip: v6_ip,
                if_index: Some(4),
            });
            let s2 = handle.trigger_rebind().await;
            assert!(!s2.tailscale_tunnel_verified);
            assert!(s2.tailscale_binding_generation > s1.tailscale_binding_generation);
            assert_eq!(v4_binds.load(Ordering::SeqCst), 2);
            assert_eq!(v6_binds.load(Ordering::SeqCst), 1);

            let _ws_v4 = connect_ws(SocketAddr::new(v4_ip, port)).await;
            let acc_v4 = accepted_rx.recv().await.unwrap();
            assert_eq!(
                acc_v4.socket_meta.binding_generation,
                s2.tailscale_binding_generation
            );
            assert!(acc_v4.socket_meta.tunnel_verified);
            assert_eq!(acc_v4.socket_meta.tunnel_if_index, Some(4));
            let v4_cancel = acc_v4.binding_cancel.clone();

            // (b) Unchanged refresh with persistent IPv6 AddrInUse must retry ONLY IPv6 and keep
            //     the working IPv4 listener's cancellation token and generation intact!
            let s3 = handle.trigger_rebind().await;
            assert!(!v4_cancel.is_cancelled());
            assert!(!s3.tailscale_tunnel_verified);
            assert_eq!(
                s3.tailscale_binding_generation,
                s2.tailscale_binding_generation
            );
            assert_eq!(v4_binds.load(Ordering::SeqCst), 2);
            assert_eq!(v6_binds.load(Ordering::SeqCst), 2);

            // (c) Once IPv6 frees up on the next unchanged refresh, IPv6 binds at the SAME
            //     generation without cancelling the working IPv4 listener!
            fail_v6_addr_in_use.store(false, Ordering::Release);
            let s4 = handle.trigger_rebind().await;
            assert!(!v4_cancel.is_cancelled());
            assert!(!s4.tailscale_tunnel_verified);
            assert_eq!(
                s4.tailscale_binding_generation,
                s2.tailscale_binding_generation
            );
            assert_eq!(v4_binds.load(Ordering::SeqCst), 2);
            assert_eq!(v6_binds.load(Ordering::SeqCst), 3);

            // Both IPv4 (verified) and newly added IPv6 (unverified) carry s2's generation.
            let _ws_v4_after = connect_ws(SocketAddr::new(v4_ip, port)).await;
            let acc_v4_after = accepted_rx.recv().await.unwrap();
            assert_eq!(
                acc_v4_after.socket_meta.binding_generation,
                s2.tailscale_binding_generation
            );
            assert!(acc_v4_after.socket_meta.tunnel_verified);
            assert_eq!(acc_v4_after.socket_meta.tunnel_if_index, Some(4));

            let _ws_v6_after = connect_ws(SocketAddr::new(v6_ip, port)).await;
            let acc_v6_after = accepted_rx.recv().await.unwrap();
            assert_eq!(
                acc_v6_after.socket_meta.binding_generation,
                s2.tailscale_binding_generation
            );
            assert!(!acc_v6_after.socket_meta.tunnel_verified);
            assert_eq!(acc_v6_after.socket_meta.tunnel_if_index, None);

            cancel.cancel();
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                status_rx.wait_for(|s| s.tailscale == TailscaleListenerStatus::Off),
            )
            .await;
        }
    }
}
