use futures_util::SinkExt;
use runner_core::remote::{self, Control, HostInfo, Secret};
use serde::{de::DeserializeOwned, Serialize};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex as StdMutex,
};
use tokio::sync::{watch, Mutex};
use tokio_tungstenite::{
    tungstenite::{
        self,
        protocol::{frame::coding::CloseCode, CloseFrame, Role, WebSocketConfig},
        Message,
    },
    WebSocketStream,
};

pub trait Connection: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Connection for T {}
impl std::fmt::Debug for dyn Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RelayConnection([redacted])")
    }
}
pub type Socket = WebSocketStream<Box<dyn Connection>>;

#[cfg(test)]
pub struct TestSocket(pub Box<Socket>);
#[cfg(test)]
impl std::fmt::Debug for TestSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TestSocket([redacted])")
    }
}
pub struct Failure {
    pub code: String,
    pub message: String,
    pub retry: remote::Retry,
}
impl Failure {
    pub fn network() -> Self {
        Self {
            code: "unavailable".into(),
            message: "Remote service is unavailable".into(),
            retry: remote::Retry::Backoff,
        }
    }
    pub fn protocol() -> Self {
        Self {
            code: "unknown".into(),
            message: "Invalid response from remote service".into(),
            retry: remote::Retry::Backoff,
        }
    }
    pub fn direct_timed_out() -> Self {
        Self {
            code: "timed_out".into(),
            message: "Direct connection timed out".into(),
            retry: remote::Retry::Backoff,
        }
    }
    pub fn direct_refused() -> Self {
        Self {
            code: "connection_refused".into(),
            message: "Direct connection refused".into(),
            retry: remote::Retry::Backoff,
        }
    }
    pub fn direct_unreachable() -> Self {
        Self {
            code: "unreachable".into(),
            message: "Direct route unreachable".into(),
            retry: remote::Retry::Backoff,
        }
    }
}

pub type ClientBuilder = Arc<dyn Fn() -> Result<reqwest::Client, &'static str> + Send + Sync>;

struct CachedClient {
    generation: u64,
    client: reqwest::Client,
}

pub(crate) struct LeasedClient {
    pub client: reqwest::Client,
    pub generation: u64,
    pub reused: bool,
}

struct HttpClientInner {
    generation: AtomicU64,
    cached: StdMutex<Option<CachedClient>>,
    rebuild: Mutex<()>,
    refresh_tx: watch::Sender<u64>,
    builder: ClientBuilder,
}

#[derive(Clone)]
pub struct HttpClient {
    inner: Arc<HttpClientInner>,
}

impl Default for HttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpClient {
    const MAX_BUILD_ATTEMPTS: usize = 3;

    pub fn new() -> Self {
        Self::from_builder(Arc::new(client))
    }

    #[cfg(test)]
    pub fn with_builder(builder: ClientBuilder) -> Self {
        Self::from_builder(builder)
    }

    fn from_builder(builder: ClientBuilder) -> Self {
        let (refresh_tx, _) = watch::channel(0);
        Self {
            inner: Arc::new(HttpClientInner {
                generation: AtomicU64::new(1),
                cached: StdMutex::new(None),
                rebuild: Mutex::new(()),
                refresh_tx,
                builder,
            }),
        }
    }

    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Acquire)
    }

    pub fn subscribe_refresh(&self) -> watch::Receiver<u64> {
        self.inner.refresh_tx.subscribe()
    }

    /// Drops the cached client and pooled connections and notifies listeners of a proxy/network refresh.
    pub fn refresh(&self) -> u64 {
        let (next, stale) = {
            let mut cached = self.inner.cached.lock().unwrap_or_else(|e| e.into_inner());
            let next = self.inner.generation.fetch_add(1, Ordering::AcqRel) + 1;
            (next, cached.take())
        };
        drop(stale);
        self.inner.refresh_tx.send_modify(|epoch| *epoch += 1);
        next
    }

    /// Drops the cached client only if no newer refresh or invalidation has already replaced it.
    pub fn invalidate_generation(&self, failed_generation: u64) -> bool {
        let (invalidated, stale) = {
            let mut cached = self.inner.cached.lock().unwrap_or_else(|e| e.into_inner());
            if self.inner.generation.load(Ordering::Acquire) == failed_generation {
                self.inner.generation.fetch_add(1, Ordering::AcqRel);
                (true, cached.take())
            } else {
                (false, None)
            }
        };
        drop(stale);
        invalidated
    }

    #[cfg(test)]
    pub fn has_cached(&self) -> bool {
        self.inner
            .cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn cached_current(&self) -> Option<CachedClient> {
        let cached = self.inner.cached.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.inner.generation.load(Ordering::Acquire);
        cached.as_ref().and_then(|entry| {
            (entry.generation == current).then(|| CachedClient {
                generation: entry.generation,
                client: entry.client.clone(),
            })
        })
    }

    pub(crate) async fn get(&self) -> Result<LeasedClient, &'static str> {
        if let Some(hit) = self.cached_current() {
            return Ok(LeasedClient {
                client: hit.client,
                generation: hit.generation,
                reused: true,
            });
        }
        let _guard = self.inner.rebuild.lock().await;
        for _ in 0..Self::MAX_BUILD_ATTEMPTS {
            if let Some(hit) = self.cached_current() {
                return Ok(LeasedClient {
                    client: hit.client,
                    generation: hit.generation,
                    reused: false,
                });
            }
            let target = self.inner.generation.load(Ordering::Acquire);
            let builder = self.inner.builder.clone();
            let built = tokio::task::spawn_blocking(move || builder())
                .await
                .map_err(|_| "Remote HTTP worker failed")??;
            let stale = {
                let mut cached = self.inner.cached.lock().unwrap_or_else(|e| e.into_inner());
                if self.inner.generation.load(Ordering::Acquire) == target {
                    let previous = cached.replace(CachedClient {
                        generation: target,
                        client: built.clone(),
                    });
                    drop(cached);
                    drop(previous);
                    return Ok(LeasedClient {
                        client: built,
                        generation: target,
                        reused: false,
                    });
                }
                built
            };
            drop(stale);
        }
        Err("Remote HTTP client configuration changed repeatedly")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ErrorSummary {
    pub category: &'static str,
    pub io_kind: Option<&'static str>,
}

impl std::fmt::Display for ErrorSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.io_kind {
            Some(io_kind) => write!(f, "{} ({io_kind})", self.category),
            None => f.write_str(self.category),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Request,
    Body,
    Upgrade,
}

fn io_error_kind_name(kind: std::io::ErrorKind) -> Option<&'static str> {
    use std::io::ErrorKind;
    match kind {
        ErrorKind::ConnectionRefused => Some("connection_refused"),
        ErrorKind::ConnectionReset => Some("connection_reset"),
        ErrorKind::ConnectionAborted => Some("connection_aborted"),
        ErrorKind::NotConnected => Some("not_connected"),
        ErrorKind::BrokenPipe => Some("broken_pipe"),
        ErrorKind::TimedOut => Some("timed_out"),
        ErrorKind::UnexpectedEof => Some("unexpected_eof"),
        ErrorKind::AddrNotAvailable => Some("addr_not_available"),
        ErrorKind::HostUnreachable => Some("host_unreachable"),
        ErrorKind::NetworkUnreachable => Some("network_unreachable"),
        ErrorKind::NetworkDown => Some("network_down"),
        ErrorKind::InvalidData => Some("invalid_data"),
        ErrorKind::PermissionDenied => Some("permission_denied"),
        _ => None,
    }
}

fn looks_like_tls_error(error: &(dyn std::error::Error + 'static)) -> bool {
    let text = error.to_string().to_ascii_lowercase();
    [
        "tls",
        "ssl",
        "certificate",
        "handshake",
        "corrupt message",
        "fatal alert",
        "peer misbehaved",
        "peer is incompatible",
        "excess record size",
        "webpki",
        "invalid dns name",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn classify_reqwest_error(error: &reqwest::Error, phase: Phase) -> ErrorSummary {
    let mut io_kind = None;
    let mut is_tls = false;
    let mut source: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(error);
    while let Some(current) = source {
        let mut next = current.source();
        if let Some(io_err) = current.downcast_ref::<std::io::Error>() {
            if io_kind.is_none() {
                io_kind = io_error_kind_name(io_err.kind());
            }
            // `io::Error::source()` skips its custom inner error, so step into `get_ref()` directly.
            if let Some(inner) = io_err.get_ref() {
                next = Some(inner);
            }
        }
        if !is_tls && looks_like_tls_error(current) {
            is_tls = true;
        }
        source = next;
    }
    let category = if error.is_timeout() || io_kind == Some("timed_out") {
        "timeout"
    } else if phase == Phase::Upgrade {
        "upgrade"
    } else if phase == Phase::Body || error.is_body() {
        "body"
    } else if is_tls {
        "tls"
    } else if error.is_connect() {
        "connect"
    } else if error.is_decode() {
        "decode"
    } else if error.is_redirect() {
        "redirect"
    } else if error.is_builder() {
        "builder"
    } else if error.is_request() {
        "request"
    } else {
        "transport"
    };
    ErrorSummary { category, io_kind }
}

fn log_transport_failure(prefix: &str, summary: ErrorSummary, retrying: bool) {
    if retrying {
        log::warn!("{prefix}: transport failure ({summary}); retrying with refreshed client");
    } else {
        log::warn!("{prefix}: transport failure ({summary})");
    }
}

pub fn client() -> Result<reqwest::Client, &'static str> {
    let builder = reqwest::Client::builder();
    #[cfg(test)]
    let builder = builder.no_proxy();
    finish_client_builder(builder)
}

#[cfg(test)]
pub fn client_with_proxy(proxy: Option<reqwest::Proxy>) -> Result<reqwest::Client, &'static str> {
    let builder = match proxy {
        Some(proxy) => reqwest::Client::builder().proxy(proxy),
        None => reqwest::Client::builder().no_proxy(),
    };
    finish_client_builder(builder)
}

fn finish_client_builder(builder: reqwest::ClientBuilder) -> Result<reqwest::Client, &'static str> {
    builder
        .redirect_policy(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|_| "Remote HTTP client initialization failed")
}

enum BodyError {
    Transport,
    Protocol,
}

pub async fn rpc<T: DeserializeOwned>(
    http: &HttpClient,
    origin: &str,
    method: &str,
    credential: Option<&Secret>,
    body: &impl Serialize,
) -> Result<T, Failure> {
    rpc_service(
        http,
        origin,
        "HostEnrollmentService",
        method,
        credential,
        body,
    )
    .await
}
pub async fn rpc_service<T: DeserializeOwned>(
    http: &HttpClient,
    origin: &str,
    service: &str,
    method: &str,
    credential: Option<&Secret>,
    body: &impl Serialize,
) -> Result<T, Failure> {
    let url = format!("{origin}/api/runner_server.v1.{service}/{method}");
    let auth = match credential {
        Some(secret) => Some(authorization(secret)?),
        None => None,
    };
    let mut allow_retry = true;
    let (response, generation) = loop {
        let leased = match http.get().await {
            Ok(leased) => leased,
            Err(_) => {
                log::warn!("remote RPC {method}: transport failure (client_init)");
                return Err(Failure::network());
            }
        };
        let mut request = leased.client.post(&url).json(body);
        if let Some(auth) = &auth {
            request = request.header(reqwest::header::AUTHORIZATION, auth.clone());
        }
        match request.send().await {
            Ok(response) => break (response, leased.generation),
            Err(error) => {
                let summary = classify_reqwest_error(&error, Phase::Request);
                http.invalidate_generation(leased.generation);
                let retry =
                    allow_retry && leased.reused && error.is_connect() && !error.is_timeout();
                log_transport_failure(&format!("remote RPC {method}"), summary, retry);
                if retry {
                    allow_retry = false;
                    continue;
                }
                return Err(Failure::network());
            }
        }
    };
    let status = response.status().as_u16();
    log::info!("remote RPC {method}: HTTP {status}");
    let bytes = match limited_body(response, method).await {
        Ok(bytes) => bytes,
        Err(BodyError::Transport) => {
            http.invalidate_generation(generation);
            return Err(Failure::network());
        }
        Err(BodyError::Protocol) => return Err(Failure::protocol()),
    };
    if status != 200 {
        let failure: remote::RpcError = serde_json::from_slice(&bytes).unwrap_or_default();
        let code = match failure.code.as_str() {
            "invalid_argument" | "resource_exhausted" | "unauthenticated" | "unavailable"
            | "internal" | "unknown" => failure.code,
            _ => "unknown".into(),
        };
        return Err(Failure {
            code,
            message: remote::redact(&failure.message.0),
            retry: remote::Retry::Backoff,
        });
    }
    serde_json::from_slice(&bytes).map_err(|_| Failure::protocol())
}
async fn limited_body(mut response: reqwest::Response, method: &str) -> Result<Vec<u8>, BodyError> {
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if bytes.len() + chunk.len() > 128 * 1024 {
                    return Err(BodyError::Protocol);
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(bytes),
            Err(error) => {
                let summary = classify_reqwest_error(&error, Phase::Body);
                log_transport_failure(&format!("remote RPC {method}"), summary, false);
                return Err(BodyError::Transport);
            }
        }
    }
}
fn authorization(secret: &Secret) -> Result<reqwest::header::HeaderValue, Failure> {
    let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", secret.0))
        .map_err(|_| Failure::protocol())?;
    value.set_sensitive(true);
    Ok(value)
}
pub async fn connect_upgrade(
    http: &HttpClient,
    relay: &str,
    credential: &Secret,
) -> Result<(Socket, u64), Failure> {
    let mut url = reqwest::Url::parse(relay).map_err(|_| Failure::protocol())?;
    let scheme = if url.scheme() == "wss" {
        "https"
    } else {
        "http"
    };
    url.set_scheme(scheme).map_err(|_| Failure::protocol())?;
    let auth = authorization(credential)?;
    let mut allow_retry = true;
    let (response, key, generation) = loop {
        let leased = match http.get().await {
            Ok(leased) => leased,
            Err(_) => {
                log::warn!("remote upgrade: transport failure (client_init)");
                return Err(Failure::network());
            }
        };
        let key = tungstenite::handshake::client::generate_key();
        let result = leased
            .client
            .get(url.clone())
            .version(reqwest::Version::HTTP_11)
            .header(reqwest::header::AUTHORIZATION, auth.clone())
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", &key)
            .header("Sec-WebSocket-Protocol", remote::SUBPROTOCOL)
            .send()
            .await;
        match result {
            Ok(response) => break (response, key, leased.generation),
            Err(error) => {
                let summary = classify_reqwest_error(&error, Phase::Request);
                http.invalidate_generation(leased.generation);
                let retry =
                    allow_retry && leased.reused && error.is_connect() && !error.is_timeout();
                log_transport_failure("remote upgrade", summary, retry);
                if retry {
                    allow_retry = false;
                    continue;
                }
                return Err(Failure::network());
            }
        }
    };
    let status = response.status().as_u16();
    log::info!("remote upgrade: HTTP {status}");
    if status != 101 {
        let retry_after = response
            .headers()
            .get("Retry-After")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.parse().ok());
        return Err(Failure {
            retry: remote::upgrade_action(status, retry_after),
            ..Failure::network()
        });
    }
    let expected = tungstenite::handshake::derive_accept_key(key.as_bytes());
    if response
        .headers()
        .get("Sec-WebSocket-Accept")
        .and_then(|h| h.to_str().ok())
        != Some(expected.as_str())
        || response
            .headers()
            .get("Sec-WebSocket-Protocol")
            .and_then(|h| h.to_str().ok())
            != Some(remote::SUBPROTOCOL)
    {
        return Err(Failure::protocol());
    }
    let upgraded = response.upgrade().await.map_err(|error| {
        let summary = classify_reqwest_error(&error, Phase::Upgrade);
        log_transport_failure("remote upgrade", summary, false);
        http.invalidate_generation(generation);
        Failure::network()
    })?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(remote::MAX_RELAY_SIZE))
        .max_frame_size(Some(remote::MAX_RELAY_SIZE));
    let ws = WebSocketStream::from_raw_socket(
        Box::new(upgraded) as Box<dyn Connection>,
        Role::Client,
        Some(config),
    )
    .await;
    Ok((ws, generation))
}

pub async fn send_hello(socket: &mut Socket, host: &HostInfo) -> Result<(), Failure> {
    let hello = serde_json::to_string(&Control::Hello {
        host: host.clone(),
        features: vec!["channels".into()],
    })
    .map_err(|_| Failure::protocol())?;
    match tokio::time::timeout(
        std::time::Duration::from_secs(10),
        socket.send(Message::Text(hello.into())),
    )
    .await
    {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => {
            log::warn!("remote upgrade: transport failure (websocket)");
            Err(Failure::network())
        }
        Err(_) => {
            log::warn!("remote upgrade: transport failure (timeout)");
            Err(Failure::network())
        }
    }
}

pub(super) async fn close_raw_socket(
    mut socket: Socket,
    code: CloseCode,
    deadline: tokio::time::Instant,
) -> super::liveness::CloseOutcome {
    if tokio::time::Instant::now() >= deadline {
        return super::liveness::CloseOutcome::TimedOut;
    }
    let frame = CloseFrame {
        code,
        reason: "".into(),
    };
    match tokio::time::timeout_at(deadline, async {
        socket.feed(Message::Close(Some(frame))).await?;
        socket.flush().await
    })
    .await
    {
        Ok(Ok(())) => super::liveness::CloseOutcome::Sent,
        Ok(Err(_)) => super::liveness::CloseOutcome::AlreadyClosed,
        Err(_) => super::liveness::CloseOutcome::TimedOut,
    }
}

#[cfg(test)]
pub async fn connect(
    http: &HttpClient,
    relay: &str,
    credential: &Secret,
    host: &HostInfo,
) -> Result<(Socket, u64), Failure> {
    let (mut ws, generation) = connect_upgrade(http, relay, credential).await?;
    match send_hello(&mut ws, host).await {
        Ok(()) => Ok((ws, generation)),
        Err(error) => {
            http.invalidate_generation(generation);
            Err(error)
        }
    }
}

#[cfg(test)]
pub async fn socket(upgraded: Box<dyn Connection>, host: &HostInfo) -> Result<Socket, Failure> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(remote::MAX_RELAY_SIZE))
        .max_frame_size(Some(remote::MAX_RELAY_SIZE));
    let mut socket = WebSocketStream::from_raw_socket(upgraded, Role::Client, Some(config)).await;
    send_hello(&mut socket, host).await?;
    Ok(socket)
}

impl std::fmt::Debug for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteFailure([redacted])")
    }
}

pub async fn connect_direct(
    address: &str,
    port: u16,
    timeout: std::time::Duration,
) -> Result<Socket, Failure> {
    let deadline = tokio::time::Instant::now() + timeout;
    let tcp =
        match tokio::time::timeout_at(deadline, tokio::net::TcpStream::connect((address, port)))
            .await
        {
            Ok(Ok(tcp)) => tcp,
            Ok(Err(err)) => {
                log::debug!("remote direct connect to {address}:{port} failed: {err}");
                return Err(classify_direct_io_failure(&err));
            }
            Err(_) => {
                log::debug!("remote direct connect to {address}:{port} timed out");
                return Err(Failure::direct_timed_out());
            }
        };
    let _ = tcp.set_nodelay(true);
    let host_header = if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]:{port}")
    } else {
        format!("{address}:{port}")
    };
    let request = tungstenite::http::Request::builder()
        .uri(format!("ws://{host_header}/runner/v1/channel"))
        .header("Host", &host_header)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header(
            "Sec-WebSocket-Key",
            tungstenite::handshake::client::generate_key(),
        )
        .body(())
        .map_err(|_| Failure::protocol())?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(runner_core::companion::channel::MAX_FRAME))
        .max_frame_size(Some(runner_core::companion::channel::MAX_FRAME));
    let conn: Box<dyn Connection> = Box::new(tcp);
    match tokio::time::timeout_at(
        deadline,
        tokio_tungstenite::client_async_with_config(request, conn, Some(config)),
    )
    .await
    {
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(err)) => {
            log::debug!("remote direct upgrade to {address}:{port} failed: {err}");
            Err(classify_direct_ws_failure(&err))
        }
        Err(_) => {
            log::debug!("remote direct upgrade to {address}:{port} timed out");
            Err(Failure::direct_timed_out())
        }
    }
}

#[allow(dead_code)] // Wired into MagicDNS preview/confirm client dial in the next slice.
pub(crate) struct BoundDirectConnection {
    pub stream: Socket,
    pub local_addr: std::net::SocketAddr,
    pub peer_addr: std::net::SocketAddr,
    pub tunnel_verified: bool,
}

/// Dials a pre-verified numeric `SocketAddr` directly over the verified Tailscale tunnel
/// interface without performing DNS resolution, using proxies, or falling back to another route.
#[allow(dead_code)] // Wired into MagicDNS preview/confirm client dial in the next slice.
pub(crate) async fn connect_direct_bound(
    target: std::net::SocketAddr,
    tunnel_binding: &super::tailscale::TunnelBinding,
    host_header: &str,
    timeout: std::time::Duration,
) -> Result<BoundDirectConnection, Failure> {
    let deadline = tokio::time::Instant::now() + timeout;
    let (tcp, local_addr, peer_addr) =
        match super::tailscale::connect_tcp_bound(target, tunnel_binding, deadline).await {
            Ok(connected) => connected,
            Err(err) => {
                log::debug!("remote bound tailscale dial failed: {}", err.kind());
                return Err(classify_direct_io_failure(&err));
            }
        };
    let _ = tcp.set_nodelay(true);
    let request = tungstenite::http::Request::builder()
        .uri(format!("ws://{host_header}/runner/v1/channel"))
        .header("Host", host_header)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header(
            "Sec-WebSocket-Key",
            tungstenite::handshake::client::generate_key(),
        )
        .body(())
        .map_err(|_| Failure::protocol())?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(runner_core::companion::channel::MAX_FRAME))
        .max_frame_size(Some(runner_core::companion::channel::MAX_FRAME));
    let conn: Box<dyn Connection> = Box::new(tcp);
    match tokio::time::timeout_at(
        deadline,
        tokio_tungstenite::client_async_with_config(request, conn, Some(config)),
    )
    .await
    {
        Ok(Ok((ws, _))) => Ok(BoundDirectConnection {
            stream: ws,
            local_addr,
            peer_addr,
            tunnel_verified: true,
        }),
        Ok(Err(err)) => {
            log::debug!("remote bound tailscale upgrade failed");
            Err(classify_direct_ws_failure(&err))
        }
        Err(_) => {
            log::debug!("remote bound tailscale upgrade timed out");
            Err(Failure::direct_timed_out())
        }
    }
}

fn classify_direct_io_failure(err: &std::io::Error) -> Failure {
    use std::io::ErrorKind;
    match err.kind() {
        ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset => Failure::direct_refused(),
        ErrorKind::TimedOut => Failure::direct_timed_out(),
        _ => Failure::direct_unreachable(),
    }
}

fn classify_direct_ws_failure(err: &tungstenite::Error) -> Failure {
    match err {
        tungstenite::Error::Io(io_err) => classify_direct_io_failure(io_err),
        _ => Failure::direct_unreachable(),
    }
}

pub async fn connect_client(
    http: &HttpClient,
    origin: &str,
    computer: &str,
    credential: &Secret,
) -> Result<(Socket, u64), Failure> {
    let mut allow_retry = true;
    let (response, key, generation) = loop {
        let leased = match http.get().await {
            Ok(leased) => leased,
            Err(_) => {
                log::warn!("remote client upgrade: transport failure (client_init)");
                return Err(Failure::network());
            }
        };
        let (request, key) = client_request(&leased.client, origin, computer, credential)?;
        match leased.client.execute(request).await {
            Ok(response) => break (response, key, leased.generation),
            Err(error) => {
                let summary = classify_reqwest_error(&error, Phase::Request);
                http.invalidate_generation(leased.generation);
                let retry =
                    allow_retry && leased.reused && error.is_connect() && !error.is_timeout();
                log_transport_failure("remote client upgrade", summary, retry);
                if retry {
                    allow_retry = false;
                    continue;
                }
                return Err(Failure::network());
            }
        }
    };
    let status = response.status().as_u16();
    if status != 101 {
        let after = response
            .headers()
            .get("Retry-After")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.parse().ok());
        return Err(client_refusal(status, after));
    }

    let expected = tungstenite::handshake::derive_accept_key(key.as_bytes());
    if response
        .headers()
        .get("Sec-WebSocket-Accept")
        .and_then(|h| h.to_str().ok())
        != Some(expected.as_str())
        || response
            .headers()
            .get("Sec-WebSocket-Protocol")
            .and_then(|h| h.to_str().ok())
            != Some("runner-client.v1")
    {
        return Err(Failure::protocol());
    }
    let upgraded = response.upgrade().await.map_err(|error| {
        let summary = classify_reqwest_error(&error, Phase::Upgrade);
        log_transport_failure("remote client upgrade", summary, false);
        http.invalidate_generation(generation);
        Failure::network()
    })?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(remote::MAX_RELAY_SIZE - 4))
        .max_frame_size(Some(remote::MAX_RELAY_SIZE - 4));
    Ok((
        WebSocketStream::from_raw_socket(
            Box::new(upgraded) as Box<dyn Connection>,
            Role::Client,
            Some(config),
        )
        .await,
        generation,
    ))
}

fn client_request(
    client: &reqwest::Client,
    origin: &str,
    computer: &str,
    credential: &Secret,
) -> Result<(reqwest::Request, String), Failure> {
    let mut url = reqwest::Url::parse(origin).map_err(|_| Failure::protocol())?;
    url.set_path("/relay/client");
    url.query_pairs_mut().append_pair("host", computer);
    let key = tungstenite::handshake::client::generate_key();
    let request = client
        .get(url)
        .version(reqwest::Version::HTTP_11)
        .header(reqwest::header::AUTHORIZATION, authorization(credential)?)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", &key)
        .header("Sec-WebSocket-Protocol", "runner-client.v1")
        .build()
        .map_err(|_| Failure::protocol())?;
    Ok((request, key))
}

fn client_refusal(status: u16, after: Option<u64>) -> Failure {
    let code = match status {
        400 => "unsupported_protocol",
        401 => "unauthenticated",
        403 => "permission_denied",
        404 => "not_found",
        429 => "rate_limited",
        _ => "unavailable",
    };
    Failure {
        code: code.into(),
        message: format!("Remote route refused: {code} (HTTP {status})."),
        retry: if status == 429 {
            remote::Retry::After(after.unwrap_or(60))
        } else {
            remote::upgrade_action(status, after)
        },
    }
}
#[cfg(test)]
mod client_tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn client_initializes_without_usable_native_roots() {
        const CHILD: &str = "RUNNER_TEST_EMPTY_NATIVE_ROOTS";
        if std::env::var_os(CHILD).is_some() {
            client().expect("Missing roots affect HTTPS requests, not client initialization");
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let empty = root.path().join("empty.pem");
        std::fs::write(&empty, b"").unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "remote::transport::client_tests::client_initializes_without_usable_native_roots",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("SSL_CERT_FILE", empty)
            .env("SSL_CERT_DIR", root.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn client_upgrade_uses_bearer_header_and_refusals_are_static() {
        let client = client().unwrap();
        let (request, _) = client_request(
            &client,
            "https://relay.invalid",
            "42",
            &Secret("credential-canary".into()),
        )
        .unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://relay.invalid/relay/client?host=42"
        );
        assert_eq!(
            request.headers()["Sec-WebSocket-Protocol"],
            "runner-client.v1"
        );
        assert_eq!(
            request.headers()["Authorization"],
            "Bearer credential-canary"
        );
        assert!(request.headers()["Authorization"].is_sensitive());
        assert!(!request.headers().contains_key("Origin"));
        assert!(!format!("{request:?}").contains("credential-canary"));
        for (status, code) in [
            (400, "unsupported_protocol"),
            (401, "unauthenticated"),
            (403, "permission_denied"),
            (404, "not_found"),
            (429, "rate_limited"),
            (503, "unavailable"),
        ] {
            let failure = client_refusal(status, Some(73));
            assert_eq!(failure.code, code);
            assert!(failure.message.contains(code));
            assert!(!format!("{failure:?}").contains(code));
            if status == 429 {
                assert_eq!(failure.retry, remote::Retry::After(73));
            }
        }
    }

    #[tokio::test]
    async fn http_client_reuses_healthy_client_refreshes_and_ignores_stale_invalidations() {
        use std::sync::atomic::AtomicUsize;
        use tokio::sync::Notify;

        let builds = Arc::new(AtomicUsize::new(0));
        let caller_thread = std::thread::current().id();
        let builds_for_builder = builds.clone();
        let http = HttpClient::with_builder(Arc::new(move || {
            assert_ne!(
                std::thread::current().id(),
                caller_thread,
                "HTTP client build must run on spawn_blocking off the async worker"
            );
            builds_for_builder.fetch_add(1, Ordering::SeqCst);
            client()
        }));

        assert!(!http.has_cached());
        let mut refresh_rx = http.subscribe_refresh();
        let first = http.get().await.unwrap();
        assert_eq!(first.generation, 1);
        assert!(!first.reused);
        assert!(http.has_cached());
        assert_eq!(builds.load(Ordering::SeqCst), 1);

        let second = http.get().await.unwrap();
        assert_eq!(second.generation, 1);
        assert!(second.reused);
        assert_eq!(builds.load(Ordering::SeqCst), 1);

        assert_eq!(http.refresh(), 2);
        assert!(!http.has_cached());
        refresh_rx.changed().await.unwrap();
        assert_eq!(*refresh_rx.borrow_and_update(), 1);

        let third = http.get().await.unwrap();
        assert_eq!(third.generation, 2);
        assert!(!third.reused);
        assert_eq!(builds.load(Ordering::SeqCst), 2);

        assert!(!http.invalidate_generation(1));
        assert!(http.has_cached());
        let fourth = http.get().await.unwrap();
        assert_eq!(fourth.generation, 2);
        assert!(fourth.reused);
        assert_eq!(builds.load(Ordering::SeqCst), 2);

        assert!(http.invalidate_generation(2));
        assert!(!http.has_cached());
        assert!(!refresh_rx.has_changed().unwrap());
        let fifth = http.get().await.unwrap();
        assert_eq!(fifth.generation, 3);
        assert!(!fifth.reused);
        assert_eq!(builds.load(Ordering::SeqCst), 3);

        // If refresh arrives mid-build, the stale build must be discarded and rebuilt.
        let entered = Arc::new(Notify::new());
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(StdMutex::new(Some(release_rx)));
        let race_builds = Arc::new(AtomicUsize::new(0));
        let entered_clone = entered.clone();
        let race_builds_clone = race_builds.clone();
        let raced = HttpClient::with_builder(Arc::new(move || {
            let n = race_builds_clone.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                entered_clone.notify_one();
                let rx = release_rx.lock().unwrap().take().unwrap();
                let _ = rx.recv();
            }
            client()
        }));
        let getter = raced.clone();
        let task = tokio::spawn(async move { getter.get().await });
        entered.notified().await;
        assert_eq!(raced.refresh(), 2);
        release_tx.send(()).unwrap();
        let leased = task.await.unwrap().unwrap();
        assert_eq!(leased.generation, 2);
        assert_eq!(race_builds.load(Ordering::SeqCst), 2);

        // If refreshes supersede every attempt up to MAX_BUILD_ATTEMPTS, get() must fail cleanly
        // without leasing an already-invalidated client.
        let entered = Arc::new(Notify::new());
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(StdMutex::new(release_rx));
        let exhaust_builds = Arc::new(AtomicUsize::new(0));
        let entered_clone = entered.clone();
        let exhaust_builds_clone = exhaust_builds.clone();
        let exhausted = HttpClient::with_builder(Arc::new(move || {
            let n = exhaust_builds_clone.fetch_add(1, Ordering::SeqCst);
            if n < HttpClient::MAX_BUILD_ATTEMPTS {
                entered_clone.notify_one();
                let _ = release_rx.lock().unwrap().recv();
            }
            client()
        }));
        let getter = exhausted.clone();
        let task = tokio::spawn(async move { getter.get().await });
        for expected_gen in 2..=(HttpClient::MAX_BUILD_ATTEMPTS as u64 + 1) {
            entered.notified().await;
            assert_eq!(exhausted.refresh(), expected_gen);
            release_tx.send(()).unwrap();
        }
        assert!(
            task.await.unwrap().is_err(),
            "exhausting build retries must return an error instead of an unchecked stale lease"
        );
        assert_eq!(
            exhaust_builds.load(Ordering::SeqCst),
            HttpClient::MAX_BUILD_ATTEMPTS
        );
        assert!(!exhausted.has_cached());
        let recovered = exhausted.get().await.unwrap();
        assert_eq!(
            recovered.generation,
            HttpClient::MAX_BUILD_ATTEMPTS as u64 + 1
        );
        assert!(exhausted.has_cached());
    }

    #[tokio::test]
    async fn transport_error_classification_covers_kinds_and_redacts_secrets() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let secret_canaries = [
            "rhc_canary_secret_token",
            "proxyuser_canary",
            "proxypass_canary",
            "127.0.0.1",
            "https://",
        ];
        let assert_redacted = |summary: ErrorSummary| {
            let rendered = summary.to_string();
            let network = Failure::network();
            let debug_failure = format!("{network:?}");
            for canary in secret_canaries {
                assert!(
                    !rendered.contains(canary),
                    "summary leaked {canary}: {rendered}"
                );
                assert!(!network.message.contains(canary));
                assert!(!debug_failure.contains(canary));
            }
        };

        // 1. Connect refusal through a dead proxy carrying proxy auth and a secret query string.
        let dead_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_addr = dead_listener.local_addr().unwrap();
        drop(dead_listener);
        let proxy_url = format!("http://proxyuser_canary:proxypass_canary@{dead_addr}");
        let proxied = client_with_proxy(Some(reqwest::Proxy::all(&proxy_url).unwrap())).unwrap();
        let err = proxied
            .get("http://127.0.0.1:1/api?token=rhc_canary_secret_token")
            .send()
            .await
            .unwrap_err();
        let summary = classify_reqwest_error(&err, Phase::Request);
        assert_eq!(summary.category, "connect");
        assert_eq!(summary.io_kind, Some("connection_refused"));
        assert_redacted(summary);

        // 2. Timeout against a silent TCP listener.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent_addr = silent.local_addr().unwrap();
        let silent_task = tokio::spawn(async move {
            if let Ok((_stream, _)) = silent.accept().await {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        });
        let fast_timeout = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_millis(80))
            .build()
            .unwrap();
        let err = fast_timeout
            .get(format!(
                "http://{silent_addr}/rpc?token=rhc_canary_secret_token"
            ))
            .send()
            .await
            .unwrap_err();
        let summary = classify_reqwest_error(&err, Phase::Request);
        assert_eq!(summary.category, "timeout");
        assert_redacted(summary);
        silent_task.abort();

        // 3. TLS failures (corrupt record and handshake EOF) without leaking target URL/secrets.
        for send_plaintext in [true, false] {
            let tls_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let tls_addr = tls_listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                if let Ok((mut stream, _)) = tls_listener.accept().await {
                    let mut header = [0u8; 5];
                    if stream.read_exact(&mut header).await.is_ok() {
                        let len = u16::from_be_bytes([header[3], header[4]]) as usize;
                        let mut record = vec![0u8; len.min(16 * 1024)];
                        let _ = stream.read_exact(&mut record).await;
                    }
                    if send_plaintext {
                        let _ = stream
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                            .await;
                    }
                    let _ = stream.shutdown().await;
                }
            });
            let direct = client().unwrap();
            let err = direct
                .get(format!(
                    "https://{tls_addr}/relay/host?token=rhc_canary_secret_token"
                ))
                .send()
                .await
                .unwrap_err();
            let summary = classify_reqwest_error(&err, Phase::Request);
            assert_eq!(
                summary.category, "tls",
                "plaintext={send_plaintext} summary={summary:?}"
            );
            if send_plaintext {
                assert_eq!(summary.io_kind, Some("invalid_data"));
            } else {
                assert_eq!(summary.io_kind, Some("unexpected_eof"));
            }
            assert_redacted(summary);
            let _ = server.await;
        }

        // 4. Truncated response body error.
        let body_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let body_addr = body_listener.local_addr().unwrap();
        let body_server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = body_listener.accept().await {
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    let Ok(b) = stream.read_u8().await else {
                        return;
                    };
                    req.push(b);
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\n\r\npartial")
                    .await;
                let _ = stream.shutdown().await;
            }
        });
        let direct = client().unwrap();
        let mut response = direct
            .get(format!(
                "http://{body_addr}/rpc?token=rhc_canary_secret_token"
            ))
            .send()
            .await
            .unwrap();
        let mut body_err = None;
        loop {
            match response.chunk().await {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) => {
                    body_err = Some(error);
                    break;
                }
            }
        }
        let summary = classify_reqwest_error(
            body_err.as_ref().expect("truncated body must fail"),
            Phase::Body,
        );
        assert_eq!(summary.category, "body");
        assert_redacted(summary);
        let _ = body_server.await;

        // 5. Upgrade error on a non-upgraded 200 response.
        let upg_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upg_addr = upg_listener.local_addr().unwrap();
        let upg_server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = upg_listener.accept().await {
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    let Ok(b) = stream.read_u8().await else {
                        return;
                    };
                    req.push(b);
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });
        let response = direct
            .get(format!(
                "http://{upg_addr}/relay/client?token=rhc_canary_secret_token"
            ))
            .send()
            .await
            .unwrap();
        let err = response.upgrade().await.unwrap_err();
        let summary = classify_reqwest_error(&err, Phase::Upgrade);
        assert_eq!(summary.category, "upgrade");
        assert_redacted(summary);
        let _ = upg_server.await;
    }

    #[tokio::test]
    async fn connect_direct_classifies_connection_refused_and_timeout() {
        use std::io::{Error, ErrorKind};

        assert_eq!(
            classify_direct_io_failure(&Error::from(ErrorKind::ConnectionRefused)).code,
            "connection_refused"
        );
        assert_eq!(
            classify_direct_io_failure(&Error::from(ErrorKind::ConnectionReset)).code,
            "connection_refused"
        );
        assert_eq!(
            classify_direct_io_failure(&Error::from(ErrorKind::TimedOut)).code,
            "timed_out"
        );
        assert_eq!(
            classify_direct_io_failure(&Error::from(ErrorKind::AddrNotAvailable)).code,
            "unreachable"
        );
        assert_eq!(
            classify_direct_ws_failure(&tungstenite::Error::Io(Error::from(
                ErrorKind::ConnectionRefused,
            )))
            .code,
            "connection_refused"
        );
        assert_eq!(
            classify_direct_ws_failure(&tungstenite::Error::ConnectionClosed).code,
            "unreachable"
        );

        let silent_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent_port = silent_listener.local_addr().unwrap().port();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let hold = tokio::spawn(async move {
            if let Ok((_stream, _)) = silent_listener.accept().await {
                let _ = done_rx.await;
            }
        });
        let timed_out = connect_direct(
            "127.0.0.1",
            silent_port,
            std::time::Duration::from_millis(120),
        )
        .await
        .expect_err("silent TCP listener must time out");
        assert_eq!(timed_out.code, "timed_out");
        let _ = done_tx.send(());
        let _ = hold.await;
    }
}
