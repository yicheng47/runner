use super::liveness;
use futures_util::{SinkExt, StreamExt};
use runner_core::remote::{DirectEndpoint, LanListenerStatus, RouteKind};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    pin::Pin,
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

pub(super) struct AcceptedDirect {
    pub stream: DirectWebSocket,
    pub route: RouteKind,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ListenerTarget {
    pub lan_enabled: bool,
    pub port: u16,
}

enum ControlMsg {
    Configure {
        target: ListenerTarget,
        reply: oneshot::Sender<LanListenerStatus>,
    },
    #[cfg(test)]
    TriggerRebind {
        reply: oneshot::Sender<LanListenerStatus>,
    },
}

#[derive(Clone)]
pub(super) struct DirectListenerHandle {
    control_tx: mpsc::Sender<ControlMsg>,
    status_rx: watch::Receiver<LanListenerStatus>,
}

impl DirectListenerHandle {
    pub(super) fn status(&self) -> LanListenerStatus {
        self.status_rx.borrow().clone()
    }

    pub(super) fn subscribe_status(&self) -> watch::Receiver<LanListenerStatus> {
        self.status_rx.clone()
    }

    pub(super) fn endpoint_provider(&self) -> super::channels::DirectEndpointProvider {
        let rx = self.status_rx.clone();
        Arc::new(move || {
            let lan = match rx.borrow().clone() {
                LanListenerStatus::Listening { ipv4, port, .. } => Some(DirectEndpoint {
                    address: ipv4,
                    port,
                }),
                _ => None,
            };
            (lan, None)
        })
    }

    pub(super) async fn configure(&self, target: ListenerTarget) -> LanListenerStatus {
        let (reply, rx) = oneshot::channel();
        if self
            .control_tx
            .send(ControlMsg::Configure { target, reply })
            .await
            .is_err()
        {
            return self.status();
        }
        rx.await.unwrap_or_else(|_| self.status())
    }

    #[cfg(test)]
    pub(super) async fn trigger_rebind(&self) -> LanListenerStatus {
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

type InterfaceProvider = Arc<dyn Fn() -> Result<Vec<InterfaceCandidate>, String> + Send + Sync>;

struct BoundSocket {
    interface: String,
    port: u16,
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

async fn clear_bound(bound: &mut BTreeMap<Ipv4Addr, BoundSocket>) {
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
    spawn_with_provider(
        initial,
        signal,
        wake_released_rx,
        sleep_gate,
        cancel,
        Arc::new(enumerate_lan_interfaces),
    )
}

pub(super) fn spawn_with_provider(
    initial: ListenerTarget,
    signal: Arc<liveness::Signal>,
    mut wake_released_rx: watch::Receiver<u64>,
    sleep_gate: Arc<DirectSleepGate>,
    cancel: CancellationToken,
    provider: InterfaceProvider,
) -> (DirectListenerHandle, mpsc::Receiver<AcceptedDirect>) {
    let (control_tx, mut control_rx) = mpsc::channel::<ControlMsg>(16);
    let (accepted_tx, accepted_rx) = mpsc::channel::<AcceptedDirect>(32);
    let (status_tx, status_rx) = watch::channel(LanListenerStatus::Off);
    let limiter = Arc::new(IpLimiter::default());

    tokio::spawn(async move {
        let mut power_rx = signal.subscribe_power();
        let mut net_rx = signal.subscribe_network();
        let mut target = initial;
        let mut bound: BTreeMap<Ipv4Addr, BoundSocket> = BTreeMap::new();
        let mut rebind_burst_start: Option<Instant> = None;
        let mut rebind_at: Option<Instant> = None;

        async fn reconcile(
            target: &ListenerTarget,
            sleeping: bool,
            bound: &mut BTreeMap<Ipv4Addr, BoundSocket>,
            provider: &InterfaceProvider,
            limiter: &Arc<IpLimiter>,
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
                        let task = spawn_accept_loop(
                            listener,
                            RouteKind::Lan,
                            limiter.clone(),
                            accepted_tx.clone(),
                            binding_cancel.clone(),
                        );
                        bound.insert(
                            candidate.ipv4,
                            BoundSocket {
                                interface: candidate.interface.clone(),
                                port: target.port,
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

        let initial_power = *power_rx.borrow_and_update();
        let initial_sleeping = initial_power.sleeping
            || *wake_released_rx.borrow_and_update() < initial_power.generation;
        if initial_power.sleeping {
            sleep_gate.mark_parked(initial_power.generation);
        }
        let initial_status = reconcile(
            &target,
            initial_sleeping,
            &mut bound,
            &provider,
            &limiter,
            &accepted_tx,
        )
        .await;
        status_tx.send_replace(initial_status);

        loop {
            let power = *power_rx.borrow();
            let waiting_wake_release =
                !power.sleeping && *wake_released_rx.borrow() < power.generation;
            let rebind_sleep = async {
                match rebind_at {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };

            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    clear_bound(&mut bound).await;
                    status_tx.send_replace(LanListenerStatus::Off);
                    break;
                }
                changed = power_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let snap = *power_rx.borrow_and_update();
                    if snap.sleeping {
                        rebind_burst_start = None;
                        rebind_at = None;
                        clear_bound(&mut bound).await;
                        if target.lan_enabled {
                            status_tx.send_replace(LanListenerStatus::Off);
                        }
                        sleep_gate.mark_parked(snap.generation);
                    } else if *wake_released_rx.borrow_and_update() >= snap.generation {
                        rebind_burst_start = None;
                        rebind_at = None;
                        let next = reconcile(
                            &target,
                            false,
                            &mut bound,
                            &provider,
                            &limiter,
                            &accepted_tx,
                        )
                        .await;
                        status_tx.send_if_modified(|cur| {
                            if *cur != next { *cur = next; true } else { false }
                        });
                    }
                }
                changed = wake_released_rx.changed(), if waiting_wake_release => {
                    if changed.is_err() {
                        break;
                    }
                    let snap = *power_rx.borrow_and_update();
                    if !snap.sleeping && *wake_released_rx.borrow_and_update() >= snap.generation {
                        rebind_burst_start = None;
                        rebind_at = None;
                        let next = reconcile(
                            &target,
                            false,
                            &mut bound,
                            &provider,
                            &limiter,
                            &accepted_tx,
                        )
                        .await;
                        status_tx.send_if_modified(|cur| {
                            if *cur != next { *cur = next; true } else { false }
                        });
                    }
                }
                msg = control_rx.recv() => {
                    let Some(msg) = msg else { break; };
                    match msg {
                        ControlMsg::Configure { target: next_target, reply } => {
                            target = next_target;
                            rebind_burst_start = None;
                            rebind_at = None;
                            let snap = *power_rx.borrow();
                            let blocked = snap.sleeping || *wake_released_rx.borrow() < snap.generation;
                            let next = reconcile(
                                &target,
                                blocked,
                                &mut bound,
                                &provider,
                                &limiter,
                                &accepted_tx,
                            )
                            .await;
                            status_tx.send_if_modified(|cur| {
                                if *cur != next { *cur = next.clone(); true } else { false }
                            });
                            let _ = reply.send(next);
                        }
                        #[cfg(test)]
                        ControlMsg::TriggerRebind { reply } => {
                            rebind_burst_start = None;
                            rebind_at = None;
                            let snap = *power_rx.borrow();
                            let blocked = snap.sleeping || *wake_released_rx.borrow() < snap.generation;
                            let next = reconcile(
                                &target,
                                blocked,
                                &mut bound,
                                &provider,
                                &limiter,
                                &accepted_tx,
                            )
                            .await;
                            status_tx.send_if_modified(|cur| {
                                if *cur != next { *cur = next.clone(); true } else { false }
                            });
                            let _ = reply.send(next);
                        }
                    }
                }
                _ = async {
                    if net_rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                } => {
                    let _ = *net_rx.borrow_and_update();
                    if target.lan_enabled && !power_rx.borrow().sleeping {
                        let now = Instant::now();
                        let start = *rebind_burst_start.get_or_insert(now);
                        let cap = start + liveness::MAX_DEBOUNCE;
                        rebind_at = Some((now + DIRECT_REBIND_DEBOUNCE).min(cap));
                    }
                }
                _ = rebind_sleep => {
                    rebind_burst_start = None;
                    rebind_at = None;
                    let snap = *power_rx.borrow();
                    let blocked = snap.sleeping || *wake_released_rx.borrow() < snap.generation;
                    let next = reconcile(
                        &target,
                        blocked,
                        &mut bound,
                        &provider,
                        &limiter,
                        &accepted_tx,
                    )
                    .await;
                    status_tx.send_if_modified(|cur| {
                        if *cur != next { *cur = next; true } else { false }
                    });
                }
            }
        }
    });

    (
        DirectListenerHandle {
            control_tx,
            status_rx,
        },
        accepted_rx,
    )
}

fn bind_tcp_listener(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let std_listener = std::net::TcpListener::bind(addr)?;
    std_listener.set_nonblocking(true)?;
    TcpListener::from_std(std_listener)
}

fn spawn_accept_loop(
    listener: TcpListener,
    route: RouteKind,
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
            let Some((open_guard, handshake_guard)) = limiter.try_acquire(peer.ip()) else {
                // Gate 1: immediately drop over-limit connections with zero bytes sent.
                drop(tcp);
                continue;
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
        let (handle, _accepted_rx) = spawn_with_provider(
            ListenerTarget {
                lan_enabled: true,
                port,
            },
            signal.clone(),
            wake_rx,
            sleep_gate.clone(),
            cancel.clone(),
            Arc::new(move || Ok(provider_ifaces.lock().unwrap().clone())),
        );

        let mut status_rx = handle.subscribe_status();
        // Wait for initial NoNetwork state.
        let status = handle.trigger_rebind().await;
        assert_eq!(status, LanListenerStatus::NoNetwork);

        // Add interface and fire network change; must debounce 500ms before rebinding.
        interfaces.lock().unwrap().push(InterfaceCandidate {
            interface: "en0".into(),
            ipv4: Ipv4Addr::LOCALHOST,
        });
        let _ = status_rx.borrow_and_update();
        signal.fire();
        tokio::time::advance(Duration::from_millis(400)).await;
        tokio::task::yield_now().await;
        assert_eq!(handle.status(), LanListenerStatus::NoNetwork);

        tokio::time::advance(Duration::from_millis(100)).await;
        status_rx.changed().await.unwrap();
        assert_eq!(
            handle.status(),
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
        assert_eq!(handle.status(), LanListenerStatus::Off);

        // While sleeping, another process grabs the port -> wake reports PortConflict.
        let blocker =
            std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).unwrap();
        let wake = signal.enter_wake();
        wake_tx.send_replace(wake.generation);
        status_rx
            .wait_for(|s| matches!(s, LanListenerStatus::PortConflict { .. }))
            .await
            .unwrap();
        assert!(matches!(
            handle.status(),
            LanListenerStatus::PortConflict { port: p, .. } if p == port
        ));

        // Free port and rebind -> Listening again.
        drop(blocker);
        let status = handle.trigger_rebind().await;
        assert_eq!(
            status,
            LanListenerStatus::Listening {
                interface: "en0".into(),
                ipv4: "127.0.0.1".into(),
                port,
            }
        );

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
            port: addr.port(),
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
}
