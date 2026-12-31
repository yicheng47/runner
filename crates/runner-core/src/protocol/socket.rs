use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use super::terminal::*;
use super::wire::{self, Binary, Frame};
use super::*;
use crate::app_paths::IpcEndpoint;

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
pub const FORK_MATERIALIZE_TIMEOUT: Duration = Duration::from_secs(120);
pub const FORK_REQUEST_TIMEOUT: Duration =
    Duration::from_secs(FORK_MATERIALIZE_TIMEOUT.as_secs() + 30);

/// Maximum wait for cold-booting a stopped WSL2 distribution (#988).
pub const WSL_BOOT_TIMEOUT: Duration = Duration::from_secs(30);
/// Client RPC deadline for WSL2-capable launches, resumes, restarts, and explicit
/// wake-probes: `WSL_BOOT_TIMEOUT` plus a 15 s spawn margin so `runnerd` always
/// fails cleanly before the client disconnects (#988).
pub const WSL_LAUNCH_REQUEST_TIMEOUT: Duration =
    Duration::from_secs(WSL_BOOT_TIMEOUT.as_secs() + 15);

pub const REMOTE_REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
pub const REMOTE_UPLOAD_BATCH_TIMEOUT: Duration = Duration::from_secs(150);
pub const REMOTE_TERMINAL_PASTE_TIMEOUT: Duration = Duration::from_secs(180);
// Logout and its auth-status refresh each have a 15-second budget.
const CLAUDE_SIGN_OUT_REQUEST_TIMEOUT: Duration = Duration::from_secs(45);

pub fn companion_request_timeout(request: &crate::companion::ClientMessage) -> Duration {
    match request {
        crate::companion::ClientMessage::Action(action) => match action.as_ref() {
            crate::companion::ActionRequest::Fork { .. } => FORK_REQUEST_TIMEOUT,
            crate::companion::ActionRequest::StartChat { .. }
            | crate::companion::ActionRequest::StartShell { .. }
            | crate::companion::ActionRequest::Resume { .. }
            | crate::companion::ActionRequest::Restart { .. }
            | crate::companion::ActionRequest::StartMission { .. }
            | crate::companion::ActionRequest::ResumeMission { .. }
            | crate::companion::ActionRequest::AddMissionRole { .. } => WSL_LAUNCH_REQUEST_TIMEOUT,
            _ => Duration::from_secs(30),
        },
        _ => Duration::from_secs(30),
    }
}

pub fn request_timeout(request: &Request, timeout: Duration) -> Option<Duration> {
    match request {
        Request::remote_request { request, .. } => Some(
            timeout
                .max(REMOTE_REQUEST_TIMEOUT)
                .max(companion_request_timeout(request) + Duration::from_secs(10)),
        ),
        Request::remote_enroll_start { .. }
        | Request::remote_enroll_confirm { .. }
        | Request::remote_enroll_cancel { .. }
        | Request::remote_set_paused { .. }
        | Request::remote_set_lan { .. }
        | Request::remote_set_tailscale { .. }
        | Request::remote_tailscale_probe {}
        | Request::remote_set_tailscale_admission { .. }
        | Request::remote_disable_tailscale_admission {}
        | Request::remote_tailscale_preview { .. }
        | Request::remote_tailscale_confirm { .. }
        | Request::remote_tailscale_cancel { .. }
        | Request::remote_set_route_priority { .. }
        | Request::remote_set_computer_routes { .. }
        | Request::remote_save_computer_endpoint { .. }
        | Request::remote_import_computer_routes { .. }
        | Request::remote_test_computer_endpoint { .. }
        | Request::remote_cancel_computer_endpoint_test { .. }
        | Request::remote_retry_computer_route { .. }
        | Request::remote_retry { .. }
        | Request::remote_logout { .. }
        | Request::remote_set_pin { .. }
        | Request::remote_unlock_pin { .. }
        | Request::remote_pair_open { .. }
        | Request::remote_pair_close { .. }
        | Request::remote_revoke_device { .. }
        | Request::remote_revoke_device_with_coverage { .. }
        | Request::remote_device_matches { .. }
        | Request::remote_reset_identity { .. }
        | Request::remote_computers { .. }
        | Request::remote_pair { .. }
        | Request::remote_pair_link { .. }
        | Request::remote_forget { .. }
        | Request::remote_overview { .. }
        | Request::remote_follow { .. }
        | Request::remote_take_control { .. }
        | Request::remote_claim_control { .. } => Some(timeout.max(REMOTE_REQUEST_TIMEOUT)),
        Request::remote_terminal_paste_files { .. }
        | Request::remote_mission_post_attachments { .. }
        | Request::remote_mission_attachment_fetch { .. }
        | Request::remote_mission_attachment_save { .. } => {
            Some(timeout.max(REMOTE_TERMINAL_PASTE_TIMEOUT))
        }
        Request::session_fork { .. } | Request::session_fork_scoped { .. } => {
            Some(timeout.max(FORK_REQUEST_TIMEOUT))
        }
        Request::claude_account_action {
            action: ClaudeAccountAction::SignOut { .. },
        } => Some(timeout.max(CLAUDE_SIGN_OUT_REQUEST_TIMEOUT)),
        Request::session_start_chat { .. }
        | Request::session_start_chat_with_target { .. }
        | Request::session_start_scoped { .. }
        | Request::session_start_direct { .. }
        | Request::session_start_direct_with_speed { .. }
        | Request::session_start_runtime_with_speed { .. }
        | Request::session_start_shell_in { .. }
        | Request::session_resume { .. }
        | Request::session_resume_scoped { .. }
        | Request::session_resume_on_launch { .. }
        | Request::session_restart { .. }
        | Request::session_restart_scoped { .. }
        | Request::session_unarchive { .. }
        | Request::session_unarchive_scoped { .. }
        | Request::mission_start_impl_with_size { .. }
        | Request::mission_resume { .. }
        | Request::mission_unarchive { .. }
        | Request::mission_unarchive_impl { .. }
        | Request::mission_add_role { .. }
        | Request::mission_add_role_with_target { .. }
        | Request::runtime_wsl_wake_refresh {}
        | Request::files_root_wake { .. }
        | Request::files_root_wake_path { .. } => Some(timeout.max(WSL_LAUNCH_REQUEST_TIMEOUT)),
        _ => Some(timeout),
    }
}

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
#[path = "socket_windows.rs"]
mod windows;
#[cfg(windows)]
use windows::Stream;

#[derive(Debug)]
pub enum ConnectError {
    NotRunning,
    Blocked,
    Mismatch(wire::Welcome),
    InUse(wire::Welcome),
    Protocol(String),
}
impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning => f.write_str("runnerd is not running"),
            Self::Blocked => f.write_str("runnerd connection was denied"),
            Self::Mismatch(_) => f.write_str("runnerd build mismatch"),
            Self::InUse(welcome) => write!(
                f,
                "Another Runner build is using this data through runnerd (PID {}). Quit that Runner, then try again.",
                welcome.pid
            ),
            Self::Protocol(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for ConnectError {}
fn io_error(error: io::Error) -> ConnectError {
    if error.kind() == io::ErrorKind::PermissionDenied {
        ConnectError::Blocked
    } else {
        ConnectError::NotRunning
    }
}

fn open(endpoint: &IpcEndpoint, deadline: Instant) -> io::Result<Stream> {
    #[cfg(unix)]
    {
        use std::os::fd::{AsRawFd, FromRawFd};
        let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = unsafe { Stream::from_raw_fd(fd) };
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        stream.set_nonblocking(true)?;
        use std::os::unix::ffi::OsStrExt;
        let bytes = endpoint.0.as_os_str().as_bytes();
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        addr.sun_family = libc::AF_UNIX as _;
        if bytes.len() >= addr.sun_path.len() {
            return Err(wire::invalid("socket path too long"));
        }
        for (dest, src) in addr.sun_path.iter_mut().zip(bytes) {
            *dest = *src as _;
        }
        let result = unsafe {
            libc::connect(
                stream.as_raw_fd(),
                &addr as *const _ as *const libc::sockaddr,
                std::mem::size_of_val(&addr) as _,
            )
        };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EINPROGRESS) {
                return Err(error);
            }
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            let ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(i32::MAX as u128) as i32;
            if unsafe { libc::poll(&mut poll, 1, ms) } <= 0 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if let Some(error) = stream.take_error()? {
                return Err(error);
            }
        }
        stream.set_nonblocking(false)?;
        Ok(stream)
    }
    #[cfg(windows)]
    loop {
        match Stream::open(&endpoint.0) {
            Ok(file) => return Ok(file),
            Err(error) if error.raw_os_error() == Some(231) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(error) => return Err(error),
        }
    }
}

struct PendingAttach {
    done: mpsc::Sender<Result<TerminalSnapshot, ClientError>>,
    snapshot: Option<TerminalSnapshot>,
    queue: Arc<Frames>,
    subscriber: Arc<AtomicU64>,
}
#[derive(Default)]
struct FrameState {
    frames: VecDeque<TerminalFrame>,
    bytes: usize,
    closed: bool,
    output: Vec<u8>,
    sink: Option<Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>>,
}
#[derive(Default)]
struct Frames {
    remote: bool,
    state: Mutex<FrameState>,
    ready: Condvar,
}
impl Frames {
    fn frame_bytes(frame: &TerminalFrame) -> usize {
        match frame {
            TerminalFrame::Output { bytes, .. } => bytes.len(),
            TerminalFrame::Graphics { graphics, .. } => graphics.byte_len(),
            TerminalFrame::RawStaticGraphics { raw, .. } => raw.byte_len(),
            TerminalFrame::Resized { .. }
            | TerminalFrame::GraphicsSync { .. }
            | TerminalFrame::Resync => 0,
        }
    }
    fn push(&self, frame: TerminalFrame) {
        let sink = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return;
            }
            if let Some(sink) = state.sink.clone() {
                Some(sink)
            } else {
                let size = Self::frame_bytes(&frame);
                if state.frames.len()
                    >= if self.remote {
                        REMOTE_TERMINAL_QUEUE_CAPACITY
                    } else {
                        TERMINAL_QUEUE_CAPACITY
                    }
                    || state.bytes.saturating_add(size) > TERMINAL_QUEUE_MAX_BYTES
                {
                    state.frames.clear();
                    state.bytes = 0;
                    state.output.clear();
                    state.frames.push_back(TerminalFrame::Resync);
                    state.closed = true;
                } else {
                    state.bytes += size;
                    state.frames.push_back(frame);
                }
                self.ready.notify_all();
                return;
            }
        };
        if let Some(sink) = sink {
            let resync = matches!(frame, TerminalFrame::Resync);
            if !sink(Some(frame)) || resync {
                let mut state = self.state.lock().unwrap();
                state.closed = true;
                state.sink = None;
            }
        }
    }
    fn close(&self) {
        let sink = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.sink.take()
        };
        self.ready.notify_all();
        if let Some(sink) = sink {
            let _ = sink(None);
        }
    }
}
struct Subscription {
    queue: Arc<Frames>,
    owner: Weak<SocketTransport>,
    id: u64,
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.queue.close();
        if let Some(owner) = self.owner.upgrade() {
            owner.frames.lock().unwrap().remove(&self.id);
            owner.snapshot_streams.lock().unwrap().remove(&self.id);
            let _ = owner.send(wire::numbered(wire::DETACH, self.id));
        }
    }
}
impl TerminalSubscription for Subscription {
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        let queue = self.queue.clone();
        Arc::new(move || queue.close())
    }
    fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
        let mut state = self.queue.state.lock().unwrap();
        loop {
            if let Some(frame) = state.frames.pop_front() {
                state.bytes = state.bytes.saturating_sub(Frames::frame_bytes(&frame));
                return Ok(frame);
            }
            if state.closed {
                return Err(ClientError::msg("terminal connection closed"));
            }
            state = self.queue.ready.wait(state).unwrap();
        }
    }
    fn install_sink(&mut self, sink: crate::protocol::terminal::FrameSink) -> bool {
        let sink: Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync> = Arc::from(sink);
        let mut state = self.queue.state.lock().unwrap();
        while let Some(frame) = state.frames.pop_front() {
            state.bytes = state.bytes.saturating_sub(Frames::frame_bytes(&frame));
            if !sink(Some(frame)) {
                state.closed = true;
                return true;
            }
        }
        if state.closed {
            let _ = sink(None);
        } else {
            state.sink = Some(sink);
        }
        true
    }
}

#[cfg(test)]
type DisconnectLogObserver = Arc<dyn Fn(log::Level, String) + Send + Sync>;

pub struct SocketTransport {
    write: mpsc::SyncSender<Frame>,
    next: AtomicU64,
    one_way: Mutex<()>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Response, ClientError>>>>,
    attaching: Mutex<HashMap<u64, PendingAttach>>,
    snapshot_streams: Mutex<HashMap<u64, SnapshotStreamSink>>,
    #[cfg(test)]
    snapshot_stream_limits: Mutex<(usize, usize)>,
    frames: Mutex<HashMap<u64, Weak<Frames>>>,
    events: tokio::sync::broadcast::Sender<wire::Event>,
    launch_resume_report: Mutex<Option<AutoResumeReport>>,
    observer: Mutex<Option<Weak<dyn TerminalLifecycle>>>,
    closed: AtomicBool,
    intentional_close: AtomicBool,
    #[cfg(test)]
    disconnect_log_observer: Mutex<Option<DisconnectLogObserver>>,
    timeout: Duration,
    interrupt: Stream,
    pub welcome: wire::Welcome,
    own: Weak<Self>,
}
impl SocketTransport {
    pub fn connect(endpoint: &IpcEndpoint, hello: wire::Hello) -> Result<Arc<Self>, ConnectError> {
        Self::connect_with_timeout(endpoint, hello, REQUEST_TIMEOUT)
    }
    pub fn connect_with_timeout(
        endpoint: &IpcEndpoint,
        hello: wire::Hello,
        timeout: Duration,
    ) -> Result<Arc<Self>, ConnectError> {
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut stream = open(endpoint, deadline).map_err(io_error)?;
        #[cfg(windows)]
        stream.set_timeout(Some(deadline.saturating_duration_since(Instant::now())));
        #[cfg(unix)]
        {
            stream
                .set_read_timeout(Some(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .max(Duration::from_millis(1)),
                ))
                .map_err(io_error)?;
            stream
                .set_write_timeout(Some(Duration::from_millis(500)))
                .map_err(io_error)?;
        }
        Frame::json(wire::HELLO, &hello)
            .and_then(|frame| frame.write(&mut stream))
            .map_err(io_error)?;
        let frame = Frame::read(&mut stream).map_err(io_error)?;
        let welcome: wire::Welcome = frame
            .decode()
            .map_err(|error| ConnectError::Protocol(error.to_string()))?;
        if frame.kind == wire::MISMATCH {
            return Err(ConnectError::Mismatch(welcome));
        }
        if frame.kind != wire::WELCOME {
            return Err(ConnectError::Protocol("invalid runnerd handshake".into()));
        }
        #[cfg(windows)]
        stream.set_timeout(None);
        #[cfg(unix)]
        {
            stream.set_read_timeout(None).map_err(io_error)?;
            stream.set_write_timeout(Some(timeout)).map_err(io_error)?;
        }
        let writer = stream.try_clone().map_err(io_error)?;
        #[cfg(windows)]
        let writer = writer.with_timeout(timeout);
        let interrupt = stream.try_clone().map_err(io_error)?;
        let (write, requests) = mpsc::sync_channel(256);
        let (events, _) = tokio::sync::broadcast::channel(8192);
        let transport = Arc::new_cyclic(|own| Self {
            write,
            next: AtomicU64::new(1),
            one_way: Mutex::default(),
            pending: Mutex::default(),
            attaching: Mutex::default(),
            snapshot_streams: Mutex::default(),
            #[cfg(test)]
            snapshot_stream_limits: Mutex::new((
                SNAPSHOT_STREAM_RAM_LIMIT,
                SNAPSHOT_STREAM_MAX_STAGED_BYTES,
            )),
            frames: Mutex::default(),
            events,
            launch_resume_report: Mutex::default(),
            observer: Mutex::default(),
            closed: AtomicBool::new(false),
            intentional_close: AtomicBool::new(false),
            #[cfg(test)]
            disconnect_log_observer: Mutex::default(),
            timeout,
            interrupt,
            welcome,
            own: own.clone(),
        });
        let weak = Arc::downgrade(&transport);
        std::thread::Builder::new()
            .name("runnerd-reader".into())
            .spawn(move || {
                let mut reader = stream;
                loop {
                    let frame = Frame::read(&mut reader);
                    let Some(owner) = weak.upgrade() else {
                        break;
                    };
                    match frame.and_then(|frame| owner.receive(frame)) {
                        Ok(()) => (),
                        Err(error) => {
                            owner.disconnect("reader", &error.to_string());
                            break;
                        }
                    }
                }
            })
            .map_err(io_error)?;
        let weak = Arc::downgrade(&transport);
        std::thread::Builder::new()
            .name("runnerd-writer".into())
            .spawn(move || {
                let mut writer = writer;
                while let Ok(frame) = requests.recv() {
                    if let Err(error) = frame.write(&mut writer) {
                        if let Some(owner) = weak.upgrade() {
                            owner.disconnect("writer", &error.to_string());
                        }
                        break;
                    }
                }
            })
            .map_err(io_error)?;
        let weak = Arc::downgrade(&transport);
        let mut lifecycle = transport.events.subscribe();
        std::thread::Builder::new()
            .name("runnerd-lifecycle".into())
            .spawn(move || loop {
                let received = lifecycle.blocking_recv();
                let Some(owner) = weak.upgrade() else {
                    break;
                };
                let event = match received {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                };
                if let Some(event) = event.event {
                    let observer = owner
                        .observer
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(Weak::upgrade);
                    if let Some(observer) = observer {
                        observer.event(event);
                    }
                }
            })
            .map_err(io_error)?;
        Ok(transport)
    }
    pub fn client(self: &Arc<Self>) -> DaemonClient {
        DaemonClient::new(self.clone())
    }
    pub fn launch_resume_report(&self) -> Option<AutoResumeReport> {
        self.launch_resume_report.lock().unwrap().clone()
    }
    pub fn event_stream(&self) -> tokio::sync::broadcast::Receiver<wire::Event> {
        self.events.subscribe()
    }
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    pub(crate) fn mark_intentional_close(&self) {
        self.intentional_close.store(true, Ordering::Release);
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn interrupt_for_test(&self) {
        interrupt(&self.interrupt);
    }
    fn send(&self, frame: Frame) -> Result<(), ClientError> {
        if self.is_closed() {
            return Err(ClientError::msg("runnerd connection closed"));
        }
        frame
            .check_size()
            .map_err(|error| ClientError::msg(format!("request too large for runnerd: {error}")))?;
        self.write
            .try_send(frame)
            .map_err(|error| ClientError::msg(format!("runnerd writer: {error}")))
    }
    pub fn shutdown(&self, stop_sessions: bool) -> Result<(), ClientError> {
        self.send_shutdown(wire::Shutdown {
            stop_sessions,
            takeover: false,
        })
    }
    pub fn take_over(&self) -> Result<(), ClientError> {
        self.send_shutdown(wire::Shutdown {
            stop_sessions: true,
            takeover: true,
        })
    }
    fn send_shutdown(&self, shutdown: wire::Shutdown) -> Result<(), ClientError> {
        let mut frame = Frame::json(wire::SHUTDOWN, &shutdown).map_err(client_error)?;
        if shutdown.stop_sessions {
            self.intentional_close.store(true, Ordering::Release);
        }
        let deadline = Instant::now() + self.timeout;
        loop {
            if self.is_closed() {
                return Err(ClientError::msg("runnerd connection closed"));
            }
            match self.write.try_send(frame) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Full(queued)) if Instant::now() < deadline => {
                    frame = queued;
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => {
                    return Err(ClientError::msg(format!(
                        "runnerd shutdown writer: {error}"
                    )))
                }
            }
        }
    }
    fn disconnect(&self, source: &'static str, reason: &str) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        if !self.intentional_close.load(Ordering::Acquire) {
            let message = format!(
                "runnerd socket disconnected (source={source}, pid={}): {reason}",
                self.welcome.pid
            );
            log::warn!("{message}");
            #[cfg(test)]
            if let Some(observer) = self.disconnect_log_observer.lock().unwrap().as_ref() {
                observer(log::Level::Warn, message);
            }
        }
        interrupt(&self.interrupt);
        for (_, pending) in self.pending.lock().unwrap().drain() {
            let _ = pending.send(Err(ClientError::msg(reason)));
        }
        for (_, pending) in self.attaching.lock().unwrap().drain() {
            let _ = pending.done.send(Err(ClientError::msg(reason)));
        }
        for (_, sink) in self.snapshot_streams.lock().unwrap().drain() {
            sink.fail(reason);
        }
        for (_, queue) in self.frames.lock().unwrap().drain() {
            if let Some(queue) = queue.upgrade() {
                queue.close();
            }
        }
        let _ = self.events.send(wire::Event {
            event: Some(ClientEvent {
                name: "daemon/disconnected".into(),
                payload: serde_json::json!({"message":reason}),
            }),
            lagged: None,
        });
    }
    fn receive(&self, frame: Frame) -> io::Result<()> {
        match frame.kind {
            wire::REQUEST_ERROR => {
                let error: wire::RequestError = frame.decode()?;
                if let Some(pending) = self.pending.lock().unwrap().remove(&error.id) {
                    let _ = pending.send(Err(ClientError::msg(error.message)));
                }
            }
            wire::RESPONSE => {
                let reply: wire::Reply = frame
                    .decode()
                    .map_err(|_| wire::invalid(wire::PROTOCOL_MISMATCH))?;
                if let Some(pending) = self.pending.lock().unwrap().remove(&reply.id) {
                    let _ = pending.send(Ok(reply.response));
                }
            }
            wire::EVENT => {
                let event: wire::Event = frame.decode()?;
                if let Some(report) = event
                    .event
                    .as_ref()
                    .filter(|event| event.name == "daemon/launch-resumed")
                {
                    *self.launch_resume_report.lock().unwrap() =
                        serde_json::from_value(report.payload.clone()).ok();
                }
                let _ = self.events.send(event);
            }
            wire::ATTACH_ERROR => {
                let mut binary = Binary(&frame.payload);
                let id = binary.u64()?;
                if let Some(pending) = self.attaching.lock().unwrap().remove(&id) {
                    let _ = pending
                        .done
                        .send(Err(ClientError::msg(String::from_utf8_lossy(binary.0))));
                }
            }
            wire::SNAPSHOT_ERROR => {
                let mut binary = Binary(&frame.payload);
                let id = binary.u64()?;
                let message = String::from_utf8_lossy(binary.0).into_owned();
                if let Some(sink) = self.snapshot_streams.lock().unwrap().remove(&id) {
                    sink.fail(message.clone());
                }
                if let Some(pending) = self.attaching.lock().unwrap().remove(&id) {
                    let _ = pending.done.send(Err(ClientError::msg(message)));
                }
                if let Some(queue) = self
                    .frames
                    .lock()
                    .unwrap()
                    .remove(&id)
                    .and_then(|weak| weak.upgrade())
                {
                    queue.close();
                }
            }
            wire::SNAPSHOT => {
                let mut binary = Binary(&frame.payload);
                let id = binary.u64()?;
                let subscriber = binary.u64()?;
                let seq = binary.u64()?;
                let activity = match binary.take(1)?[0] {
                    0 => None,
                    1 => Some(crate::protocol::terminal::TerminalSnapshotActivity {
                        output_seq: binary.u64()?,
                        tui_ready_seq: binary.u64()?,
                        first_paint_seq: binary.u64()?,
                        paint_seq: binary.u64()?,
                    }),
                    _ => return Err(wire::invalid("invalid snapshot activity tag")),
                };
                let format_byte = binary.take(1)?[0];
                let unavailable = (format_byte & 0x80) != 0;
                let format = match format_byte & 0x7f {
                    0 => crate::protocol::terminal::SnapshotFormat::Vt,
                    1 => crate::protocol::terminal::SnapshotFormat::GhosttyBinary,
                    _ => return Err(wire::invalid("invalid snapshot format tag")),
                };
                let cols = binary.u16()?;
                let rows = binary.u16()?;
                let cell_width = binary.u16()?;
                let cell_height = binary.u16()?;
                let unfinished_len = binary.u64()? as usize;
                let preceding_char = char::from_u32(binary.u32()?);
                let meta: wire::SnapshotHeaderMeta = serde_json::from_slice(binary.0)?;
                let mut attaching = self.attaching.lock().unwrap();
                if format == crate::protocol::terminal::SnapshotFormat::GhosttyBinary
                    && !unavailable
                {
                    if let Some(pending) = attaching.remove(&id) {
                        pending.subscriber.store(subscriber, Ordering::Relaxed);
                        #[cfg(test)]
                        let (ram_limit, max_staged_bytes) =
                            *self.snapshot_stream_limits.lock().unwrap();
                        #[cfg(test)]
                        let (sink, stream) = SnapshotStream::staged(ram_limit, max_staged_bytes);
                        #[cfg(not(test))]
                        let (sink, stream) = SnapshotStream::new_staged();
                        self.snapshot_streams.lock().unwrap().insert(id, sink);
                        self.frames
                            .lock()
                            .unwrap()
                            .insert(id, Arc::downgrade(&pending.queue));
                        let _ = pending.done.send(Ok(TerminalSnapshot {
                            seq,
                            activity,
                            format,
                            unavailable,
                            cols,
                            rows,
                            cell_width,
                            cell_height,
                            title_stack: meta.title_stack,
                            bytes: Vec::new(),
                            stream: Some(stream),
                            unfinished_len,
                            preceding_char,
                            controller: meta.controller,
                            graphics_owner: meta.graphics_owner,
                            remote_graphics: meta.remote_graphics,
                        }));
                    }
                } else if let Some(pending) = attaching.get_mut(&id) {
                    pending.subscriber.store(subscriber, Ordering::Relaxed);
                    pending.snapshot = Some(TerminalSnapshot {
                        seq,
                        activity,
                        format,
                        unavailable,
                        cols,
                        rows,
                        cell_width,
                        cell_height,
                        title_stack: meta.title_stack,
                        bytes: Vec::new(),
                        stream: None,
                        unfinished_len,
                        preceding_char,
                        controller: meta.controller,
                        graphics_owner: meta.graphics_owner,
                        remote_graphics: meta.remote_graphics,
                    });
                }
            }
            wire::SNAPSHOT_DATA => {
                let mut binary = Binary(&frame.payload);
                let id = binary.u64()?;
                let last = binary.take(1)?[0] != 0;
                let streamed = {
                    let mut streams = self.snapshot_streams.lock().unwrap();
                    if let Some(sink) = streams.get(&id) {
                        let send_ok = if binary.0.is_empty() {
                            true
                        } else {
                            sink.push(binary.0.to_vec())
                        };
                        if last && send_ok {
                            sink.finish();
                            streams.remove(&id);
                        } else if !send_ok {
                            streams.remove(&id);
                        }
                        true
                    } else {
                        false
                    }
                };
                if !streamed {
                    let mut attaching = self.attaching.lock().unwrap();
                    if let Some(pending) = attaching.get_mut(&id) {
                        let snapshot = pending
                            .snapshot
                            .as_mut()
                            .ok_or_else(|| wire::invalid("snapshot without header"))?;
                        snapshot.bytes.extend_from_slice(binary.0);
                        if last {
                            let pending = attaching.remove(&id).unwrap();
                            self.frames
                                .lock()
                                .unwrap()
                                .insert(id, Arc::downgrade(&pending.queue));
                            let _ = pending.done.send(Ok(pending.snapshot.unwrap()));
                        }
                    }
                }
            }
            wire::OUTPUT
            | wire::RESIZED
            | wire::RESYNC
            | wire::GRAPHICS_SYNC
            | wire::TERMINAL_GRAPHICS
            | wire::TERMINAL_CLOSED => {
                let mut binary = Binary(&frame.payload);
                let id = binary.u64()?;
                if frame.kind == wire::TERMINAL_CLOSED {
                    if let Some(sink) = self.snapshot_streams.lock().unwrap().remove(&id) {
                        sink.fail("terminal connection closed");
                    }
                }
                let queue = if frame.kind == wire::TERMINAL_CLOSED {
                    self.frames
                        .lock()
                        .unwrap()
                        .remove(&id)
                        .and_then(|weak| weak.upgrade())
                } else {
                    self.frames.lock().unwrap().get(&id).and_then(Weak::upgrade)
                };
                if let Some(queue) = queue {
                    match frame.kind {
                        wire::OUTPUT => {
                            let seq = binary.u64()?;
                            let last = binary.take(1)?[0] != 0;
                            let mut state = queue.state.lock().unwrap();
                            if !state.closed {
                                if state.output.len() + binary.0.len() > wire::MAX_FRAME {
                                    return Err(wire::invalid("output too large"));
                                }
                                state.output.extend_from_slice(binary.0);
                                if last {
                                    let bytes = std::mem::take(&mut state.output);
                                    #[cfg(all(unix, feature = "test-support"))]
                                    if bytes.windows(3).any(|s| s == b"\x1b_G") {
                                        graphics_bench::mark("socket", seq);
                                        graphics_bench::marker(seq, &bytes);
                                    }
                                    drop(state);
                                    queue.push(TerminalFrame::Output {
                                        seq,
                                        bytes: bytes.into(),
                                    });
                                }
                            }
                        }
                        wire::RESIZED => {
                            queue.push(TerminalFrame::Resized {
                                seq: binary.u64()?,
                                cols: binary.u16()?,
                                rows: binary.u16()?,
                                cell_width: binary.u16()?,
                                cell_height: binary.u16()?,
                                controller: serde_json::from_slice(binary.0)?,
                            });
                        }
                        wire::GRAPHICS_SYNC => queue.push(TerminalFrame::GraphicsSync {
                            fence_id: binary.u64()?,
                            report_cursor: binary.take(1)?[0] != 0,
                        }),
                        wire::TERMINAL_GRAPHICS => {
                            let (seq, graphics) = wire::decode_terminal_graphics(&mut binary)?;
                            queue.push(TerminalFrame::Graphics { seq, graphics });
                        }
                        wire::RESYNC => queue.push(TerminalFrame::Resync),
                        _ => queue.close(),
                    }
                }
            }
            _ => return Err(wire::invalid("unknown runnerd frame")),
        }
        Ok(())
    }
}
fn client_error(error: impl std::fmt::Display) -> ClientError {
    ClientError::msg(error.to_string())
}
fn interrupt(stream: &Stream) {
    #[cfg(unix)]
    let _ = stream.shutdown(std::net::Shutdown::Both);
    #[cfg(windows)]
    {
        stream.interrupt();
    }
}
impl Drop for SocketTransport {
    fn drop(&mut self) {
        self.intentional_close.store(true, Ordering::Release);
        interrupt(&self.interrupt);
    }
}
pub fn request_path(request: &Request) -> Option<String> {
    match request {
        Request::files_list { root, .. }
        | Request::files_status { root }
        | Request::files_worktrees { root }
        | Request::files_index { root }
        | Request::files_read { root, .. }
        | Request::files_watch { root }
        | Request::files_unwatch { root }
        | Request::changes_commits { root, .. }
        | Request::changes_files { root, .. }
        | Request::changes_diff { root, .. }
        | Request::changes_branches { root }
        | Request::changes_set_viewed { root, .. } => Some(root.display().to_string()),
        Request::files_set_root {
            path: Some(path), ..
        } => Some(path.display().to_string()),
        Request::worktree_default_base { dir }
        | Request::worktree_check { dir, .. }
        | Request::worktree_create { dir, .. }
        | Request::worktree_list { dir }
        | Request::worktree_remove { dir, .. } => Some(dir.display().to_string()),
        Request::worktree_checkout { cwd, .. } => Some(cwd.display().to_string()),
        Request::project_create { cwd, .. } | Request::project_create_checked { cwd, .. } => {
            crate::protocol::project::normalize_optional_cwd(cwd.clone())
        }
        Request::project_update { cwd, .. } | Request::project_update_checked { cwd, .. } => {
            crate::protocol::project::normalize_optional_cwd(cwd.set_path().map(str::to_owned))
        }
        Request::session_start_direct { cwd: Some(cwd), .. }
        | Request::session_start_direct_with_speed { cwd: Some(cwd), .. }
        | Request::session_start_runtime_with_speed { cwd: Some(cwd), .. }
        | Request::session_start_shell_in { cwd: Some(cwd), .. } => Some(cwd.clone()),
        Request::session_start_chat { args } | Request::session_start_chat_with_target { args } => {
            args.cwd.clone()
        }
        Request::session_start_scoped { args } => args.cwd.clone(),
        Request::mission_start_impl_with_size { input, .. } => input.cwd.clone(),
        _ => None,
    }
}

pub fn request_timeout_message(method: &str, path: Option<&str>, timeout: Duration) -> String {
    let ms = timeout.as_millis();
    match path {
        Some(path) => format!("request {method} timed out after {ms} ms for {path}"),
        None => format!("request {method} timed out after {ms} ms"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchedCallError {
    PreDispatch(ClientError),
    PostDispatch(ClientError),
}

impl SocketTransport {
    /// Like `Transport::call`, but distinguishes pre-dispatch failures (oversize frame,
    /// transport already closed, writer queue unavailable) from post-dispatch failures
    /// (timeout, disconnect, undecodable reply, or daemon request error after queueing).
    pub fn call_checked(&self, request: Request) -> Result<Response, DispatchedCallError> {
        let timeout = request_timeout(&request, self.timeout);
        let method = request.method_name();
        let path = request_path(&request);
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let frame = Frame::json(wire::REQUEST, &wire::Call { id, request })
            .map_err(client_error)
            .map_err(DispatchedCallError::PreDispatch)?;
        let (done, result) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, done);
        if let Err(error) = self.send(frame) {
            self.pending.lock().unwrap().remove(&id);
            return Err(DispatchedCallError::PreDispatch(error));
        }
        let response = match timeout {
            Some(timeout) => match result.recv_timeout(timeout) {
                Ok(inner) => inner.map_err(DispatchedCallError::PostDispatch),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    Err(DispatchedCallError::PostDispatch(match path.as_deref() {
                        Some(path) => {
                            ClientError::msg(request_timeout_message(method, Some(path), timeout))
                        }
                        None => ClientError::msg("runnerd request deadline exceeded"),
                    }))
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    Err(DispatchedCallError::PostDispatch(ClientError::msg(
                        "runnerd connection closed",
                    )))
                }
            },
            None => match result.recv() {
                Ok(inner) => inner.map_err(DispatchedCallError::PostDispatch),
                Err(_) => Err(DispatchedCallError::PostDispatch(ClientError::msg(
                    "runnerd connection closed",
                ))),
            },
        };
        self.pending.lock().unwrap().remove(&id);
        response
    }
}

impl Transport for SocketTransport {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        let is_remote_paste = matches!(request, Request::remote_terminal_paste_files { .. });
        let is_remote_mission_post =
            matches!(request, Request::remote_mission_post_attachments { .. });
        self.call_checked(request).map_err(|error| match error {
            DispatchedCallError::PreDispatch(err) => err,
            DispatchedCallError::PostDispatch(err) => {
                if is_remote_paste && err.upload_error().is_none() {
                    ClientError::upload(crate::attachments::RemoteUploadError::PasteUnconfirmed)
                } else if is_remote_mission_post && err.upload_error().is_none() {
                    ClientError::upload(crate::attachments::RemoteUploadError::PostUnconfirmed)
                } else {
                    err
                }
            }
        })
    }
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        Box::new(Events(self.events.subscribe()))
    }
    fn observe_terminals(&self, observer: Weak<dyn TerminalLifecycle>) {
        *self.observer.lock().unwrap() = Some(observer);
    }
    fn attach(&self, session_id: &str) -> Result<TerminalAttachment, ClientError> {
        self.attach_terminal(session_id, None, true, 0)
    }
    fn attach_with_graphics(
        &self,
        session_id: &str,
        claim_graphics: bool,
        replaces_subscriber: u64,
    ) -> Result<TerminalAttachment, ClientError> {
        self.attach_terminal(session_id, None, claim_graphics, replaces_subscriber)
    }
    fn attach_remote(
        &self,
        config: crate::remote::RemoteTerminal,
    ) -> Result<TerminalAttachment, ClientError> {
        self.attach_terminal(&config.address(), Some(&config), false, 0)
    }
    fn input(&self, session_id: &str, bytes: &[u8]) -> Result<(), ClientError> {
        let prefix = wire::session_payload(session_id).map_err(client_error)?;
        let chunk_cap = wire::TERMINAL_CHUNK
            .checked_sub(prefix.len())
            .filter(|&n| n > 0)
            .ok_or_else(|| ClientError::msg("session id exceeds terminal chunk size"))?;
        let _ordered = self.one_way.lock().unwrap();
        for chunk in bytes.chunks(chunk_cap) {
            let mut payload = prefix.clone();
            payload.extend_from_slice(chunk);
            self.send(Frame {
                kind: wire::INPUT,
                payload,
            })?;
        }
        Ok(())
    }
    fn typed_input(
        &self,
        session_id: &str,
        input: InputEvent,
        bytes: &[u8],
    ) -> Result<(), ClientError> {
        if matches!(input, InputEvent::Composing { .. }) {
            return Err(ClientError::msg(
                "composition events must use terminal_observe_input",
            ));
        }
        let frame = wire::typed_input(session_id, &input, bytes).map_err(client_error)?;
        let _ordered = self.one_way.lock().unwrap();
        self.send(frame)
    }
    fn resize(
        &self,
        session_id: &str,
        subscriber: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) {
        let _ordered = self.one_way.lock().unwrap();
        if let Ok(mut payload) = wire::session_payload(session_id) {
            payload.extend_from_slice(&subscriber.to_le_bytes());
            payload.extend_from_slice(&cols.to_le_bytes());
            payload.extend_from_slice(&rows.to_le_bytes());
            payload.extend_from_slice(&cell_width.to_le_bytes());
            payload.extend_from_slice(&cell_height.to_le_bytes());
            if let Err(error) = self.send(Frame {
                kind: wire::RESIZE,
                payload,
            }) {
                let _ = self.events.send(wire::Event {
                    event: Some(ClientEvent { name: "session/input-error".into(), payload: serde_json::json!({"session_id": session_id, "message": error.to_string()}) }), lagged: None,
                });
            }
        }
    }
    fn graphics_ack(&self, session_id: &str, ack: GraphicsAck) {
        if let Ok(mut payload) = wire::session_payload(session_id) {
            payload.extend_from_slice(&ack.subscriber_id.to_le_bytes());
            payload.extend_from_slice(&ack.fence_id.to_le_bytes());
            payload.push(u8::from(ack.cursor_advance.is_some()));
            if let Some((rows, col)) = ack.cursor_advance {
                payload.extend_from_slice(&rows.to_le_bytes());
                payload.extend_from_slice(&col.to_le_bytes());
            }
            payload.extend(ack.reply_bytes);
            let _ = self.send(Frame {
                kind: wire::GRAPHICS_ACK,
                payload,
            });
        }
    }
}
impl SocketTransport {
    fn attach_terminal(
        &self,
        session_id: &str,
        config: Option<&crate::remote::RemoteTerminal>,
        claim_graphics: bool,
        replaces_subscriber: u64,
    ) -> Result<TerminalAttachment, ClientError> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (done, result) = mpsc::channel();
        let queue = Arc::new(Frames {
            remote: config.is_some(),
            ..Default::default()
        });
        let subscriber = Arc::new(AtomicU64::new(0));
        self.attaching.lock().unwrap().insert(
            id,
            PendingAttach {
                done,
                snapshot: None,
                queue: queue.clone(),
                subscriber: subscriber.clone(),
            },
        );
        let mut frame = wire::numbered(wire::ATTACH, id);
        frame
            .payload
            .extend(wire::session_payload(session_id).map_err(client_error)?);
        if let Some(config) = config {
            frame.payload.extend(
                serde_json::to_vec(config).map_err(|_| {
                    ClientError::msg("Could not encode remote terminal configuration")
                })?,
            );
        } else {
            frame.payload.push(u8::from(claim_graphics));
            frame
                .payload
                .extend_from_slice(&replaces_subscriber.to_le_bytes());
        }
        let snapshot = self.send(frame).and_then(|()| {
            result
                .recv_timeout(if config.is_some() {
                    self.timeout.max(REMOTE_REQUEST_TIMEOUT)
                } else {
                    self.timeout
                })
                .map_err(|_| ClientError::msg("runnerd attach deadline exceeded"))?
        });
        self.attaching.lock().unwrap().remove(&id);
        match snapshot {
            Ok(snapshot) => Ok(TerminalAttachment {
                subscriber_id: subscriber.load(Ordering::Relaxed),
                snapshot,
                frames: Box::new(Subscription {
                    queue,
                    owner: self.own.clone(),
                    id,
                }),
            }),
            Err(error) => {
                self.snapshot_streams.lock().unwrap().remove(&id);
                self.frames.lock().unwrap().remove(&id);
                let _ = self.send(wire::numbered(wire::DETACH, id));
                Err(error)
            }
        }
    }
}
struct Events(tokio::sync::broadcast::Receiver<wire::Event>);
impl EventSubscription for Events {
    fn recv(
        &mut self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
    > {
        Box::pin(async move {
            match self.0.recv().await {
                Ok(event) => match event.event {
                    Some(event) => Ok(event),
                    None => Err(EventError::Lagged(event.lagged.unwrap_or(0))),
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                    Err(EventError::Lagged(count))
                }
                Err(_) => Err(EventError::Closed),
            }
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn typed_input_writer_rejects_atomically_when_full_closed_or_invalid() {
        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            stream
        });
        let socket = SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap();
        let mut peer = peer.join().unwrap();
        peer.set_read_timeout(Some(REQUEST_TIMEOUT)).unwrap();
        for len in [
            wire::TERMINAL_CHUNK - 2,
            wire::TERMINAL_CHUNK - 1,
            wire::TERMINAL_CHUNK,
        ] {
            assert!(socket.input(&"a".repeat(len), b"x").is_err());
        }
        let paste = || InputEvent::Paste { text: "x".into() };
        assert!(socket
            .typed_input("s", InputEvent::Composing { composing: true }, b"x")
            .is_err());
        assert!(socket
            .typed_input("s", paste(), &vec![0; wire::MAX_FRAME])
            .is_err());

        // Leave the peer unread until the socket buffer and writer queue fill.
        let bytes = vec![1; wire::TERMINAL_CHUNK + 1];
        let mut accepted = 0;
        loop {
            if let Err(error) = socket.typed_input("s", paste(), &bytes) {
                assert!(error.message.contains("full"), "{error}");
                break;
            }
            accepted += 1;
            assert!(accepted < 1024);
        }
        assert!(accepted > 0);
        for _ in 0..accepted {
            let frame = Frame::read(&mut peer).unwrap();
            assert_eq!(frame.kind, wire::TYPED_INPUT);
            let mut binary = Binary(&frame.payload);
            assert_eq!(binary.string().unwrap(), "s");
            assert_eq!(
                serde_json::from_slice::<InputEvent>(binary.input_event().unwrap()).unwrap(),
                paste()
            );
            assert_eq!(binary.0, bytes);
        }
        socket.input("s", b"end").unwrap();
        assert_eq!(Frame::read(&mut peer).unwrap().kind, wire::INPUT);
        socket.disconnect("reader", "fixture closed");
        assert!(socket.typed_input("s", paste(), b"x").is_err());
    }

    #[test]
    fn oversized_request_fails_without_disconnecting_or_queueing() {
        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let (close, closing) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(matches!(call.request, Request::app_version {}));
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: call.id,
                    response: Response::app_version(Ok("fixture".into())),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            closing.recv_timeout(REQUEST_TIMEOUT).unwrap();
        });
        let socket = SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap();
        let mut events = socket.event_stream();
        let request = Request::node_rename {
            id: "node".into(),
            name: "x".repeat(wire::MAX_FRAME),
        };
        let error = socket.call(request).unwrap_err();
        assert_eq!(
            error.message,
            "request too large for runnerd: frame too large (64.0 MB, limit 64 MB)"
        );
        assert!(socket.pending.lock().unwrap().is_empty());
        assert!(!socket.is_closed());
        assert_eq!(socket.client().app_version().unwrap(), "fixture");
        assert!(!socket.is_closed());
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        close.send(()).unwrap();
        server.join().unwrap();
    }
    #[test]
    fn call_checked_distinguishes_pre_dispatch_from_post_dispatch_failures() {
        // Pre-dispatch: oversize frame fails without disconnecting, and post-close fails PreDispatch.
        // Post-dispatch: disconnect, undecodable reply, and timeout all return PostDispatch.
        for mode in ["disconnect", "undecodable", "timeout"] {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
                Frame::json(
                    wire::WELCOME,
                    &wire::Welcome {
                        exe_sha256: "hash".into(),
                        pid: 1,
                        started_at: "now".into(),
                        app_clients: 0,
                    },
                )
                .unwrap()
                .write(&mut stream)
                .unwrap();
                let _call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
                match mode {
                    "disconnect" => drop(stream),
                    "undecodable" => {
                        Frame {
                            kind: wire::RESPONSE,
                            payload: b"{not valid json".to_vec(),
                        }
                        .write(&mut stream)
                        .unwrap();
                        let _ = release_rx.recv_timeout(REQUEST_TIMEOUT);
                    }
                    "timeout" => {
                        let _ = release_rx.recv_timeout(REQUEST_TIMEOUT);
                    }
                    _ => unreachable!(),
                }
            });
            let timeout = if mode == "timeout" {
                Duration::from_millis(80)
            } else {
                REQUEST_TIMEOUT
            };
            let socket = SocketTransport::connect_with_timeout(
                &endpoint,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "test".into(),
                },
                timeout,
            )
            .unwrap();
            // Oversize request fails PreDispatch without closing the transport.
            let pre = socket.call_checked(Request::node_rename {
                id: "node".into(),
                name: "x".repeat(wire::MAX_FRAME),
            });
            assert!(
                matches!(pre, Err(DispatchedCallError::PreDispatch(_))),
                "mode={mode}: expected PreDispatch for oversize frame, got {pre:?}"
            );
            assert!(!socket.is_closed());

            // Dispatched request failing after send returns PostDispatch.
            let post = socket.call_checked(Request::app_version {});
            assert!(
                matches!(post, Err(DispatchedCallError::PostDispatch(_))),
                "mode={mode}: expected PostDispatch, got {post:?}"
            );
            let _ = release_tx.send(());
            server.join().unwrap();

            // Once closed, a subsequent request fails PreDispatch.
            if mode != "timeout" {
                assert!(socket.is_closed());
                let closed = socket.call_checked(Request::app_version {});
                assert!(
                    matches!(closed, Err(DispatchedCallError::PreDispatch(_))),
                    "mode={mode}: expected PreDispatch after close, got {closed:?}"
                );
            }
        }
    }

    #[test]
    fn remote_terminal_paste_files_maps_post_dispatch_ipc_loss_to_unconfirmed_and_preserves_pre_dispatch_and_host_errors(
    ) {
        use crate::attachments::{AttachmentSource, RemoteUploadError};
        use crate::protocol::Transport;

        let make_req = || Request::remote_terminal_paste_files {
            computer: "host".into(),
            session: "sess".into(),
            files: vec![AttachmentSource {
                path: "/tmp/shot.png".into(),
                name: "shot.png".into(),
                require_image: false,
            }],
        };

        // 1. Post-dispatch connection loss or undecodable reply maps to PasteUnconfirmed.
        for mode in ["disconnect", "undecodable", "request_error"] {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
                Frame::json(
                    wire::WELCOME,
                    &wire::Welcome {
                        exe_sha256: "hash".into(),
                        pid: 1,
                        started_at: "now".into(),
                        app_clients: 0,
                    },
                )
                .unwrap()
                .write(&mut stream)
                .unwrap();
                let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
                match mode {
                    "disconnect" => drop(stream),
                    "undecodable" => {
                        Frame {
                            kind: wire::RESPONSE,
                            payload: b"{bad json".to_vec(),
                        }
                        .write(&mut stream)
                        .unwrap();
                    }
                    "request_error" => {
                        Frame::json(
                            wire::REQUEST_ERROR,
                            &wire::RequestError {
                                id: call.id,
                                message: "runnerd request deadline exceeded".into(),
                            },
                        )
                        .unwrap()
                        .write(&mut stream)
                        .unwrap();
                    }
                    _ => unreachable!(),
                }
            });

            let socket = SocketTransport::connect_with_timeout(
                &endpoint,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "test".into(),
                },
                REQUEST_TIMEOUT,
            )
            .unwrap();
            let err = socket.call(make_req()).unwrap_err();
            assert_eq!(
                err.upload_error(),
                Some(&RemoteUploadError::PasteUnconfirmed),
                "mode={mode}: post-dispatch failure must map to PasteUnconfirmed, got {err:?}"
            );
            server.join().unwrap();

            // Pre-dispatch failure on an already-closed socket must NOT be mapped to PasteUnconfirmed.
            if mode != "request_error" {
                assert!(socket.is_closed());
                let pre = socket.call(make_req()).unwrap_err();
                assert_eq!(
                    pre.upload_error(),
                    None,
                    "mode={mode}: pre-dispatch failure after close must stay distinct: {pre:?}"
                );
            }
        }

        // 2. Explicit typed host refusal in Response preserves its exact RemoteUploadError.
        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: call.id,
                    response: Response::remote_terminal_paste_files(Err(ClientError::upload(
                        RemoteUploadError::HostBusy,
                    ))),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
        });
        let socket = SocketTransport::connect_with_timeout(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
            REQUEST_TIMEOUT,
        )
        .unwrap();
        let client = socket.client();
        let host_err = client
            .remote_terminal_paste_files(
                "host".into(),
                "sess".into(),
                vec![AttachmentSource {
                    path: "/tmp/shot.png".into(),
                    name: "shot.png".into(),
                    require_image: false,
                }],
            )
            .unwrap_err();
        assert_eq!(host_err.upload_error(), Some(&RemoteUploadError::HostBusy));
        server.join().unwrap();
    }

    #[test]
    fn remote_mission_post_attachments_maps_post_dispatch_ipc_loss_to_unconfirmed() {
        use crate::attachments::{AttachmentSource, RemoteUploadError};
        use crate::protocol::Transport;

        let make_req = || Request::remote_mission_post_attachments {
            computer: "host".into(),
            mission: "m1".into(),
            to: vec!["coder".into()],
            text: "check this".into(),
            files: vec![AttachmentSource {
                path: "/tmp/shot.png".into(),
                name: "shot.png".into(),
                require_image: false,
            }],
            op_id: "op-1".into(),
        };

        for mode in ["disconnect", "undecodable", "request_error"] {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
                Frame::json(
                    wire::WELCOME,
                    &wire::Welcome {
                        exe_sha256: "hash".into(),
                        pid: 1,
                        started_at: "now".into(),
                        app_clients: 0,
                    },
                )
                .unwrap()
                .write(&mut stream)
                .unwrap();
                let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
                match mode {
                    "disconnect" => drop(stream),
                    "undecodable" => {
                        Frame {
                            kind: wire::RESPONSE,
                            payload: b"{bad json".to_vec(),
                        }
                        .write(&mut stream)
                        .unwrap();
                    }
                    "request_error" => {
                        Frame::json(
                            wire::REQUEST_ERROR,
                            &wire::RequestError {
                                id: call.id,
                                message: "runnerd request deadline exceeded".into(),
                            },
                        )
                        .unwrap()
                        .write(&mut stream)
                        .unwrap();
                    }
                    _ => unreachable!(),
                }
            });

            let socket = SocketTransport::connect_with_timeout(
                &endpoint,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "test".into(),
                },
                REQUEST_TIMEOUT,
            )
            .unwrap();
            let err = socket.call(make_req()).unwrap_err();
            assert_eq!(
                err.upload_error(),
                Some(&RemoteUploadError::PostUnconfirmed),
                "mode={mode}: post-dispatch failure must map to PostUnconfirmed, got {err:?}"
            );
            server.join().unwrap();

            if mode != "request_error" {
                assert!(socket.is_closed());
                let pre = socket.call(make_req()).unwrap_err();
                assert_eq!(
                    pre.upload_error(),
                    None,
                    "mode={mode}: pre-dispatch failure after close must stay distinct: {pre:?}"
                );
            }
        }

        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: call.id,
                    response: Response::remote_mission_post_attachments(Err(ClientError::upload(
                        RemoteUploadError::HostBusy,
                    ))),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
        });
        let socket = SocketTransport::connect_with_timeout(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
            REQUEST_TIMEOUT,
        )
        .unwrap();
        let client = socket.client();
        let host_err = client
            .remote_mission_post_attachments(
                "host".into(),
                "m1".into(),
                vec!["coder".into()],
                "check this".into(),
                vec![AttachmentSource {
                    path: "/tmp/shot.png".into(),
                    name: "shot.png".into(),
                    require_image: false,
                }],
                "op-1".into(),
            )
            .unwrap_err();
        assert_eq!(host_err.upload_error(), Some(&RemoteUploadError::HostBusy));
        server.join().unwrap();
    }
    #[test]
    fn protocol_errors_reach_pending_calls_as_restart_messages() {
        for kind in [wire::REQUEST_ERROR, wire::RESPONSE] {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
                Frame::json(
                    wire::WELCOME,
                    &wire::Welcome {
                        exe_sha256: "hash".into(),
                        pid: 1,
                        started_at: "now".into(),
                        app_clients: 0,
                    },
                )
                .unwrap()
                .write(&mut stream)
                .unwrap();
                let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
                let payload = if kind == wire::REQUEST_ERROR {
                    serde_json::json!({"id": call.id, "message": wire::PROTOCOL_MISMATCH})
                } else {
                    serde_json::json!({"id": call.id, "response": {"future_operation": {}}})
                };
                Frame::json(kind, &payload)
                    .unwrap()
                    .write(&mut stream)
                    .unwrap();
            });
            let socket = SocketTransport::connect(
                &endpoint,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "test".into(),
                },
            )
            .unwrap();
            assert_eq!(
                socket.client().role_list().unwrap_err().message,
                wire::PROTOCOL_MISMATCH
            );
            server.join().unwrap();
        }
    }
    #[test]
    fn ordinary_non_fast_request_times_out_without_blocking_another_call() {
        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let (ready, started) = mpsc::channel();
        let (close, closing) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let first: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(matches!(first.request, Request::session_list { .. }));
            ready.send(()).unwrap();
            let second: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: second.id,
                    response: Response::app_version(Ok("fixture".into())),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            closing
                .recv_timeout(REQUEST_TIMEOUT + Duration::from_secs(5))
                .unwrap();
        });
        let socket = SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap();
        let first = socket.client();
        let call = std::thread::spawn(move || first.session_list("mission"));
        started.recv_timeout(Duration::from_secs(1)).unwrap();
        let version = socket.client().app_version();
        let result = call.join().unwrap();
        let _ = close.send(());
        server.join().unwrap();
        assert_eq!(version.unwrap(), "fixture");
        let error = result.unwrap_err();
        assert!(error.message.contains("deadline"), "{error:?}");
        assert!(socket.client().app_version().is_err());
    }
    #[test]
    fn path_bearing_request_client_timeout_names_path_1511() {
        let root = tempfile::tempdir().unwrap();
        let stalled = root.path().join("stalled-ssd");
        let endpoint = IpcEndpoint(root.path().join("runnerd-path-timeout.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let (close, closing) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            // Receive the path-bearing request and withhold any reply so the
            // client-side `SocketTransport` timeout fires first.
            let first: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(matches!(first.request, Request::files_read { .. }));
            let _ = closing.recv_timeout(Duration::from_secs(5));
        });
        let socket = SocketTransport::connect_with_timeout(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
            Duration::from_millis(80),
        )
        .unwrap();
        let err = socket
            .client()
            .files_read(&stalled, "README.md", false, None)
            .unwrap_err();
        let _ = close.send(());
        server.join().unwrap();
        assert!(err.message.contains("timed out"), "{err:?}");
        assert!(
            err.message.contains(&stalled.display().to_string()),
            "client timeout must name stalled path: {err:?}"
        );
    }
    #[test]
    fn slow_fork_response_outlives_ten_seconds() {
        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let (ready, started) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            Frame::read(&mut stream).unwrap();
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let fork: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(matches!(fork.request, Request::session_fork { .. }));
            ready.send(()).unwrap();
            let fast: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: fast.id,
                    response: Response::app_version(Ok("fixture".into())),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            std::thread::sleep(REQUEST_TIMEOUT + Duration::from_secs(1));
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: fork.id,
                    response: Response::session_fork(Ok(SpawnedSession {
                        id: "fork".into(),
                        mission_id: None,
                        role_id: None,
                        handle: "fixture".into(),
                        pid: None,
                    })),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
        });
        let socket = SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap();
        let client = socket.client();
        let fork = std::thread::spawn(move || client.session_fork("source", None, None, None));
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        let version = socket.client().app_version();
        let result = fork.join().unwrap();
        server.join().unwrap();
        assert_eq!(version.unwrap(), "fixture");
        assert_eq!(result.unwrap().id, "fork");
    }

    #[test]
    fn client_terminal_overflow_requests_resync() {
        let queue = Frames::default();
        for seq in 0..=TERMINAL_QUEUE_CAPACITY as u64 {
            queue.push(TerminalFrame::Output {
                seq,
                bytes: vec![42].into(),
            });
        }
        let mut state = queue.state.lock().unwrap();
        assert!(state.closed);
        assert_eq!(state.frames.len(), 1);
        assert!(matches!(
            state.frames.pop_front(),
            Some(TerminalFrame::Resync)
        ));
    }

    #[test]
    fn client_terminal_byte_overflow_requests_resync() {
        let queue = Frames::default();
        // 3 * 44 MiB = 132 MiB > 128 MiB cap, well below 64 frames.
        let chunk = 44 * 1024 * 1024;
        queue.push(TerminalFrame::Output {
            seq: 1,
            bytes: vec![0; chunk].into(),
        });
        queue.push(TerminalFrame::Output {
            seq: 2,
            bytes: vec![0; chunk].into(),
        });
        assert!(!queue.state.lock().unwrap().closed);
        queue.push(TerminalFrame::Output {
            seq: 3,
            bytes: vec![0; chunk].into(),
        });
        let mut state = queue.state.lock().unwrap();
        assert!(state.closed);
        assert_eq!(state.bytes, 0);
        assert_eq!(state.frames.len(), 1);
        assert!(matches!(
            state.frames.pop_front(),
            Some(TerminalFrame::Resync)
        ));
    }

    #[test]
    fn snapshot_header_round_trips_activity_provenance() {
        for (activity, format, unavailable) in [
            (
                Some(crate::protocol::terminal::TerminalSnapshotActivity {
                    output_seq: 52,
                    tui_ready_seq: 51,
                    first_paint_seq: 12,
                    paint_seq: 50,
                }),
                crate::protocol::terminal::SnapshotFormat::GhosttyBinary,
                false,
            ),
            (None, crate::protocol::terminal::SnapshotFormat::Vt, false),
            (
                None,
                crate::protocol::terminal::SnapshotFormat::GhosttyBinary,
                true,
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let expected = TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: false,
                seq: 55,
                format,
                unavailable,
                cols: 100,
                rows: 32,
                cell_width: 18,
                cell_height: 36,
                title_stack: vec![Some("first".into()), None, Some("top".into())],
                bytes: if unavailable {
                    Vec::new()
                } else {
                    b"hello".to_vec()
                },
                stream: None,
                unfinished_len: 0,
                preceding_char: Some('o'),
                activity,
                controller: crate::protocol::terminal::TerminalController::Desktop,
            };
            let sent = expected.clone();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
                Frame::json(
                    wire::WELCOME,
                    &wire::Welcome {
                        exe_sha256: "hash".into(),
                        pid: 1,
                        started_at: "now".into(),
                        app_clients: 0,
                    },
                )
                .unwrap()
                .write(&mut stream)
                .unwrap();
                let attach = Frame::read(&mut stream).unwrap();
                assert_eq!(attach.kind, wire::ATTACH);
                let mut binary = wire::Binary(&attach.payload);
                let id = binary.u64().unwrap();
                assert_eq!(binary.string().unwrap(), "session-1");
                wire::snapshot_header(id, 9, &sent)
                    .write(&mut stream)
                    .unwrap();
                let mut data = wire::numbered(wire::SNAPSHOT_DATA, id);
                data.payload.push(1);
                data.payload.extend_from_slice(&sent.bytes);
                data.write(&mut stream).unwrap();
                let _ = Frame::read(&mut stream);
            });
            let socket = SocketTransport::connect(
                &endpoint,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "test".into(),
                },
            )
            .unwrap();
            let mut attachment = socket.attach("session-1").unwrap();
            assert_eq!(attachment.subscriber_id, 9);
            assert_eq!(attachment.snapshot.unavailable, unavailable);
            assert_eq!(attachment.snapshot.seq, expected.seq);
            assert_eq!(attachment.snapshot.format, expected.format);
            assert_eq!(attachment.snapshot.cols, expected.cols);
            assert_eq!(attachment.snapshot.rows, expected.rows);
            assert_eq!(attachment.snapshot.cell_width, expected.cell_width);
            assert_eq!(attachment.snapshot.cell_height, expected.cell_height);
            assert_eq!(attachment.snapshot.title_stack, expected.title_stack);
            assert_eq!(
                attachment.snapshot.collect_bytes().unwrap(),
                expected.bytes.as_slice()
            );
            assert_eq!(attachment.snapshot.unfinished_len, expected.unfinished_len);
            assert_eq!(attachment.snapshot.preceding_char, expected.preceding_char);
            assert_eq!(attachment.snapshot.activity, expected.activity);
            assert_eq!(attachment.snapshot.controller, expected.controller);
            drop(attachment);
            drop(socket);
            server.join().unwrap();
        }
    }

    #[test]
    fn binary_snapshot_streams_past_max_frame_without_truncating() {
        use std::io::Read as _;

        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let total_bytes: usize = wire::MAX_FRAME + 2 * 1024 * 1024;
        let chunk_size = wire::TERMINAL_CHUNK - 17;
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let attach = Frame::read(&mut stream).unwrap();
            assert_eq!(attach.kind, wire::ATTACH);
            let mut binary = wire::Binary(&attach.payload);
            let id = binary.u64().unwrap();
            assert_eq!(binary.string().unwrap(), "big-session");
            let header = TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: false,
                seq: 1,
                activity: None,
                format: crate::protocol::terminal::SnapshotFormat::GhosttyBinary,
                unavailable: false,
                cols: 80,
                rows: 24,
                cell_width: 16,
                cell_height: 32,
                controller: crate::protocol::terminal::TerminalController::Desktop,
                title_stack: vec![Some("big".into())],
                bytes: Vec::new(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
            };
            wire::snapshot_header(id, 42, &header)
                .write(&mut stream)
                .unwrap();
            let chunk_buf = vec![0x5Au8; chunk_size];
            let mut sent = 0usize;
            while sent < total_bytes {
                let n = (total_bytes - sent).min(chunk_size);
                sent += n;
                let mut data = wire::numbered(wire::SNAPSHOT_DATA, id);
                data.payload.push(u8::from(sent == total_bytes));
                data.payload.extend_from_slice(&chunk_buf[..n]);
                data.write(&mut stream).unwrap();
            }
            let _ = Frame::read(&mut stream);
        });
        let socket = SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap();
        let mut attachment = socket.attach("big-session").unwrap();
        assert_eq!(attachment.snapshot.title_stack, vec![Some("big".into())]);
        let mut reader = attachment.snapshot.take_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let mut read_total = 0usize;
        loop {
            let n = reader.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            assert!(buf[..n].iter().all(|&b| b == 0x5A));
            read_total += n;
        }
        assert_eq!(read_total, total_bytes);
        drop(attachment);
        drop(socket);
        server.join().unwrap();
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[test]
    fn ordinary_requests_keep_their_deadlines_and_forks_cover_materialization() {
        let fast = Request::app_version {};
        let fork = Request::session_fork {
            source_session_id: "source".into(),
            title: None,
            cols: None,
            rows: None,
        };
        assert_eq!(
            request_timeout(&fast, REQUEST_TIMEOUT),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            request_timeout(&fast, Duration::from_millis(200)),
            Some(Duration::from_millis(200))
        );
        assert!(request_timeout(&fork, REQUEST_TIMEOUT).unwrap() > FORK_MATERIALIZE_TIMEOUT);
        let sign_out = Request::claude_account_action {
            action: ClaudeAccountAction::SignOut { id: "work".into() },
        };
        assert_eq!(
            request_timeout(&sign_out, REQUEST_TIMEOUT),
            Some(Duration::from_secs(45))
        );
        assert_eq!(
            request_timeout(&sign_out, Duration::from_secs(60)),
            Some(Duration::from_secs(60))
        );
        for ordinary in [
            Request::session_list {
                mission_id: "mission".into(),
            },
            Request::role_list {},
            Request::claude_account_action {
                action: ClaudeAccountAction::Login { id: "work".into() },
            },
            Request::claude_account_action {
                action: ClaudeAccountAction::Cancel { id: "work".into() },
            },
            Request::claude_account_action {
                action: ClaudeAccountAction::Remove { id: "work".into() },
            },
            Request::claude_account_action {
                action: ClaudeAccountAction::Refresh,
            },
            Request::node_rename {
                id: "node".into(),
                name: "renamed".into(),
            },
        ] {
            assert!(!ordinary.is_fast());
            assert_eq!(
                request_timeout(&ordinary, REQUEST_TIMEOUT),
                Some(REQUEST_TIMEOUT)
            );
            assert_eq!(
                request_timeout(&ordinary, Duration::from_millis(200)),
                Some(Duration::from_millis(200))
            );
            assert_eq!(
                request_timeout(&ordinary, Duration::from_secs(30)),
                Some(Duration::from_secs(30))
            );
        }
    }
}

#[cfg(all(test, unix))]
mod snapshot_stream_tests {
    use super::*;

    #[test]
    fn streamed_snapshot_error_propagates_and_disposes_sender_without_hanging() {
        use std::io::Read as _;
        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let (close, closing) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();

            let attach = Frame::read(&mut stream).unwrap();
            assert_eq!(attach.kind, wire::ATTACH);
            let mut bin = Binary(&attach.payload);
            let attach_id = bin.u64().unwrap();

            // Send SNAPSHOT header (GhosttyBinary), 1 non-final chunk, then SNAPSHOT_ERROR.
            let snap = TerminalSnapshot {
                seq: 1,
                format: SnapshotFormat::GhosttyBinary,
                cols: 80,
                rows: 24,
                ..Default::default()
            };
            wire::snapshot_header(attach_id, 1, &snap)
                .write(&mut stream)
                .unwrap();
            let mut chunk = wire::numbered(wire::SNAPSHOT_DATA, attach_id);
            chunk.payload.push(0);
            chunk.payload.extend_from_slice(b"partial-snapshot-prefix");
            chunk.write(&mut stream).unwrap();

            let mut err = wire::numbered(wire::SNAPSHOT_ERROR, attach_id);
            err.payload
                .extend_from_slice(b"injected mid-stream read error");
            err.write(&mut stream).unwrap();

            // Shared connection stays healthy for a subsequent RPC.
            let call_frame = loop {
                let frame = Frame::read(&mut stream).unwrap();
                if frame.kind == wire::DETACH {
                    continue;
                }
                break frame;
            };
            assert_eq!(call_frame.kind, wire::REQUEST);
            let call: wire::Call = call_frame.decode().unwrap();
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: call.id,
                    response: Response::app_version(Ok("healthy".into())),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let _ = closing.recv_timeout(REQUEST_TIMEOUT);
        });

        let socket = SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap();
        let mut attached = socket.attach("sess-err").unwrap();
        let mut reader = attached.snapshot.take_reader();
        let mut buf = Vec::new();
        let read_err = reader
            .read_to_end(&mut buf)
            .expect_err("mid-stream SNAPSHOT_ERROR must fail reader instead of hanging");
        assert!(
            read_err
                .to_string()
                .contains("injected mid-stream read error"),
            "unexpected error: {read_err}"
        );
        assert!(
            socket.snapshot_streams.lock().unwrap().is_empty(),
            "SNAPSHOT_ERROR must dispose of snapshot stream sink"
        );
        assert!(
            attached.frames.recv().is_err(),
            "SNAPSHOT_ERROR must close the attachment frame queue"
        );

        let reply = socket.call(Request::app_version {}).unwrap();
        match reply {
            Response::app_version(Ok(ver)) => assert_eq!(ver, "healthy"),
            other => panic!("unexpected response: {other:?}"),
        }
        let _ = close.send(());
        server.join().unwrap();
    }

    #[test]
    fn stalled_snapshot_decoder_bounds_staging_without_blocking_shared_connection() {
        use std::io::Read as _;
        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let (push_overflow_tx, push_overflow_rx) = mpsc::channel::<()>();
        let (overflow_sent_tx, overflow_sent_rx) = mpsc::channel::<()>();
        let (close_tx, close_rx) = mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();

            // 1. Attach A (stalled decoder): send header + 32 KiB (> 16 KiB RAM limit, <= 64 KiB cap).
            let attach_a = Frame::read(&mut stream).unwrap();
            assert_eq!(attach_a.kind, wire::ATTACH);
            let id_a = Binary(&attach_a.payload).u64().unwrap();
            let snap_a = TerminalSnapshot {
                seq: 1,
                format: SnapshotFormat::GhosttyBinary,
                cols: 80,
                rows: 24,
                ..Default::default()
            };
            wire::snapshot_header(id_a, 1, &snap_a)
                .write(&mut stream)
                .unwrap();
            let chunk_16k = vec![0xAB; 16 * 1024];
            for _ in 0..2 {
                let mut f = wire::numbered(wire::SNAPSHOT_DATA, id_a);
                f.payload.push(0);
                f.payload.extend_from_slice(&chunk_16k);
                f.write(&mut stream).unwrap();
            }

            // 2. While A is completely stalled, handle RPC + Attach B on the SAME connection.
            let rpc1 = Frame::read(&mut stream).unwrap();
            assert_eq!(rpc1.kind, wire::REQUEST);
            let call1: wire::Call = rpc1.decode().unwrap();
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: call1.id,
                    response: Response::app_version(Ok("rpc-ok".into())),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();

            let attach_b = Frame::read(&mut stream).unwrap();
            assert_eq!(attach_b.kind, wire::ATTACH);
            let id_b = Binary(&attach_b.payload).u64().unwrap();
            let snap_b = TerminalSnapshot {
                seq: 2,
                format: SnapshotFormat::GhosttyBinary,
                cols: 80,
                rows: 24,
                ..Default::default()
            };
            wire::snapshot_header(id_b, 2, &snap_b)
                .write(&mut stream)
                .unwrap();
            let mut b_data = wire::numbered(wire::SNAPSHOT_DATA, id_b);
            b_data.payload.push(1);
            b_data.payload.extend_from_slice(b"snap-b-body");
            b_data.write(&mut stream).unwrap();
            let mut b_out = wire::numbered(wire::OUTPUT, id_b);
            b_out.payload.extend_from_slice(&3u64.to_le_bytes());
            b_out.payload.push(1);
            b_out.payload.extend_from_slice(b"live-b");
            b_out.write(&mut stream).unwrap();

            // 3. Push A past its 64 KiB max_staged_bytes cap and finish with a second RPC.
            push_overflow_rx.recv_timeout(REQUEST_TIMEOUT).unwrap();
            for _ in 0..3 {
                let mut f = wire::numbered(wire::SNAPSHOT_DATA, id_a);
                f.payload.push(0);
                f.payload.extend_from_slice(&chunk_16k);
                f.write(&mut stream).unwrap();
            }
            let _ = overflow_sent_tx.send(());

            let rpc2 = loop {
                let frame = Frame::read(&mut stream).unwrap();
                if frame.kind == wire::DETACH {
                    continue;
                }
                break frame;
            };
            assert_eq!(rpc2.kind, wire::REQUEST);
            let call2: wire::Call = rpc2.decode().unwrap();
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: call2.id,
                    response: Response::app_version(Ok("post-overflow-ok".into())),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let _ = close_rx.recv_timeout(REQUEST_TIMEOUT);
        });

        let socket = SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap();
        // Configure tight per-attach staging limits: 16 KiB RAM, 64 KiB total staged.
        *socket.snapshot_stream_limits.lock().unwrap() = (16 * 1024, 64 * 1024);

        // Attach A and deliberately stall (do not read from A's snapshot stream yet).
        let mut attach_a = socket.attach("sess-a").unwrap();

        // Shared RPC completes without blocking even though A is stalled past its RAM limit.
        match socket.call(Request::app_version {}).unwrap() {
            Response::app_version(Ok(v)) => assert_eq!(v, "rpc-ok"),
            other => panic!("unexpected rpc1: {other:?}"),
        }

        // Verify A spilled out of RAM (mem_bytes == 0, spilled == 32 KiB).
        {
            let streams = socket.snapshot_streams.lock().unwrap();
            assert_eq!(streams.len(), 1);
            let sink_a = streams.values().next().unwrap();
            assert_eq!(
                sink_a.mem_bytes(),
                0,
                "stalled decoder must spill past ram_limit instead of growing RAM"
            );
            assert_eq!(sink_a.spilled_bytes(), 32 * 1024);
        }

        // Attach B on the SAME shared connection receives its snapshot & live output unimpeded.
        let mut attach_b = socket.attach("sess-b").unwrap();
        let mut b_body = Vec::new();
        attach_b
            .snapshot
            .take_reader()
            .read_to_end(&mut b_body)
            .unwrap();
        assert_eq!(b_body, b"snap-b-body");
        match attach_b.frames.recv().unwrap() {
            TerminalFrame::Output { seq, bytes } => {
                assert_eq!(seq, 3);
                assert_eq!(bytes.as_slice(), b"live-b");
            }
            _ => panic!("expected live output on attach B"),
        }

        // Overflow A past max_staged_bytes; A fails cleanly, sink is disposed, connection stays up.
        push_overflow_tx.send(()).unwrap();
        overflow_sent_rx.recv_timeout(REQUEST_TIMEOUT).unwrap();

        match socket.call(Request::app_version {}).unwrap() {
            Response::app_version(Ok(v)) => assert_eq!(v, "post-overflow-ok"),
            other => panic!("unexpected rpc2: {other:?}"),
        }
        assert!(
            socket.snapshot_streams.lock().unwrap().is_empty(),
            "overflowing staging cap must dispose of snapshot stream sink"
        );
        let mut a_buf = Vec::new();
        let a_err = attach_a
            .snapshot
            .take_reader()
            .read_to_end(&mut a_buf)
            .expect_err("stalled decoder past staging cap must receive an error");
        assert!(
            a_err.to_string().contains("staging limit exceeded"),
            "unexpected overflow error: {a_err}"
        );

        drop((attach_a, attach_b));
        let _ = close_tx.send(());
        server.join().unwrap();
    }

    #[test]
    fn unexpected_disconnect_warns_with_source_and_reason_while_intentional_close_stays_quiet() {
        let welcome_frame = || {
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 4242,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
        };
        let hello = || wire::Hello {
            exe_sha256: "hash".into(),
            client: "test".into(),
        };

        // 1. Unexpected reader disconnect (peer closes socket abruptly).
        {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("reader-drop.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let (drop_tx, drop_rx) = mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
                welcome_frame().write(&mut stream).unwrap();
                drop_rx.recv_timeout(REQUEST_TIMEOUT).unwrap();
                drop(stream);
            });
            let socket = SocketTransport::connect(&endpoint, hello()).unwrap();
            let mut events = socket.event_stream();
            let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
            let logs_ref = Arc::clone(&logs);
            *socket.disconnect_log_observer.lock().unwrap() = Some(Arc::new(move |level, msg| {
                logs_ref.lock().unwrap().push((level, msg));
            }));
            drop_tx.send(()).unwrap();
            loop {
                let event = events.blocking_recv().unwrap();
                if event
                    .event
                    .as_ref()
                    .is_some_and(|e| e.name == "daemon/disconnected")
                {
                    break;
                }
            }
            server.join().unwrap();
            let recorded = logs.lock().unwrap();
            assert_eq!(recorded.len(), 1, "expected one WARN log: {recorded:?}");
            assert_eq!(recorded[0].0, log::Level::Warn);
            assert!(
                recorded[0].1.contains("source=reader") && recorded[0].1.contains("pid=4242"),
                "unexpected reader WARN log: {}",
                recorded[0].1
            );
        }

        // 2. Unexpected writer disconnect (peer stops reading -> write timeout).
        {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("writer-timeout.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let (done_tx, done_rx) = mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
                welcome_frame().write(&mut stream).unwrap();
                let _ = done_rx.recv_timeout(REQUEST_TIMEOUT);
                drop(stream);
            });
            let socket = SocketTransport::connect_with_timeout(
                &endpoint,
                hello(),
                Duration::from_millis(100),
            )
            .unwrap();
            let mut events = socket.event_stream();
            let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
            let logs_ref = Arc::clone(&logs);
            *socket.disconnect_log_observer.lock().unwrap() = Some(Arc::new(move |level, msg| {
                logs_ref.lock().unwrap().push((level, msg));
            }));
            // Saturate kernel AF_UNIX buffers so runnerd-writer blocks until SO_SNDTIMEO.
            let chunk = vec![b'x'; 32 * 1024];
            for _ in 0..64 {
                if socket.input("sess-1", &chunk).is_err() {
                    break;
                }
            }
            loop {
                let event = events.blocking_recv().unwrap();
                if event
                    .event
                    .as_ref()
                    .is_some_and(|e| e.name == "daemon/disconnected")
                {
                    break;
                }
            }
            let _ = done_tx.send(());
            server.join().unwrap();
            let recorded = logs.lock().unwrap();
            assert_eq!(recorded.len(), 1, "expected one WARN log: {recorded:?}");
            assert_eq!(recorded[0].0, log::Level::Warn);
            assert!(
                recorded[0].1.contains("source=writer") && recorded[0].1.contains("pid=4242"),
                "unexpected writer WARN log: {}",
                recorded[0].1
            );
        }

        // 3. Intentional shutdown stays silent at WARN.
        {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("intentional-shutdown.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
                welcome_frame().write(&mut stream).unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::SHUTDOWN);
                drop(stream);
            });
            let socket = SocketTransport::connect(&endpoint, hello()).unwrap();
            let mut events = socket.event_stream();
            let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
            let logs_ref = Arc::clone(&logs);
            *socket.disconnect_log_observer.lock().unwrap() = Some(Arc::new(move |level, msg| {
                logs_ref.lock().unwrap().push((level, msg));
            }));
            socket.shutdown(true).unwrap();
            loop {
                let event = events.blocking_recv().unwrap();
                if event
                    .event
                    .as_ref()
                    .is_some_and(|e| e.name == "daemon/disconnected")
                {
                    break;
                }
            }
            server.join().unwrap();
            assert!(
                logs.lock().unwrap().is_empty(),
                "intentional shutdown must not log WARN: {:?}",
                logs.lock().unwrap()
            );
        }

        // 4. Intentional Drop stays silent at WARN.
        {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("intentional-drop.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let (eof_tx, eof_rx) = mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::HELLO);
                welcome_frame().write(&mut stream).unwrap();
                assert!(Frame::read(&mut stream).is_err());
                let _ = eof_tx.send(());
            });
            let socket = SocketTransport::connect(&endpoint, hello()).unwrap();
            let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
            let logs_ref = Arc::clone(&logs);
            *socket.disconnect_log_observer.lock().unwrap() = Some(Arc::new(move |level, msg| {
                logs_ref.lock().unwrap().push((level, msg));
            }));
            drop(socket);
            eof_rx.recv_timeout(REQUEST_TIMEOUT).unwrap();
            server.join().unwrap();
            assert!(
                logs.lock().unwrap().is_empty(),
                "intentional Drop must not log WARN: {:?}",
                logs.lock().unwrap()
            );
        }
    }
}

#[cfg(test)]
mod remote_deadline_tests {
    use super::*;
    #[test]
    fn remote_budgets_cover_service_calls_and_enrollment_retries() {
        for request in [
            Request::remote_enroll_start {
                origin: None,
                confirm_account: true,
            },
            Request::remote_enroll_confirm { allow: true },
            Request::remote_enroll_cancel {},
            Request::remote_set_paused { paused: false },
            Request::remote_set_lan {
                enabled: true,
                port: None,
            },
            Request::remote_set_tailscale {
                enabled: true,
                port: None,
            },
            Request::remote_tailscale_probe {},
            Request::remote_set_tailscale_admission {
                enable_listener: true,
                allow_my_devices: true,
                port: None,
                probe_ref: Some(crate::remote::Secret("probe-token".into())),
            },
            Request::remote_disable_tailscale_admission {},
            Request::remote_tailscale_preview {
                input: crate::remote::Secret("mac-studio".into()),
                attempt_id: 1,
            },
            Request::remote_tailscale_confirm {
                review_handle: crate::remote::Secret("review-token".into()),
                attempt_id: 1,
            },
            Request::remote_tailscale_cancel { attempt_id: 1 },
            Request::remote_set_route_priority {
                order: vec![
                    crate::remote::RouteKind::Lan,
                    crate::remote::RouteKind::Relay,
                ],
            },
            Request::remote_set_computer_routes {
                computer: "computer".into(),
                policy: crate::remote::ComputerRoutePolicy::default(),
            },
            Request::remote_save_computer_endpoint {
                computer: "computer".into(),
                route: crate::remote::RouteKind::Lan,
                address: "192.168.1.20".into(),
                port: 41920,
                attempt_id: Some(1),
            },
            Request::remote_import_computer_routes {
                computer: "300c 9c96 03b9 2a4b 39ed".into(),
                fingerprint: "300c 9c96 03b9 2a4b 39ed".into(),
                lan: Some(crate::remote::DirectEndpoint {
                    address: "192.168.1.20".into(),
                    port: 41920,
                }),
                tailscale: None,
            },
            Request::remote_test_computer_endpoint {
                computer: "computer".into(),
                route: crate::remote::RouteKind::Lan,
                address: "192.168.1.20".into(),
                port: 41920,
                attempt_id: Some(1),
            },
            Request::remote_cancel_computer_endpoint_test {
                computer: "computer".into(),
                route: crate::remote::RouteKind::Lan,
                attempt_id: 1,
            },
            Request::remote_retry_computer_route {
                computer: "computer".into(),
                route: crate::remote::RouteKind::Lan,
            },
            Request::remote_retry {},
            Request::remote_logout {},
            Request::remote_set_pin {
                pin: crate::remote::Secret("001234".into()),
            },
            Request::remote_unlock_pin {},
            Request::remote_pair_open {},
            Request::remote_pair_close {},
            Request::remote_pair {
                computer: "300c 9c96 03b9 2a4b 39ed".into(),
                pin: crate::remote::Secret("001234".into()),
            },
            Request::remote_pair_link {
                link: crate::remote::Secret(
                    "runner://pair?v=1&fp=300c9c9603b92a4b39ed&k=secret&r=1".into(),
                ),
            },
            Request::remote_revoke_device {
                fingerprint: "device".into(),
            },
            Request::remote_revoke_device_with_coverage {
                fingerprint: "device".into(),
            },
            Request::remote_device_matches {},
            Request::remote_reset_identity {},
            Request::remote_request {
                computer: "computer".into(),
                request: crate::companion::ClientMessage::Overview(
                    crate::companion::OverviewRequest { id: 1 },
                ),
            },
            Request::remote_claim_control {
                computer: "computer".into(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
            },
        ] {
            assert_eq!(
                request_timeout(&request, REQUEST_TIMEOUT),
                Some(REMOTE_REQUEST_TIMEOUT)
            );
            assert_eq!(
                request_timeout(&request, Duration::from_secs(60)),
                Some(Duration::from_secs(60))
            );
            assert!(REMOTE_REQUEST_TIMEOUT > Duration::from_secs(30));
        }
        for request in [Request::remote_status {}, Request::remote_trust {}] {
            for timeout in [REQUEST_TIMEOUT, Duration::from_millis(200)] {
                assert_eq!(request_timeout(&request, timeout), Some(timeout));
            }
        }
        let fork = crate::companion::ClientMessage::decode(
            br#"{"type":"fork","id":1,"session":"source","cols":80,"rows":24}"#,
        )
        .unwrap();
        assert_eq!(companion_request_timeout(&fork), FORK_REQUEST_TIMEOUT);
        let request = Request::remote_request {
            computer: "computer".into(),
            request: fork,
        };
        assert_eq!(
            request_timeout(&request, REQUEST_TIMEOUT),
            Some(FORK_REQUEST_TIMEOUT + Duration::from_secs(10))
        );

        // #988: WSL2 launch/resume/restart RPCs and companion actions get WSL_LAUNCH_REQUEST_TIMEOUT (45s).
        assert!(WSL_LAUNCH_REQUEST_TIMEOUT > WSL_BOOT_TIMEOUT);
        for request in [
            Request::session_start_chat {
                args: StartDirectSessionArgs::default(),
            },
            Request::session_start_chat_with_target {
                args: StartDirectSessionArgs {
                    execution_target: Some(crate::wsl_paths::TargetOverride::Wsl2),
                    ..Default::default()
                },
            },
            Request::session_start_shell_in {
                scope: ProjectScope::Infer,
                cwd: Some(r"\\wsl.localhost\Ubuntu\home\alice\repo".into()),
                cols: None,
                rows: None,
                worktree: None,
            },
            Request::session_start_direct {
                role_id: "r".into(),
                runtime: None,
                model: None,
                effort: None,
                scope: ProjectScope::Infer,
                cwd: None,
                cols: None,
                rows: None,
            },
            Request::session_start_direct_with_speed {
                role_id: "r".into(),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                scope: ProjectScope::Infer,
                cwd: None,
                cols: None,
                rows: None,
            },
            Request::session_start_runtime_with_speed {
                runtime: "codex".into(),
                scope: ProjectScope::Infer,
                cwd: None,
                cols: None,
                rows: None,
                model: None,
                effort: None,
                speed: None,
            },
            Request::session_resume {
                session_id: "s".into(),
                cols: None,
                rows: None,
                restore_in_main: None,
            },
            Request::session_restart {
                session_id: "s".into(),
                cols: None,
                rows: None,
            },
            Request::mission_start_impl_with_size {
                input: MissionStart {
                    crew_id: None,
                    scope: ProjectScope::Infer,
                    title: "t".into(),
                    goal_override: None,
                    cwd: None,
                    worktree: None,
                    started_by_session_id: None,
                    no_report: false,
                },
                initial_size: None,
            },
            Request::mission_resume { id: "m".into() },
            Request::mission_add_role {
                input: MissionAddRoleInput {
                    mission_id: "m".into(),
                    role_id: "r".into(),
                    handle: None,
                    runtime: None,
                    model: None,
                    effort: None,
                    speed: None,
                    task: None,
                    execution_target: None,
                },
            },
            Request::mission_add_role_with_target {
                input: MissionAddRoleInput {
                    mission_id: "m".into(),
                    role_id: "r".into(),
                    handle: None,
                    runtime: None,
                    model: None,
                    effort: None,
                    speed: None,
                    task: None,
                    execution_target: Some(crate::wsl_paths::TargetOverride::Wsl2),
                },
            },
            Request::runtime_wsl_wake_refresh {},
            Request::files_root_wake {
                subject: files::FilesSubject::Session("s".into()),
            },
        ] {
            assert_eq!(
                request_timeout(&request, REQUEST_TIMEOUT),
                Some(WSL_LAUNCH_REQUEST_TIMEOUT)
            );
        }

        let remote_resume = crate::companion::ClientMessage::decode(
            br#"{"type":"resume","id":2,"session":"s","cols":80,"rows":24}"#,
        )
        .unwrap();
        assert_eq!(
            companion_request_timeout(&remote_resume),
            WSL_LAUNCH_REQUEST_TIMEOUT
        );

        let remote_start_shell = crate::companion::ClientMessage::decode(
            br#"{"type":"startShell","id":3,"cols":80,"rows":24}"#,
        )
        .unwrap();
        assert_eq!(
            companion_request_timeout(&remote_start_shell),
            WSL_LAUNCH_REQUEST_TIMEOUT
        );

        // #1797: Scoped start/resume/restart/unarchive get WSL_LAUNCH_REQUEST_TIMEOUT (45s),
        // scoped fork gets FORK_REQUEST_TIMEOUT (150s), and scoped start exposes cwd in request_path.
        let scoped_start = Request::session_start_scoped {
            args: ScopedSessionStartArgs {
                caller: SessionCaller::Operator { session_id: None },
                target: ScopedSessionStartTarget::Shell,
                project_id: None,
                cwd: Some("/tmp/stalled-volume".into()),
                worktree: None,
                scope: None,
                cols: None,
                rows: None,
            },
        };
        assert_eq!(
            request_path(&scoped_start).as_deref(),
            Some("/tmp/stalled-volume")
        );
        for request in [
            scoped_start,
            Request::session_resume_scoped {
                caller: SessionCaller::Operator { session_id: None },
                reference: "s1".into(),
            },
            Request::session_restart_scoped {
                caller: SessionCaller::Operator { session_id: None },
                reference: "s1".into(),
            },
            Request::session_unarchive_scoped {
                caller: SessionCaller::Operator { session_id: None },
                reference: "s1".into(),
            },
        ] {
            assert_eq!(
                request_timeout(&request, REQUEST_TIMEOUT),
                Some(WSL_LAUNCH_REQUEST_TIMEOUT)
            );
        }
        let scoped_fork = Request::session_fork_scoped {
            caller: SessionCaller::Operator { session_id: None },
            reference: "s1".into(),
            title: None,
        };
        assert_eq!(
            request_timeout(&scoped_fork, REQUEST_TIMEOUT),
            Some(FORK_REQUEST_TIMEOUT)
        );
        let remote_paste = Request::remote_terminal_paste_files {
            computer: "c1".into(),
            session: "s1".into(),
            files: vec![],
        };
        assert!(!remote_paste.is_fast());
        assert_eq!(
            request_timeout(&remote_paste, REQUEST_TIMEOUT),
            Some(REMOTE_TERMINAL_PASTE_TIMEOUT)
        );
        for req in [
            Request::remote_mission_post_attachments {
                computer: "c1".into(),
                mission: "m1".into(),
                to: vec![],
                text: String::new(),
                files: vec![],
                op_id: "op".into(),
            },
            Request::remote_mission_attachment_fetch {
                computer: "c1".into(),
                mission: "m1".into(),
                event_id: "e1".into(),
                index: 0,
                variant: crate::remote::RemoteAttachmentVariant::Thumbnail,
                op_id: "op".into(),
            },
            Request::remote_mission_attachment_save {
                computer: "c1".into(),
                mission: "m1".into(),
                event_id: "e1".into(),
                index: 0,
                dest_path: std::path::PathBuf::from("/tmp/out.bin"),
                op_id: "op".into(),
            },
        ] {
            assert!(!req.is_fast());
            assert_eq!(
                request_timeout(&req, REQUEST_TIMEOUT),
                Some(REMOTE_TERMINAL_PASTE_TIMEOUT)
            );
        }
        assert_eq!(REMOTE_TERMINAL_PASTE_TIMEOUT, Duration::from_secs(180));
        assert_eq!(REMOTE_UPLOAD_BATCH_TIMEOUT, Duration::from_secs(150));
    }
}
