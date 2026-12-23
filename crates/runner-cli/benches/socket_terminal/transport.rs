use runner_core::protocol::socket::SocketTransport;
use runner_core::protocol::terminal::*;
use runner_core::protocol::*;
use runner_core::remote::RemoteTerminal;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Session {
    spawned: bool,
    updated: bool,
    in_flight: usize,
    last_activity: Option<Instant>,
    setup_rpcs: usize,
    ready: bool,
    measuring: bool,
    counts: Counts,
}

#[derive(Default)]
pub struct Counts {
    metadata: usize,
    lifecycle: usize,
    overlap: bool,
    resyncs: usize,
    pub observations: usize,
    pub typed_inputs: usize,
}

impl Counts {
    pub fn metrics(&self) -> String {
        let output = if self.overlap {
            "invalid".into()
        } else {
            self.metadata.to_string()
        };
        format!("metadata_rpcs={} output_metadata_rpcs={output} lifecycle_metadata_rpcs={} observe_input_rpcs={} resync_count={}",
            self.metadata, self.lifecycle, self.observations, self.resyncs)
    }
}

#[derive(Clone, Default)]
pub struct Counters(Arc<Mutex<HashMap<String, Session>>>);

impl Counters {
    fn update(&self, id: &str, f: impl FnOnce(&mut Session)) {
        let mut sessions = self.0.lock().unwrap();
        let session = sessions.entry(id.to_owned()).or_default();
        f(session);
        session.last_activity = Some(Instant::now());
    }

    pub fn settled(&self, id: &str) -> bool {
        let mut sessions = self.0.lock().unwrap();
        let Some(s) = sessions.get_mut(id) else {
            return false;
        };
        s.ready = s.spawned
            && s.updated
            && s.setup_rpcs > 0
            && s.in_flight == 0
            && s.last_activity
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(10));
        s.ready
    }

    fn recovery(&self, id: &str) {
        self.update(id, |s| {
            if s.ready {
                s.counts.resyncs += 1;
                s.counts.overlap = true;
            }
        });
    }

    pub fn begin(&self, ids: &[String]) {
        let mut sessions = self.0.lock().unwrap();
        for id in ids {
            let s = sessions.get_mut(id).unwrap();
            s.counts.lifecycle = s.setup_rpcs;
            s.measuring = true;
        }
    }

    pub fn end(&self, ids: &[String]) -> Counts {
        let mut total = Counts::default();
        let mut sessions = self.0.lock().unwrap();
        for id in ids {
            let s = sessions.get_mut(id).unwrap();
            s.measuring = false;
            total.metadata += s.counts.metadata;
            total.lifecycle += s.counts.lifecycle;
            total.observations += s.counts.observations;
            total.typed_inputs += s.counts.typed_inputs;
            total.resyncs += s.counts.resyncs;
            total.overlap |= s.counts.overlap;
        }
        total
    }
}

struct Lifecycle {
    observer: Weak<dyn TerminalLifecycle>,
    counters: Counters,
}

impl TerminalLifecycle for Lifecycle {
    fn event(&self, event: ClientEvent) {
        if let Some(id) = event.payload["session_id"].as_str() {
            self.counters.update(id, |s| {
                match event.name.as_str() {
                    "session/spawned" => s.spawned = true,
                    "session/updated" => s.updated = true,
                    "router/delivery-blocked" | "terminal/metadata-changed" => {}
                    _ => return,
                }
                s.counts.overlap |= s.ready;
            });
        }
        if let Some(observer) = self.observer.upgrade() {
            observer.event(event);
        }
    }
}

struct Frames {
    inner: Box<dyn TerminalSubscription>,
    id: String,
    counters: Counters,
}

impl TerminalSubscription for Frames {
    fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
        let frame = self.inner.recv()?;
        if matches!(frame, TerminalFrame::Resync) {
            self.counters.recovery(&self.id);
        }
        Ok(frame)
    }

    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.inner.cancellation()
    }

    fn install_sink(&mut self, sink: FrameSink) -> bool {
        let counters = self.counters.clone();
        let id = self.id.clone();
        self.inner.install_sink(Box::new(move |frame| {
            if matches!(frame, Some(TerminalFrame::Resync)) {
                counters.recovery(&id);
            }
            sink(frame)
        }))
    }
}

pub struct CountingTransport {
    pub socket: Arc<SocketTransport>,
    pub counters: Counters,
    pub observer: Mutex<Option<Arc<dyn TerminalLifecycle>>>,
}

impl CountingTransport {
    fn wrap(&self, id: &str, mut attachment: TerminalAttachment) -> TerminalAttachment {
        attachment.frames = Box::new(Frames {
            inner: attachment.frames,
            id: id.to_owned(),
            counters: self.counters.clone(),
        });
        attachment
    }
}

impl Transport for CountingTransport {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        match &request {
            Request::terminal_metadata { session_id } => {
                let id = session_id.clone();
                self.counters.update(&id, |s| {
                    s.in_flight += 1;
                    if s.measuring {
                        s.counts.metadata += 1;
                    } else if !s.ready {
                        s.setup_rpcs += 1;
                    }
                });
                let result = self.socket.call(request);
                self.counters.update(&id, |s| s.in_flight -= 1);
                result
            }
            Request::terminal_observe_input { session_id, .. } => {
                self.counters.update(session_id, |s| {
                    if s.measuring {
                        s.counts.observations += 1;
                    }
                });
                self.socket.call(request)
            }
            _ => self.socket.call(request),
        }
    }

    fn subscribe(&self) -> Box<dyn EventSubscription> {
        self.socket.subscribe()
    }
    fn reconnect(&self) -> Result<(), ClientError> {
        self.socket.reconnect()
    }

    fn observe_terminals(&self, observer: Weak<dyn TerminalLifecycle>) {
        let proxy: Arc<dyn TerminalLifecycle> = Arc::new(Lifecycle {
            observer,
            counters: self.counters.clone(),
        });
        self.socket.observe_terminals(Arc::downgrade(&proxy));
        *self.observer.lock().unwrap() = Some(proxy);
    }

    fn attach(&self, id: &str) -> Result<TerminalAttachment, ClientError> {
        self.counters.recovery(id);
        Ok(self.wrap(id, self.socket.attach(id)?))
    }

    fn attach_with_graphics(
        &self,
        id: &str,
        claim: bool,
        replaces: u64,
    ) -> Result<TerminalAttachment, ClientError> {
        self.counters.recovery(id);
        Ok(self.wrap(id, self.socket.attach_with_graphics(id, claim, replaces)?))
    }

    fn attach_remote(&self, config: RemoteTerminal) -> Result<TerminalAttachment, ClientError> {
        let id = config.session.clone();
        self.counters.recovery(&id);
        Ok(self.wrap(&id, self.socket.attach_remote(config)?))
    }

    fn input(&self, id: &str, bytes: &[u8]) -> Result<(), ClientError> {
        self.socket.input(id, bytes)
    }
    fn typed_input(&self, id: &str, input: InputEvent, bytes: &[u8]) -> Result<(), ClientError> {
        self.socket.typed_input(id, input, bytes)?;
        self.counters.update(id, |s| {
            if s.measuring {
                s.counts.typed_inputs += 1;
            }
        });
        Ok(())
    }
    fn resize(&self, id: &str, sub: u64, cols: u16, rows: u16, width: u16, height: u16) {
        self.socket.resize(id, sub, cols, rows, width, height);
    }
    fn graphics_ack(&self, id: &str, ack: GraphicsAck) {
        self.socket.graphics_ack(id, ack);
    }
}

pub struct Health {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<Result<(), String>>>,
}

impl Health {
    pub fn start(client: &DaemonClient) -> Self {
        let mut events = client.subscribe();
        let (stop, mut done) = tokio::sync::oneshot::channel();
        let worker = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
                loop {
                    tokio::select! {
                        biased;
                        event = events.recv() => {
                            let event = event.map_err(|e| format!("subscription failed: {e:?}"))?;
                            if matches!(event.name.as_str(), "daemon/lagged" | "session/input-error" | "session/exit") {
                                return Err(format!("benchmark invalid: {event:?}"));
                            }
                        }
                        _ = &mut done => return Ok(()),
                    }
                }
            })
        });
        Self {
            stop: Some(stop),
            worker: Some(worker),
        }
    }

    pub fn finish(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let result = worker.join();
            if !thread::panicking() {
                result.unwrap().unwrap();
            }
        }
    }
}

impl Drop for Health {
    fn drop(&mut self) {
        self.finish();
    }
}
