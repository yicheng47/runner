use runner_core::{
    protocol::{
        terminal::{
            FrameSink, TerminalAttachment, TerminalFrame, TerminalMetadata, TerminalSubscription,
        },
        ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
    },
    remote::RemoteTerminal,
};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};

type Cancel = Arc<dyn Fn() + Send + Sync>;
#[derive(Default)]
struct AttachmentState {
    closed: bool,
    cancel: Option<Cancel>,
}
pub(crate) struct AttachmentLifetime(Arc<Mutex<AttachmentState>>);
impl Drop for AttachmentLifetime {
    fn drop(&mut self) {
        let mut state = self.0.lock().unwrap();
        state.closed = true;
        if let Some(cancel) = state.cancel.take() {
            cancel();
        }
    }
}

pub(crate) struct RemoteTransport {
    attachment: Arc<Mutex<AttachmentState>>,
    client: DaemonClient,
    config: Mutex<RemoteTerminal>,
    title: String,
    #[cfg(test)]
    test_metadata: Mutex<Option<(String, Option<std::path::PathBuf>)>>,
    first_attach: AtomicBool,
    observe_first_attach: AtomicBool,
    passive: AtomicBool,
    control_epoch: AtomicU64,
    pub(crate) connected: Arc<AtomicBool>,
}
impl RemoteTransport {
    pub(crate) fn client(
        client: DaemonClient,
        config: RemoteTerminal,
        title: String,
        connected: Arc<AtomicBool>,
    ) -> (DaemonClient, AttachmentLifetime) {
        let (daemon, lifetime, _) = Self::client_with_handle(client, config, title, connected);
        (daemon, lifetime)
    }

    pub(crate) fn client_with_handle(
        client: DaemonClient,
        config: RemoteTerminal,
        title: String,
        connected: Arc<AtomicBool>,
    ) -> (DaemonClient, AttachmentLifetime, Arc<Self>) {
        let passive = config.passive;
        let take_control = !passive && config.take_control;
        let attachment = Arc::new(Mutex::new(AttachmentState::default()));
        let lifetime = AttachmentLifetime(attachment.clone());
        let transport = Arc::new(Self {
            attachment,
            client,
            config: Mutex::new(config),
            title,
            #[cfg(test)]
            test_metadata: Mutex::new(None),
            first_attach: AtomicBool::new(take_control),
            observe_first_attach: AtomicBool::new(false),
            passive: AtomicBool::new(passive),
            control_epoch: AtomicU64::new(0),
            connected,
        });
        (DaemonClient::new(transport.clone()), lifetime, transport)
    }

    pub(crate) fn set_observe_first_attach(&self, observe: bool) {
        self.observe_first_attach.store(observe, Ordering::Release);
    }

    /// Updates whether this transport is a passive secondary viewer. Returns
    /// `true` when transitioning from passive to active (promotion).
    pub(crate) fn set_passive(&self, passive: bool) -> bool {
        let was_passive = self.passive.swap(passive, Ordering::AcqRel);
        self.config.lock().unwrap().passive = passive;
        if passive {
            self.first_attach.store(false, Ordering::Release);
            if !was_passive {
                self.control_epoch.fetch_add(1, Ordering::AcqRel);
            }
        }
        was_passive && !passive
    }

    pub(crate) fn is_passive(&self) -> bool {
        self.passive.load(Ordering::Acquire)
    }

    pub(crate) fn control_epoch(&self) -> u64 {
        self.control_epoch.load(Ordering::Acquire)
    }

    pub(crate) fn claim_if_free(
        &self,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> Result<(), ClientError> {
        if self.passive.load(Ordering::Acquire) {
            return Ok(());
        }
        let cols = cols.clamp(20, 512);
        let rows = rows.clamp(8, 256);
        let (computer, session, cell_width, cell_height) = {
            let mut config = self.config.lock().unwrap();
            let (cell_width, cell_height) =
                runner_core::protocol::terminal::normalize_cell_size(cell_width, cell_height)
                    .unwrap_or((config.cell_width, config.cell_height));
            config.cols = cols;
            config.rows = rows;
            if cell_width > 0 && cell_height > 0 {
                config.cell_width = cell_width;
                config.cell_height = cell_height;
            }
            (
                config.computer.clone(),
                config.session.clone(),
                cell_width,
                cell_height,
            )
        };
        if self.connected.load(Ordering::Acquire) {
            self.client
                .remote_claim_control(computer, session, cols, rows, cell_width, cell_height)
        } else {
            Err(ClientError::msg("remote terminal is disconnected"))
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_metadata(&self, title: String, live_cwd: Option<std::path::PathBuf>) {
        *self.test_metadata.lock().unwrap() = Some((title, live_cwd));
    }

    fn check(&self, address: &str) -> Result<RemoteTerminal, ClientError> {
        let config = self.config.lock().unwrap().clone();
        if address != config.address() {
            return Err(ClientError::msg("invalid remote terminal address"));
        }
        Ok(config)
    }
}
impl Transport for RemoteTransport {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        match request {
            Request::terminal_metadata { session_id } => {
                let config = self.check(&session_id)?;
                #[cfg(test)]
                let (title, live_cwd) = self
                    .test_metadata
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| (self.title.clone(), None));
                #[cfg(not(test))]
                let (title, live_cwd) = (self.title.clone(), None);
                Ok(Response::terminal_metadata(Ok(TerminalMetadata {
                    title,
                    live_cwd,
                    cols: config.cols,
                    rows: config.rows,
                    ..Default::default()
                })))
            }
            Request::terminal_take_back {
                session_id,
                cols,
                rows,
                cell_width,
                cell_height,
            } => {
                if self.passive.load(Ordering::Acquire) {
                    return Ok(Response::terminal_take_back(Ok(())));
                }
                let cols = cols.clamp(20, 512);
                let rows = rows.clamp(8, 256);
                let (computer, session, cell_width, cell_height) = {
                    let mut config = self.config.lock().unwrap();
                    if session_id != config.address() {
                        return Err(ClientError::msg("invalid remote terminal address"));
                    }
                    let (cell_width, cell_height) =
                        runner_core::protocol::terminal::normalize_cell_size(
                            cell_width,
                            cell_height,
                        )
                        .unwrap_or((config.cell_width, config.cell_height));
                    config.cols = cols;
                    config.rows = rows;
                    if cell_width > 0 && cell_height > 0 {
                        config.cell_width = cell_width;
                        config.cell_height = cell_height;
                    }
                    (
                        config.computer.clone(),
                        config.session.clone(),
                        cell_width,
                        cell_height,
                    )
                };
                if self.passive.load(Ordering::Acquire) {
                    return Ok(Response::terminal_take_back(Ok(())));
                }
                let result = if self.connected.load(Ordering::Acquire) {
                    self.client.remote_take_control(
                        computer,
                        session,
                        cols,
                        rows,
                        cell_width,
                        cell_height,
                    )
                } else {
                    Err(ClientError::msg("remote terminal is disconnected"))
                };
                Ok(Response::terminal_take_back(result))
            }
            Request::terminal_observe_input { session_id, .. } => {
                self.check(&session_id)?;
                Ok(Response::terminal_observe_input(Ok(())))
            }
            Request::terminal_input_reset_guard { session_id } => {
                self.check(&session_id)?;
                Ok(Response::terminal_input_reset_guard(Ok(0)))
            }
            Request::terminal_reset_input_state { session_id, .. } => {
                self.check(&session_id)?;
                Ok(Response::terminal_reset_input_state(Ok(())))
            }
            _ => Err(ClientError::msg(
                "operation is unavailable for a remote terminal",
            )),
        }
    }
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        self.client.subscribe()
    }
    fn attach(&self, address: &str) -> Result<TerminalAttachment, ClientError> {
        let mut config = self.check(address)?;
        let observe_once = self.observe_first_attach.swap(false, Ordering::AcqRel);
        let passive = self.passive.load(Ordering::Acquire);
        config.passive = passive || observe_once;
        config.take_control = !config.passive && self.first_attach.swap(false, Ordering::AcqRel);
        let mut attachment = self.client.attach_remote(config)?;
        let raw_cancel = attachment.frames.cancellation();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel: Cancel = Arc::new(move || {
            if !cancelled.swap(true, Ordering::AcqRel) {
                raw_cancel();
            }
        });
        attachment.frames = Box::new(CancelOnceFrames {
            inner: attachment.frames,
            cancel: cancel.clone(),
        });
        let mut state = self.attachment.lock().unwrap();
        if state.closed {
            cancel();
        } else {
            state.cancel = Some(cancel);
        }
        Ok(attachment)
    }
    fn input(&self, address: &str, bytes: &[u8]) -> Result<(), ClientError> {
        self.check(address)?;
        if self.passive.load(Ordering::Acquire) || !self.connected.load(Ordering::Acquire) {
            return Ok(());
        }
        self.client.input(address, bytes)
    }
    fn resize(
        &self,
        address: &str,
        subscriber: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) {
        if self.passive.load(Ordering::Acquire)
            || self.check(address).is_err()
            || !self.connected.load(Ordering::Acquire)
        {
            return;
        }
        let (cols, rows) = (cols.clamp(20, 512), rows.clamp(8, 256));
        {
            let mut config = self.config.lock().unwrap();
            config.cols = cols;
            config.rows = rows;
            if cell_width > 0 && cell_height > 0 {
                config.cell_width = cell_width;
                config.cell_height = cell_height;
            }
        }
        self.client
            .resize(address, subscriber, cols, rows, cell_width, cell_height);
    }
}

struct CancelOnceFrames {
    inner: Box<dyn TerminalSubscription>,
    cancel: Cancel,
}

impl TerminalSubscription for CancelOnceFrames {
    fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
        self.inner.recv()
    }

    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.cancel.clone()
    }

    fn install_sink(&mut self, sink: FrameSink) -> bool {
        self.inner.install_sink(sink)
    }
}
