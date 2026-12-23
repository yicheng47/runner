use super::*;
use runner_core::protocol::terminal::FrameSink;
use runner_core::protocol::{EventSubscription, Request, Response, Transport};

const WAIT: Duration = Duration::from_secs(5);

struct Frames {
    pull: ScriptedFrames,
    push: bool,
    sink: Arc<Mutex<Option<FrameSink>>>,
    processed: Sender<()>,
    received: bool,
}

impl TerminalSubscription for Frames {
    fn recv(&mut self) -> ScriptedFrame {
        if self.received {
            let _ = self.processed.send(());
        }
        self.received = true;
        self.pull.recv()
    }

    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.pull.cancellation()
    }

    fn install_sink(&mut self, sink: FrameSink) -> bool {
        if self.push {
            *self.sink.lock().unwrap() = Some(sink);
        }
        self.push
    }
}

type Reply = Box<dyn FnOnce() -> Option<&'static str> + Send>;

struct Host {
    push: bool,
    sink: Arc<Mutex<Option<FrameSink>>>,
    processed: Sender<()>,
    replies: Mutex<VecDeque<Reply>>,
    calls: AtomicUsize,
    attachments: AtomicU64,
}

impl Host {
    fn new(push: bool) -> (Arc<Self>, mpsc::Receiver<()>) {
        let (processed, rx) = mpsc::channel();
        (
            Arc::new(Self {
                push,
                sink: Mutex::default().into(),
                processed,
                replies: Mutex::default(),
                calls: AtomicUsize::new(0),
                attachments: AtomicU64::new(0),
            }),
            rx,
        )
    }

    fn bridge(self: &Arc<Self>) -> (Arc<TerminalBridge>, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        let bridge = TerminalBridge::new(
            DaemonClient::new(self.clone()),
            Arc::new(move || {
                let _ = tx.send(());
            }),
        )
        .unwrap();
        (bridge, rx)
    }

    fn reply(&self, cwd: Option<&'static str>) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Box::new(move || cwd));
    }

    fn gate(&self, cwd: Option<&'static str>) -> (mpsc::Receiver<()>, Sender<()>) {
        let (entered, wait) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        self.replies.lock().unwrap().push_back(Box::new(move || {
            entered.send(()).unwrap();
            resume.recv_timeout(WAIT).unwrap();
            cwd
        }));
        (wait, release)
    }

    fn hold_actor(&self, mirror: &TerminalMirror) -> Sender<()> {
        let (held, entered) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let resume = Mutex::new(resume);
        mirror.test_set_after_drain_slice(Some(Arc::new(move || {
            held.send(()).unwrap();
            resume.lock().unwrap().recv_timeout(WAIT).unwrap();
        })));
        self.send(TerminalFrame::Output {
            seq: 1,
            bytes: b"x".to_vec().into(),
        });
        entered.recv_timeout(WAIT).unwrap();
        release
    }

    fn send(&self, frame: TerminalFrame) {
        self.sink.lock().unwrap().as_ref().unwrap()(Some(frame));
    }
}

impl Transport for Host {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        if !matches!(request, Request::terminal_metadata { .. }) {
            return Err(ClientError::msg("unexpected request"));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unplanned metadata poll");
        let cwd = reply().ok_or_else(|| ClientError::msg("transient metadata failure"))?;
        Ok(Response::terminal_metadata(Ok(TerminalMetadata {
            live_cwd: Some(cwd.into()),
            ..Default::default()
        })))
    }

    fn subscribe(&self) -> Box<dyn EventSubscription> {
        unreachable!()
    }

    fn attach(&self, _: &str) -> Result<TerminalAttachment, ClientError> {
        let (tx, rx) = mpsc::channel();
        let pull = ScriptedFrames(rx, tx.clone());
        if !self.push {
            *self.sink.lock().unwrap() =
                Some(Box::new(move |frame| tx.send(Ok(frame.unwrap())).is_ok()));
        }
        Ok(TerminalAttachment {
            subscriber_id: self.attachments.fetch_add(1, Ordering::SeqCst) + 1,
            snapshot: TerminalSnapshot {
                cols: 80,
                rows: 24,
                ..Default::default()
            },
            frames: Box::new(Frames {
                pull,
                push: self.push,
                sink: self.sink.clone(),
                processed: self.processed.clone(),
                received: false,
            }),
        })
    }
}

fn event(name: &str) -> ClientEvent {
    ClientEvent {
        name: name.into(),
        payload: if name == "daemon/lagged" {
            serde_json::json!({"count": 2})
        } else {
            serde_json::json!({"session_id": "shell"})
        },
    }
}

fn assert_cwd(mirror: &TerminalMirror, cwd: &str) {
    assert_eq!(
        mirror
            .shared
            .metadata_state
            .lock()
            .unwrap()
            .current
            .live_cwd
            .as_deref(),
        Some(Path::new(cwd))
    );
}

#[test]
fn frames_never_poll_but_changes_resync_and_reattach_refresh() {
    for push in [true, false] {
        let (host, processed) = Host::new(push);
        let (bridge, wakes) = host.bridge();
        host.reply(Some("initial"));
        let mirror = bridge.attach("shell").unwrap();
        assert_eq!(mirror.viewer_count(), 0);
        let drained = host.processed.clone();
        mirror.test_set_after_drain_slice(Some(Arc::new(move || {
            let _ = drained.send(());
        })));
        for seq in 1..=6 {
            host.send(if seq % 2 == 1 {
                TerminalFrame::Output {
                    seq,
                    bytes: b"x".to_vec().into(),
                }
            } else {
                TerminalFrame::Resized {
                    seq,
                    cols: 80 + seq as u16,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    controller: TerminalController::Desktop,
                }
            });
            processed.recv_timeout(WAIT).unwrap();
        }
        assert_eq!(mirror.size(), (86, 24));
        assert_eq!(
            mirror.shared.metadata_state.lock().unwrap().requested_seq,
            0
        );
        assert_eq!(host.calls.load(Ordering::SeqCst), 1);
        for name in [
            "terminal/metadata-changed",
            "session/updated",
            "router/delivery-blocked",
            "daemon/lagged",
        ] {
            host.reply(Some(name));
            bridge.handle_event(&event(name));
            wakes.recv_timeout(WAIT).unwrap();
            assert_cwd(&mirror, name);
        }
        host.reply(Some("resync"));
        host.send(TerminalFrame::Resync);
        wakes.recv_timeout(WAIT).unwrap();
        assert_cwd(&mirror, "resync");
        host.reply(Some("reattach"));
        mirror.reattach().unwrap();
        assert_cwd(&mirror, "reattach");
        assert_eq!(host.calls.load(Ordering::SeqCst), 7);
    }
}

#[test]
fn lag_reconciles_attached_and_attaching_sessions() {
    let (host, _) = Host::new(true);
    let (bridge, wakes) = host.bridge();
    host.reply(Some("first"));
    let first = bridge.attach("first").unwrap();
    let (entered, release) = host.gate(Some("second"));
    let attaching = bridge.clone();
    let thread = thread::spawn(move || attaching.attach("second").unwrap());
    entered.recv_timeout(WAIT).unwrap();
    host.reply(Some("first-new"));
    host.reply(Some("second-new"));
    bridge.handle_event(&event("daemon/lagged"));
    wakes.recv_timeout(WAIT).unwrap();
    assert_cwd(&first, "first-new");
    release.send(()).unwrap();
    let second = thread.join().unwrap();
    wakes.recv_timeout(WAIT).unwrap();
    assert_cwd(&second, "second-new");
    assert_eq!(host.calls.load(Ordering::SeqCst), 4);
}

#[test]
fn transient_failures_recover_and_wake_hidden_mirrors_without_output() {
    for push in [true, false] {
        let (host, _) = Host::new(push);
        let (bridge, wakes) = host.bridge();
        host.reply(None);
        host.reply(Some("connect"));
        let mirror = bridge.attach("shell").unwrap();
        assert_eq!(mirror.viewer_count(), 0);
        wakes.recv_timeout(WAIT).unwrap();
        assert_cwd(&mirror, "connect");
        for trigger in ["change", "reattach", "resync"] {
            host.reply(None);
            host.reply(Some(trigger));
            match trigger {
                "change" => bridge.handle_event(&event("terminal/metadata-changed")),
                "reattach" => mirror.reattach().unwrap(),
                _ => host.send(TerminalFrame::Resync),
            }
            wakes.recv_timeout(WAIT).unwrap();
            assert_cwd(&mirror, trigger);
            assert_eq!(
                mirror.shared.metadata_state.lock().unwrap().max_failed_seq,
                None
            );
        }
        assert_eq!(host.calls.load(Ordering::SeqCst), 8);
    }
}

#[test]
fn retry_budget_restarts_on_a_fresh_event_and_drop_stops_the_actor() {
    let (host, _) = Host::new(true);
    let (bridge, wakes) = host.bridge();
    host.reply(Some("initial"));
    let mirror = bridge.attach("shell").unwrap();
    for _ in 0..=MAX_METADATA_RETRIES {
        host.reply(None);
    }
    bridge.handle_event(&event("terminal/metadata-changed"));
    assert!(wait_until(WAIT, || {
        let state = mirror.shared.metadata_state.lock().unwrap();
        !state.in_flight && host.calls.load(Ordering::SeqCst) == 2 + MAX_METADATA_RETRIES
    }));
    assert!(mirror.test_next_deadline().is_none());
    for _ in 0..MAX_METADATA_RETRIES {
        host.reply(None);
    }
    host.reply(Some("recovered"));
    bridge.handle_event(&event("session/updated"));
    wakes.recv_timeout(WAIT).unwrap();
    assert_cwd(&mirror, "recovered");
    assert_eq!(
        host.calls.load(Ordering::SeqCst),
        3 + 2 * MAX_METADATA_RETRIES
    );

    // Hold the actor until shutdown starts so this check never races the 50 ms timer.
    let release = host.hold_actor(&mirror);
    host.reply(None);
    mirror.refresh_metadata();
    let shared = mirror.shared.clone();
    assert!(shared
        .metadata_state
        .lock()
        .unwrap()
        .max_failed_seq
        .is_some());
    drop(bridge);
    let dropping = thread::spawn(move || drop(mirror));
    assert!(wait_until(WAIT, || shared
        .shutting_down
        .load(Ordering::Acquire)));
    release.send(()).unwrap();
    dropping.join().unwrap();
    assert_eq!(
        host.calls.load(Ordering::SeqCst),
        4 + 2 * MAX_METADATA_RETRIES
    );
}

#[test]
fn a_failed_fetch_cannot_supersede_or_be_cleared_by_an_older_reply() {
    for resync_first in [true, false] {
        let (host, _) = Host::new(true);
        let (bridge, wakes) = host.bridge();
        host.reply(Some("initial"));
        let mirror = bridge.attach("shell").unwrap();
        let (entered, release) = host.gate(Some("A"));
        host.reply(None);
        let (retry_entered, retry_release) = host.gate(Some("B"));
        let trigger = |resync| {
            if resync {
                host.send(TerminalFrame::Resync);
            } else {
                bridge.handle_event(&event("terminal/metadata-changed"));
            }
        };
        trigger(resync_first);
        entered.recv_timeout(WAIT).unwrap();
        trigger(!resync_first);
        assert!(wait_until(WAIT, || {
            let state = mirror.shared.metadata_state.lock().unwrap();
            // The older async change must not suppress a newer failed resync's retry.
            state.max_failed_seq.is_some() && (resync_first || state.consecutive_failures == 1)
        }));
        release.send(()).unwrap();
        wakes.recv_timeout(WAIT).unwrap();
        assert_cwd(&mirror, "A");
        assert!(mirror
            .shared
            .metadata_state
            .lock()
            .unwrap()
            .max_failed_seq
            .is_some());
        retry_entered.recv_timeout(WAIT).unwrap();
        retry_release.send(()).unwrap();
        wakes.recv_timeout(WAIT).unwrap();
        assert_cwd(&mirror, "B");
        assert_eq!(
            mirror.shared.metadata_state.lock().unwrap().max_failed_seq,
            None
        );
        assert_eq!(host.calls.load(Ordering::SeqCst), 4);
    }
}

#[test]
fn fresh_refresh_supersedes_armed_and_requeued_retries() {
    for requeued in [false, true] {
        for fresh in [Some("fresh"), None] {
            let (host, _) = Host::new(true);
            let (bridge, wakes) = host.bridge();
            host.reply(Some("initial"));
            let mirror = bridge.attach("shell").unwrap();
            let resume = host.hold_actor(&mirror);
            let change = || bridge.handle_event(&event("terminal/metadata-changed"));
            let (first_started, fail_first) = host.gate(None);
            let (fresh_started, finish_fresh) = host.gate(fresh);
            change();
            first_started.recv_timeout(WAIT).unwrap();
            if requeued {
                change();
            }
            fail_first.send(()).unwrap();
            if !requeued {
                assert!(wait_until(WAIT, || !mirror
                    .shared
                    .metadata_state
                    .lock()
                    .unwrap()
                    .in_flight));
                change();
            }
            fresh_started.recv_timeout(WAIT).unwrap();
            let (failed, requested) = {
                let state = mirror.shared.metadata_state.lock().unwrap();
                (state.max_failed_seq.unwrap(), state.requested_seq)
            };
            // The actor may have taken the old deadline before processing its cancellation.
            mirror.shared.queue_metadata_refresh(true, Some(failed));
            resume.send(()).unwrap();
            let deadline = mirror.test_next_deadline();
            let (actual, spent) = {
                let state = mirror.shared.metadata_state.lock().unwrap();
                (state.requested_seq, state.consecutive_failures)
            };
            assert_eq!((actual, spent, deadline), (requested, 0, None));
            let mut calls = 3;
            if fresh.is_none() {
                let (retry_started, fail_retry) = host.gate(None);
                host.reply(None);
                host.reply(Some("fresh"));
                let start = Instant::now();
                finish_fresh.send(()).unwrap();
                retry_started.recv_timeout(WAIT).unwrap();
                assert!(start.elapsed() >= Duration::from_millis(50));
                fail_retry.send(()).unwrap();
                calls += MAX_METADATA_RETRIES;
            } else {
                finish_fresh.send(()).unwrap();
            }
            wakes.recv_timeout(WAIT).unwrap();
            assert_cwd(&mirror, "fresh");
            assert_eq!(host.calls.load(Ordering::SeqCst), calls);
            assert!(mirror.test_next_deadline().is_none());
            assert_eq!(
                mirror.shared.metadata_state.lock().unwrap().max_failed_seq,
                None
            );
        }
    }
}
