use super::*;
use base64::Engine;
use runner_core::protocol::{terminal::TerminalSubscription, ClientError};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub struct Fake {
    pub overview: Mutex<Overview>,
    pub events: crate::events::EventChannel,
    pub input: Mutex<Vec<(String, Vec<u8>, InputEvent)>>,
    pub history: Mutex<Vec<usize>>,
    pub released: Mutex<Vec<u64>>,
    pub released_notify: Arc<tokio::sync::Notify>,
    pub detached: Mutex<Vec<(String, u64, u64, bool)>>,
    pub snapshots: AtomicU64,
    overview_calls: AtomicU64,
    overview_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    status_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    status_started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    overview_started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    capture_overview_before_gate: AtomicBool,
    fail_overview: AtomicBool,
    feed_enabled: AtomicBool,
    feed_calls: AtomicU64,
    feed_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    feed_started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    feed_since_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    feed_since_started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    fail_feed_since: AtomicBool,
    requests_enabled: AtomicBool,
    request_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    request_started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    request_order: Mutex<Vec<String>>,
    appended: Mutex<Vec<FeedEntry>>,
    pub bytes: Mutex<Vec<u8>>,
    continuation: Mutex<(Option<char>, usize)>,
    frames: Mutex<Option<Box<dyn TerminalSubscription>>>,
    closed_reason: Mutex<ClosedReason>,
    reject_reattach: AtomicBool,
    attachment_fetch_slots: Arc<tokio::sync::Semaphore>,
    attachment_fetch_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    attachment_fetch_started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    attachment_fetch_gates: Mutex<
        VecDeque<(
            tokio::sync::oneshot::Sender<()>,
            std::sync::mpsc::Receiver<()>,
        )>,
    >,
    attachment_fetch_calls: AtomicU64,
}
impl Default for Fake {
    fn default() -> Self {
        let HostMessage::Result(result) = serde_json::from_slice::<HostMessage>(include_bytes!(
            "../../../runner-core/src/companion/fixtures/result_overview.json"
        ))
        .unwrap() else {
            panic!()
        };
        Self {
            overview: Mutex::new(serde_json::from_value(result.result).unwrap()),
            events: Default::default(),
            input: Default::default(),
            history: Default::default(),
            released: Default::default(),
            released_notify: Default::default(),
            detached: Default::default(),
            snapshots: AtomicU64::new(0),
            overview_calls: AtomicU64::new(0),
            overview_gate: Default::default(),
            status_gate: Default::default(),
            status_started: Default::default(),
            overview_started: Default::default(),
            capture_overview_before_gate: Default::default(),
            fail_overview: Default::default(),
            feed_enabled: AtomicBool::new(false),
            feed_calls: AtomicU64::new(0),
            feed_gate: Default::default(),
            feed_started: Default::default(),
            feed_since_gate: Default::default(),
            feed_since_started: Default::default(),
            fail_feed_since: Default::default(),
            requests_enabled: AtomicBool::new(false),
            request_gate: Default::default(),
            request_started: Default::default(),
            request_order: Default::default(),
            appended: Default::default(),
            bytes: Mutex::new(b"screen".to_vec()),
            continuation: Mutex::new((None, 0)),
            frames: Default::default(),
            closed_reason: Mutex::new(ClosedReason::Exited),
            reject_reattach: AtomicBool::new(false),
            attachment_fetch_slots: Arc::new(tokio::sync::Semaphore::new(
                MAX_ATTACHMENT_FETCH_WORKERS,
            )),
            attachment_fetch_gate: Default::default(),
            attachment_fetch_started: Default::default(),
            attachment_fetch_gates: Default::default(),
            attachment_fetch_calls: AtomicU64::new(0),
        }
    }
}
impl Fake {
    fn request_gate(&self, name: String) -> core::Result<()> {
        if !self.requests_enabled.load(Ordering::Relaxed) {
            return Err(Failure(
                ErrorCode::UnknownRequest,
                "The host does not serve that request.",
                None,
            ));
        }
        self.request_order.lock().unwrap().push(name);
        let gate = self.request_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            if let Some(started) = self.request_started.lock().unwrap().take() {
                let _ = started.send(());
            }
            gate.recv().unwrap();
        }
        Ok(())
    }
}
#[derive(Default)]
struct TestQueue {
    state: Mutex<(VecDeque<TerminalFrame>, bool)>,
    ready: std::sync::Condvar,
}
struct Frames(Arc<TestQueue>);
impl TerminalSubscription for Frames {
    fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
        let mut state = self.0.state.lock().unwrap();
        loop {
            if let Some(frame) = state.0.pop_front() {
                return Ok(frame);
            }
            if state.1 {
                return Err(ClientError::msg("closed"));
            }
            state = self.0.ready.wait(state).unwrap();
        }
    }
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        let queue = self.0.clone();
        Arc::new(move || {
            queue.state.lock().unwrap().1 = true;
            queue.ready.notify_one();
        })
    }
}
impl Core for Fake {
    fn feed_since(&self, _: &str, cursor: u64) -> core::Result<feed::Updates> {
        if !self.requests_enabled.load(Ordering::Relaxed)
            && !self.feed_enabled.load(Ordering::Relaxed)
        {
            return Err(Failure(
                ErrorCode::UnknownRequest,
                "The host does not serve that request.",
                None,
            ));
        }
        let entries = std::mem::take(&mut *self.appended.lock().unwrap());
        let gate = self.feed_since_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            if let Some(started) = self.feed_since_started.lock().unwrap().take() {
                let _ = started.send(());
            }
            gate.recv().unwrap();
        }
        if self.fail_feed_since.load(Ordering::Relaxed) {
            return Err(Failure(ErrorCode::Failed, "test feed failure", None));
        }
        Ok(feed::Updates {
            cursor: cursor + entries.len() as u64,
            entries,
            more: false,
        })
    }
    fn action(&self, request: ActionRequest) -> core::Result<serde_json::Value> {
        self.request_gate(format!("action-{}", request.id()))?;
        if let ActionRequest::Layout { name, .. } = request {
            self.overview.lock().unwrap().tabs[0].name = name;
        }
        Ok(serde_json::json!({"session":"action-result"}))
    }
    fn feed_cursor(&self, mission: &str) -> core::Result<u64> {
        self.request_gate(format!("follow-{mission}"))?;
        Ok(17)
    }
    fn feed(&self, request: FeedRequest) -> core::Result<FeedPage> {
        if !self.feed_enabled.load(Ordering::Relaxed) {
            return Err(Failure(
                ErrorCode::UnknownRequest,
                "The host does not serve that request.",
                None,
            ));
        }
        self.feed_calls.fetch_add(1, Ordering::Relaxed);
        let gate = self.feed_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            if let Some(started) = self.feed_started.lock().unwrap().take() {
                let _ = started.send(());
            }
            gate.recv().unwrap();
        }
        Ok(FeedPage {
            goal: None,
            entries: vec![],
            before: Some(request.id.to_string()),
        })
    }
    fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
        let snapshot = self
            .overview
            .lock()
            .unwrap()
            .sessions
            .iter()
            .map(|(id, session)| (id.clone(), session.status.clone()))
            .collect();
        let gate = self.status_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            if let Some(started) = self.status_started.lock().unwrap().take() {
                let _ = started.send(());
            }
            gate.recv().unwrap();
        }
        Ok(snapshot)
    }
    fn overview(&self) -> core::Result<Overview> {
        self.overview_calls.fetch_add(1, Ordering::Relaxed);
        let fail = self.fail_overview.swap(false, Ordering::Relaxed);
        let captured = self
            .capture_overview_before_gate
            .load(Ordering::Relaxed)
            .then(|| self.overview.lock().unwrap().clone());
        let gate = self.overview_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            if let Some(started) = self.overview_started.lock().unwrap().take() {
                let _ = started.send(());
            }
            gate.recv().unwrap();
        }
        if fail {
            return Err(Failure(ErrorCode::Failed, "test overview failure", None));
        }
        Ok(captured.unwrap_or_else(|| self.overview.lock().unwrap().clone()))
    }
    fn subscribe(&self) -> core::Result<broadcast::Receiver<AppEvent>> {
        Ok(self.events.subscribe())
    }
    fn attach(
        self: Arc<Self>,
        session: &str,
        history: usize,
        _channel: u64,
    ) -> core::Result<core::Attachment> {
        self.history.lock().unwrap().push(history);
        let subscriber_id = self.snapshots.fetch_add(1, Ordering::Relaxed) + 1;
        let (preceding_char, unfinished_len) = *self.continuation.lock().unwrap();
        let terminal = TerminalAttachment {
            subscriber_id,
            snapshot: TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: false,
                seq: subscriber_id * 10,
                activity: None,
                format: Default::default(),
                unavailable: false,
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                title_stack: Vec::new(),
                controller: TerminalController::Desktop,
                bytes: self.bytes.lock().unwrap().clone(),
                stream: None,
                unfinished_len,
                preceding_char,
            },
            frames: self
                .frames
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| Box::new(Frames(Arc::new(TestQueue::default())))),
        };
        let session = session.to_owned();
        Ok(core::Attachment {
            terminal,
            resync: Arc::new(move |channel| {
                self.clone()
                    .attach(&session, history, channel)
                    .map(|a| a.terminal)
            }),
        })
    }
    fn resize(
        &self,
        _: &str,
        _: u64,
        _: &str,
        _: (u16, u16),
        _: (u16, u16),
        _: Control,
    ) -> core::Result<()> {
        Ok(())
    }
    fn input(&self, session: &str, _: u64, bytes: &[u8]) -> core::Result<()> {
        self.input
            .lock()
            .unwrap()
            .push((session.into(), bytes.to_vec(), classify_input(bytes)));
        Ok(())
    }
    fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
        self.detached
            .lock()
            .unwrap()
            .push((session.to_owned(), subscriber, channel, release));
    }
    fn reattach_channel(&self, _: &str, _: u64, _: u64) -> core::Result<bool> {
        Ok(!self.reject_reattach.load(Ordering::Relaxed))
    }
    fn closed_reason(&self, _: &str) -> ClosedReason {
        self.closed_reason.lock().unwrap().clone()
    }
    fn release_channel(&self, channel: u64) {
        self.released.lock().unwrap().push(channel);
        self.released_notify.notify_waiters();
    }
    fn attachment_fetch_slots(&self) -> Arc<tokio::sync::Semaphore> {
        Arc::clone(&self.attachment_fetch_slots)
    }
    fn attachment_fetch(
        &self,
        request: AttachmentFetchRequest,
    ) -> core::Result<AttachmentFetchResult> {
        self.attachment_fetch_calls.fetch_add(1, Ordering::Relaxed);
        let queued = self.attachment_fetch_gates.lock().unwrap().pop_front();
        if let Some((started, gate)) = queued {
            let _ = started.send(());
            let _ = gate.recv();
        } else {
            let gate = self.attachment_fetch_gate.lock().unwrap().take();
            if let Some(gate) = gate {
                if let Some(started) = self.attachment_fetch_started.lock().unwrap().take() {
                    let _ = started.send(());
                }
                let _ = gate.recv();
            }
        }
        Ok(AttachmentFetchResult {
            total_bytes: 4,
            offset: request.offset,
            data: TerminalBytes(b"data".to_vec()),
            eof: true,
            media_type: Some("image/jpeg".into()),
        })
    }
}
fn request(value: serde_json::Value) -> ClientMessage {
    ClientMessage::decode(&serde_json::to_vec(&value).unwrap()).unwrap()
}
async fn next(adapter: &mut Adapter) -> serde_json::Value {
    loop {
        if let Some(bytes) = adapter.next(true).await.unwrap() {
            return serde_json::from_slice(&bytes).unwrap();
        }
        assert!(
            adapter.overview_work.is_some()
                || adapter.request_work.is_some()
                || adapter.status_work.is_some()
                || adapter.feed_read.is_some()
                || adapter.feed_ready.is_some()
                || adapter.output_due.is_some()
                || adapter.overview_due.is_some()
                || adapter.action_work.is_some()
                || adapter.mission_write_work.is_some()
                || !adapter.attachment_fetch_work.is_empty()
                || !adapter.terminal_work.is_empty()
                || !adapter.forks.is_empty(),
            "no pending message"
        );
        adapter.changed().await.unwrap();
    }
}
async fn next_non_overview(adapter: &mut Adapter) -> serde_json::Value {
    loop {
        let message = next(adapter).await;
        if message["type"] != "overview" {
            return message;
        }
    }
}
// An overview that finishes before the status scan carries the change and supersedes its status push.
async fn next_stopped(adapter: &mut Adapter, session: &str) {
    loop {
        let message = next(adapter).await;
        let status = match message["type"].as_str() {
            Some("status") => &message["status"],
            Some("overview") => &message["sessions"][session]["status"],
            _ => panic!("expected the stopped status, got {message}"),
        };
        if status == "stopped" {
            return;
        }
    }
}
async fn attach(adapter: &mut Adapter, session: &str) {
    adapter.request(request(serde_json::json!({"type":"attach","id":1,"session":session,"cols":80,"rows":24,"control":"take","history":2}))).await.unwrap();
    while !adapter.terminal_work.is_empty() {
        adapter.changed().await.unwrap();
    }
    assert_eq!(next(adapter).await["type"], "result");
}
fn quiet(adapter: &mut Adapter) {
    for stream in &adapter.streams {
        stream.queue.lock().unwrap().ended = false;
    }
}
#[tokio::test]
async fn overview_matches_the_golden_and_unserved_requests_remain_unknown() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 7, "browser".into()).unwrap();
    adapter
        .request(request(serde_json::json!({"type":"overview","id":11})))
        .await
        .unwrap();
    let golden: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../runner-core/src/companion/fixtures/result_overview.json"
    ))
    .unwrap();
    assert_eq!(next(&mut adapter).await["result"], golden["result"]);
    for (i, fixture) in [
        include_str!("../../../runner-core/src/companion/fixtures/feed_request.json"),
        include_str!("../../../runner-core/src/companion/fixtures/follow.json"),
        r#"{"type":"settings","id":1}"#,
        include_str!("../../../runner-core/src/companion/fixtures/answer.json"),
        include_str!("../../../runner-core/src/companion/fixtures/post.json"),
        include_str!("../../../runner-core/src/companion/fixtures/role.json"),
        include_str!("../../../runner-core/src/companion/fixtures/crew.json"),
        include_str!("../../../runner-core/src/companion/fixtures/create_role.json"),
        include_str!("../../../runner-core/src/companion/fixtures/update_role.json"),
        include_str!("../../../runner-core/src/companion/fixtures/delete_role.json"),
        include_str!("../../../runner-core/src/companion/fixtures/create_crew.json"),
        include_str!("../../../runner-core/src/companion/fixtures/update_crew.json"),
        include_str!("../../../runner-core/src/companion/fixtures/delete_crew.json"),
        include_str!("../../../runner-core/src/companion/fixtures/add_slot.json"),
        include_str!("../../../runner-core/src/companion/fixtures/update_slot.json"),
        include_str!("../../../runner-core/src/companion/fixtures/remove_slot.json"),
        include_str!("../../../runner-core/src/companion/fixtures/reorder_slots.json"),
        include_str!("../../../runner-core/src/companion/fixtures/set_lead.json"),
    ]
    .iter()
    .enumerate()
    {
        let mut value: serde_json::Value = serde_json::from_str(fixture).unwrap();
        value["id"] = i.into();
        adapter.request(request(value)).await.unwrap();
        let reply = next(&mut adapter).await;
        assert_eq!(reply["code"], "unknownRequest");
        assert_eq!(reply["id"], i);
    }
    drop(adapter);
    tokio::time::timeout(Duration::from_secs(2), async {
        while fake.released.lock().unwrap().as_slice() != [7] {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test(start_paused = true)]
async fn overview_coalesces_and_delivers_the_final_change_and_status() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter
        .request(request(serde_json::json!({"type":"overview","id":1})))
        .await
        .unwrap();
    next(&mut adapter).await;
    fake.events.emit("chat/layout-changed", &());
    adapter.changed().await.unwrap();
    adapter.changed().await.unwrap();
    assert_eq!(next(&mut adapter).await["type"], "overview");
    let id = fake
        .overview
        .lock()
        .unwrap()
        .sessions
        .keys()
        .next()
        .unwrap()
        .clone();
    for name in ["second", "last"] {
        {
            let mut overview = fake.overview.lock().unwrap();
            overview.tabs[0].name = name.into();
            overview.sessions.get_mut(&id).unwrap().status.unread = true;
        }
        fake.events.emit("chat/tab-attention-changed", &());
        adapter.changed().await.unwrap();
    }
    assert_eq!(next(&mut adapter).await["type"], "status");
    assert!(adapter.next(false).await.unwrap().is_none());
    tokio::time::advance(Duration::from_millis(250)).await;
    adapter.changed().await.unwrap();
    assert_eq!(next(&mut adapter).await["tabs"][0]["name"], "last");
}

#[tokio::test(start_paused = true)]
async fn a_host_palette_change_pushes_the_overview() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter
        .request(request(serde_json::json!({"type":"overview","id":1})))
        .await
        .unwrap();
    next(&mut adapter).await;
    fake.events.emit("terminal/palette", &());
    adapter.changed().await.unwrap();
    adapter.changed().await.unwrap();
    assert_eq!(next(&mut adapter).await["type"], "overview");
}

#[tokio::test]
async fn an_old_status_worker_cannot_undo_a_newer_explicit_overview_snapshot() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter.initialize().await.unwrap();
    let old = adapter.statuses.clone();
    let session = old.keys().next().unwrap().clone();
    let (release, held) = tokio::sync::oneshot::channel();
    adapter.status_work = Some(tokio::spawn(async move {
        held.await.unwrap();
        Ok(old)
    }));
    adapter.status_started_revision = adapter.status_revision;
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut(&session)
        .unwrap()
        .status
        .unread = true;
    adapter
        .request(request(serde_json::json!({"type":"overview","id":99})))
        .await
        .unwrap();
    loop {
        let message = next(&mut adapter).await;
        if message["id"] == 99 {
            break;
        }
    }
    assert!(adapter.statuses[&session].unread);
    release.send(()).unwrap();
    while adapter.status_work.is_some() {
        adapter.changed().await.unwrap();
    }
    assert!(adapter.statuses[&session].unread);
    while let Some(bytes) = adapter.next(false).await.unwrap() {
        let message: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        if message["type"] == "status" {
            assert_eq!(message["unread"], true);
        }
    }
}

#[tokio::test]
async fn debounced_overview_work_survives_cancellation_without_duplicate_scans() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter.initialize().await.unwrap();
    tokio::time::pause();
    adapter.last_overview = Some(Instant::now());
    for _ in 0..32 {
        fake.events.emit("event/appended", &());
        adapter.changed().await.unwrap();
    }
    assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 0);
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.overview_gate.lock().unwrap() = Some(gate);
    *fake.overview_started.lock().unwrap() = Some(started);
    tokio::time::advance(Duration::from_millis(250)).await;
    while adapter.overview_work.is_none() {
        adapter.changed().await.unwrap();
    }
    ready.await.unwrap();
    while adapter.status_work.is_some() || !adapter.events.is_empty() {
        adapter.changed().await.unwrap();
    }
    tokio::time::resume();
    for _ in 0..16 {
        assert!(
            tokio::time::timeout(Duration::from_millis(1), adapter.changed())
                .await
                .is_err()
        );
        assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 1);
    }
    fake.overview.lock().unwrap().tabs[0].name = "Final tab".into();
    let id = fake
        .overview
        .lock()
        .unwrap()
        .sessions
        .keys()
        .next()
        .unwrap()
        .clone();
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut(&id)
        .unwrap()
        .status
        .unread = true;
    fake.events.emit("chat/tab-attention-changed", &());
    adapter.changed().await.unwrap();
    assert_eq!(next(&mut adapter).await["type"], "status");
    assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 1);
    release.send(()).unwrap();
    assert_eq!(next(&mut adapter).await["tabs"][0]["name"], "Final tab");
    assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn slow_actions_and_follows_keep_terminals_live_and_preserve_request_order() {
    for slow in ["action", "follow"] {
        let fake = Arc::new(Fake::default());
        fake.requests_enabled.store(true, Ordering::Relaxed);
        let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
        attach(&mut adapter, "a").await;
        next(&mut adapter).await;
        next(&mut adapter).await;
        let (release, gate) = std::sync::mpsc::channel();
        let (started, ready) = tokio::sync::oneshot::channel();
        *fake.request_gate.lock().unwrap() = Some(gate);
        *fake.request_started.lock().unwrap() = Some(started);
        let first = if slow == "action" {
            serde_json::json!({"type":"rename","id":100,"target":{"kind":"session","id":"a"},"name":"first"})
        } else {
            serde_json::json!({"type":"follow","id":100,"mission":"m"})
        };
        adapter.request(request(first)).await.unwrap();
        ready.await.unwrap();
        for queued in [
            serde_json::json!({"type":"follow","id":101,"mission":"m"}),
            serde_json::json!({"type":"unfollow","id":102,"mission":"m"}),
            serde_json::json!({"type":"rename","id":103,"target":{"kind":"session","id":"a"},"name":"last"}),
        ] {
            adapter.request(request(queued)).await.unwrap();
        }
        assert!(adapter.requests.len() <= 3 && adapter.actions.len() <= 1);
        let mut ids = std::collections::BTreeSet::new();
        adapter
            .request(request(
                serde_json::json!({"type":"input","id":999,"session":"a","data":"eA=="}),
            ))
            .await
            .unwrap();
        loop {
            let reply = next(&mut adapter).await;
            assert_eq!(reply["type"], "result");
            let id = reply["id"].as_u64().unwrap();
            if id == 999 {
                break;
            }
            ids.insert(id);
        }
        assert!(!ids.contains(&100));
        assert_eq!(fake.input.lock().unwrap()[0].1, b"x");
        adapter.streams[0]
            .queue
            .lock()
            .unwrap()
            .push(TerminalFrame::Output {
                seq: 11,
                bytes: b"live output".to_vec().into(),
            });
        loop {
            let msg = next(&mut adapter).await;
            if msg["type"] == "output" {
                break;
            }
            assert_eq!(msg["type"], "result");
            ids.insert(msg["id"].as_u64().unwrap());
        }
        release.send(()).unwrap();
        while ids.len() < 4 {
            let reply = next(&mut adapter).await;
            assert_eq!(reply["type"], "result");
            ids.insert(reply["id"].as_u64().unwrap());
        }
        assert_eq!(ids, (100..104).collect());
        assert!(!adapter.feeds.contains_key("m"));
        let order = fake.request_order.lock().unwrap();
        assert_eq!(order.len(), 3);
        if slow == "action" {
            assert!(
                order.iter().position(|s| s == "action-100").unwrap()
                    < order.iter().position(|s| s == "action-103").unwrap()
            );
        } else {
            assert_eq!(order.iter().filter(|s| s.as_str() == "follow-m").count(), 2);
        }
        assert!(adapter.requests.is_empty() && adapter.request_work.is_none());
    }
}

#[tokio::test]
async fn a_slow_fork_does_not_block_actions_feed_or_follow() {
    let fake = Arc::new(Fake::default());
    fake.requests_enabled.store(true, Ordering::Relaxed);
    fake.feed_enabled.store(true, Ordering::Relaxed);
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.request_gate.lock().unwrap() = Some(gate);
    *fake.request_started.lock().unwrap() = Some(started);
    adapter
        .request(request(
            serde_json::json!({"type":"fork","id":100,"session":"a","cols":80,"rows":24}),
        ))
        .await
        .unwrap();
    ready.await.unwrap();
    for queued in [
        serde_json::json!({"type":"rename","id":101,"target":{"kind":"session","id":"a"},"name":"new"}),
        serde_json::json!({"type":"feed","id":102,"mission":"m","limit":20}),
        serde_json::json!({"type":"follow","id":103,"mission":"m"}),
    ] {
        adapter.request(request(queued)).await.unwrap();
    }
    let mut replies = std::collections::BTreeSet::new();
    for _ in 0..3 {
        let reply = next(&mut adapter).await;
        assert_eq!(reply["type"], "result");
        replies.insert(reply["id"].as_u64().unwrap());
    }
    assert_eq!(replies, (101..104).collect());
    assert_eq!(adapter.forks.len(), 1);
    assert!(adapter.feeds.contains_key("m"));
    for id in 104..112 {
        adapter
            .request(request(
                serde_json::json!({"type":"fork","id":id,"session":"a","cols":80,"rows":24}),
            ))
            .await
            .unwrap();
    }
    assert_eq!(adapter.forks.len(), 8);
    let refused = next(&mut adapter).await;
    assert_eq!(refused["type"], "error");
    assert_eq!(refused["id"], 111);
    release.send(()).unwrap();
    let mut replies = std::collections::BTreeSet::new();
    for _ in 0..8 {
        let reply = next(&mut adapter).await;
        assert_eq!(reply["type"], "result");
        replies.insert(reply["id"].as_u64().unwrap());
    }
    assert_eq!(replies, std::iter::once(100).chain(104..111).collect());
    assert!(adapter.forks.is_empty());
}

#[tokio::test]
async fn unfollow_cleanup_ids_share_the_existing_encoded_byte_budget() {
    let fake = Arc::new(Fake::default());
    fake.requests_enabled.store(true, Ordering::Relaxed);
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.request_gate.lock().unwrap() = Some(gate);
    *fake.request_started.lock().unwrap() = Some(started);
    adapter
        .request(request(
            serde_json::json!({"type":"follow","id":1,"mission":"m"}),
        ))
        .await
        .unwrap();
    ready.await.unwrap();
    adapter
        .request(request(
            serde_json::json!({"type":"unfollow","id":2,"mission":"m"}),
        ))
        .await
        .unwrap();
    let reserved = adapter.cleanup_bytes;
    adapter.in_flight(MAX_MESSAGE_SIZE - 2 * reserved);
    adapter
        .request(request(
            serde_json::json!({"type":"unfollow","id":3,"mission":"m"}),
        ))
        .await
        .unwrap();
    assert_eq!(adapter.cleanup_bytes, 2 * reserved);
    assert_eq!(adapter.requests.len(), 1);
    assert_eq!(
        adapter
            .request(request(
                serde_json::json!({"type":"unfollow","id":4,"mission":"m"})
            ))
            .await,
        Err("reply queue full")
    );
    assert_eq!(adapter.cleanup_bytes, 2 * reserved);
    adapter.in_flight(0);
    release.send(()).unwrap();
    for id in 1..4 {
        assert_eq!(next(&mut adapter).await["id"], id);
    }
    assert!(adapter.feeds.is_empty());
    assert_eq!(adapter.cleanup_bytes, 0);
}

#[tokio::test]
async fn saturated_feed_work_reserves_and_coalesces_unfollow_cleanup() {
    let fake = Arc::new(Fake::default());
    fake.requests_enabled.store(true, Ordering::Relaxed);
    fake.feed_enabled.store(true, Ordering::Relaxed);
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter.feeds.insert(
        "active".into(),
        FeedSubscription {
            cursor: 0,
            dirty: false,
        },
    );
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.request_gate.lock().unwrap() = Some(gate);
    *fake.request_started.lock().unwrap() = Some(started);
    adapter
        .request(request(
            serde_json::json!({"type":"follow","id":100,"mission":"pending"}),
        ))
        .await
        .unwrap();
    ready.await.unwrap();
    for id in 101..108 {
        adapter
            .request(request(
                serde_json::json!({"type":"feed","id":id,"mission":"m","limit":20}),
            ))
            .await
            .unwrap();
    }
    for (id, mission) in [
        (200, "active"),
        (201, "pending"),
        (202, "pending"),
        (203, "unrelated"),
    ] {
        adapter
            .request(request(
                serde_json::json!({"type":"unfollow","id":id,"mission":mission}),
            ))
            .await
            .unwrap();
    }
    assert!(!adapter.feeds.contains_key("active"));
    assert_eq!(adapter.feed_outstanding, 8);
    assert_eq!(adapter.requests.len(), 8);
    assert!(
        matches!(adapter.requests.back(), Some(FeedJob::Unfollow {ids, ..}) if ids == &[201,202])
    );
    assert!(adapter.cleanup_bytes > 0 && adapter.cleanup_bytes < MAX_MESSAGE_SIZE);
    for id in [200, 203] {
        assert_eq!(next(&mut adapter).await["id"], id);
    }
    release.send(()).unwrap();
    for id in (100..108).chain([201, 202]) {
        let reply = next(&mut adapter).await;
        assert_eq!(reply["type"], "result");
        assert_eq!(reply["id"], id);
    }
    assert!(adapter.feeds.is_empty());
    assert_eq!(adapter.feed_outstanding, 0);
    assert_eq!(adapter.cleanup_bytes, 0);
    assert!(adapter.request_work.is_none() && adapter.requests.is_empty());
}

#[tokio::test]
async fn explicit_overview_after_mutation_waits_for_a_fresh_bounded_scan() {
    for mutation in ["layout", "external"] {
        let fake = Arc::new(Fake::default());
        fake.requests_enabled.store(true, Ordering::Relaxed);
        fake.capture_overview_before_gate
            .store(true, Ordering::Relaxed);
        {
            let mut overview = fake.overview.lock().unwrap();
            let session = overview.sessions.values().next().unwrap().clone();
            overview.sessions.insert("a".into(), session);
        }
        let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
        attach(&mut adapter, "a").await;
        next(&mut adapter).await;
        next(&mut adapter).await;
        quiet(&mut adapter);
        let (release, gate) = std::sync::mpsc::channel();
        let (started, ready) = tokio::sync::oneshot::channel();
        *fake.overview_gate.lock().unwrap() = Some(gate);
        *fake.overview_started.lock().unwrap() = Some(started);
        fake.events.emit("chat/layout-changed", &());
        while adapter.overview_work.is_none() {
            adapter.changed().await.unwrap();
        }
        ready.await.unwrap();
        if mutation == "layout" {
            adapter.request(request(serde_json::json!({"type":"layout","id":50,"target":{"kind":"tab","id":"tab"},"name":"Updated","panes":{"id":"p","session":"a"},"shells":[]}))).await.unwrap();
            assert_eq!(next(&mut adapter).await["id"], 50);
        } else {
            fake.overview.lock().unwrap().tabs[0].name = "Updated".into();
        }
        for id in 100..109 {
            adapter
                .request(request(serde_json::json!({"type":"overview","id":id})))
                .await
                .unwrap();
        }
        let refused = next(&mut adapter).await;
        assert_eq!(refused["type"], "error");
        assert_eq!(refused["id"], 108);
        adapter
            .request(request(
                serde_json::json!({"type":"input","id":999,"session":"a","data":"eA=="}),
            ))
            .await
            .unwrap();
        assert_eq!(next(&mut adapter).await["id"], 999);
        assert_eq!(fake.input.lock().unwrap()[0].1, b"x");
        adapter.streams[0]
            .queue
            .lock()
            .unwrap()
            .push(TerminalFrame::Output {
                seq: 11,
                bytes: b"live output".to_vec().into(),
            });
        assert_eq!(next(&mut adapter).await["type"], "output");
        assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 1);
        let (release_next, gate) = std::sync::mpsc::channel();
        let (started, ready_next) = tokio::sync::oneshot::channel();
        *fake.overview_gate.lock().unwrap() = Some(gate);
        *fake.overview_started.lock().unwrap() = Some(started);
        release.send(()).unwrap();
        let old = next(&mut adapter).await;
        assert_eq!(old["type"], "overview");
        assert_ne!(old["tabs"][0]["name"], "Updated");
        ready_next.await.unwrap();
        assert_eq!(adapter.overview_waiters.len(), 8);
        assert!(adapter.overview_next.is_empty());
        adapter
            .request(request(
                serde_json::json!({"type":"input","id":998,"session":"a","data":"eQ=="}),
            ))
            .await
            .unwrap();
        assert_eq!(next(&mut adapter).await["id"], 998);
        assert_eq!(fake.input.lock().unwrap()[1].1, b"y");
        adapter.streams[0]
            .queue
            .lock()
            .unwrap()
            .push(TerminalFrame::Output {
                seq: 12,
                bytes: b"still live".to_vec().into(),
            });
        assert_eq!(next(&mut adapter).await["type"], "output");
        assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 2);
        release_next.send(()).unwrap();
        let mut ids = std::collections::BTreeSet::new();
        while ids.len() < 8 {
            let reply = next(&mut adapter).await;
            if reply["type"] != "result" {
                continue;
            }
            assert_eq!(reply["result"]["tabs"][0]["name"], "Updated", "{mutation}");
            assert!(ids.insert(reply["id"].as_u64().unwrap()));
        }
        assert_eq!(ids, (100..108).collect());
        assert!(
            adapter.overview_waiters.is_empty()
                && adapter.overview_next.is_empty()
                && adapter.overview_replies.is_empty()
        );
        assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 2);
    }
}

#[tokio::test]
async fn explicit_overview_waiters_form_bounded_batches_without_stalling_terminal_io() {
    let fake = Arc::new(Fake::default());
    {
        let mut overview = fake.overview.lock().unwrap();
        let session = overview.sessions.values().next().unwrap().clone();
        overview.sessions.insert("a".into(), session);
    }
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    attach(&mut adapter, "a").await;
    next(&mut adapter).await;
    next(&mut adapter).await;
    quiet(&mut adapter);
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.overview_gate.lock().unwrap() = Some(gate);
    *fake.overview_started.lock().unwrap() = Some(started);
    adapter
        .request(request(serde_json::json!({"type":"overview","id":100})))
        .await
        .unwrap();
    ready.await.unwrap();
    for id in 101..109 {
        adapter
            .request(request(serde_json::json!({"type":"overview","id":id})))
            .await
            .unwrap();
    }
    let refused = next(&mut adapter).await;
    assert_eq!(refused["type"], "error");
    assert_eq!(refused["id"], 108);
    adapter
        .request(request(
            serde_json::json!({"type":"input","id":999,"session":"a","data":"eA=="}),
        ))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["id"], 999);
    assert_eq!(fake.input.lock().unwrap()[0].1, b"x");
    adapter.streams[0]
        .queue
        .lock()
        .unwrap()
        .push(TerminalFrame::Output {
            seq: 11,
            bytes: b"live output".to_vec().into(),
        });
    assert_eq!(next(&mut adapter).await["type"], "output");
    assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 1);
    release.send(()).unwrap();
    for id in 100..108 {
        assert_eq!(next(&mut adapter).await["id"], id);
    }
    assert!(adapter.overview_waiters.is_empty() && adapter.overview_replies.is_empty());
    assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn background_overview_errors_do_not_fail_later_admitted_requests() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.overview_gate.lock().unwrap() = Some(gate);
    *fake.overview_started.lock().unwrap() = Some(started);
    fake.fail_overview.store(true, Ordering::Relaxed);
    adapter.overview_broadcast = true;
    adapter.start_overview();
    ready.await.unwrap();
    fake.overview.lock().unwrap().tabs[0].name = "Recovered".into();
    for id in 1..4 {
        adapter
            .request(request(serde_json::json!({"type":"overview","id":id})))
            .await
            .unwrap();
    }
    release.send(()).unwrap();
    for id in 1..4 {
        let reply = next(&mut adapter).await;
        assert_eq!(reply["type"], "result");
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["tabs"][0]["name"], "Recovered");
    }
    assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 2);
    assert!(
        adapter.overview_waiters.is_empty()
            && adapter.overview_next.is_empty()
            && adapter.overview_replies.is_empty()
    );
}

#[tokio::test]
async fn overview_errors_only_fail_their_admitted_batch_and_later_requests_start_fresh() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.overview_gate.lock().unwrap() = Some(gate);
    *fake.overview_started.lock().unwrap() = Some(started);
    adapter
        .request(request(serde_json::json!({"type":"overview","id":1})))
        .await
        .unwrap();
    ready.await.unwrap();
    for id in [2, 3] {
        adapter
            .request(request(serde_json::json!({"type":"overview","id":id})))
            .await
            .unwrap();
    }
    let (release_next, gate) = std::sync::mpsc::channel();
    let (started, ready_next) = tokio::sync::oneshot::channel();
    *fake.overview_gate.lock().unwrap() = Some(gate);
    *fake.overview_started.lock().unwrap() = Some(started);
    fake.fail_overview.store(true, Ordering::Relaxed);
    release.send(()).unwrap();
    let first = next(&mut adapter).await;
    assert_eq!(first["type"], "result");
    assert_eq!(first["id"], 1);
    ready_next.await.unwrap();
    fake.overview.lock().unwrap().tabs[0].name = "After failure".into();
    adapter
        .request(request(serde_json::json!({"type":"overview","id":4})))
        .await
        .unwrap();
    assert_eq!(adapter.overview_next, [4]);
    release_next.send(()).unwrap();
    for id in [2, 3] {
        let failed = next(&mut adapter).await;
        assert_eq!(failed["type"], "error");
        assert_eq!(failed["id"], id);
        assert_eq!(failed["code"], "failed");
    }
    let last = next(&mut adapter).await;
    assert_eq!(last["type"], "result");
    assert_eq!(last["id"], 4);
    assert_eq!(last["result"]["tabs"][0]["name"], "After failure");
    assert_eq!(fake.overview_calls.load(Ordering::Relaxed), 3);
    assert!(
        adapter.overview_waiters.is_empty()
            && adapter.overview_next.is_empty()
            && adapter.overview_replies.is_empty()
    );
}

#[tokio::test]
async fn follow_catches_an_append_during_cursor_work_without_another_event() {
    let fake = Arc::new(Fake::default());
    fake.requests_enabled.store(true, Ordering::Relaxed);
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.request_gate.lock().unwrap() = Some(gate);
    *fake.request_started.lock().unwrap() = Some(started);
    adapter
        .request(request(
            serde_json::json!({"type":"follow","id":1,"mission":"m"}),
        ))
        .await
        .unwrap();
    ready.await.unwrap();
    let entry = FeedEntry {
        id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
        ts: chrono::Utc::now().to_rfc3339(),
        from: "coder".into(),
        to: vec![],
        content: FeedContent::Message {
            attachment_count: 0,
            attachments: vec![],
            text: "during Follow".into(),
            question: None,
        },
    };
    fake.appended.lock().unwrap().push(entry.clone());
    fake.events
        .emit("event/appended", &serde_json::json!({"mission_id":"m"}));
    adapter.changed().await.unwrap();
    assert!(!adapter.feeds.contains_key("m"));
    release.send(()).unwrap();
    // The append also schedules an overview broadcast, which may land before the follow reply.
    assert_eq!(next_non_overview(&mut adapter).await["id"], 1);
    let pushed = next_non_overview(&mut adapter).await;
    assert_eq!(pushed["type"], "feedAppended");
    assert_eq!(pushed["entries"][0]["id"], entry.id);
}

#[tokio::test]
async fn slow_feed_pages_keep_input_output_live_with_bounded_requests_and_matching_ids() {
    let fake = Arc::new(Fake::default());
    fake.feed_enabled.store(true, Ordering::Relaxed);
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    attach(&mut adapter, "a").await;
    next(&mut adapter).await;
    next(&mut adapter).await;
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.feed_gate.lock().unwrap() = Some(gate);
    *fake.feed_started.lock().unwrap() = Some(started);
    for id in 100..109 {
        adapter
            .request(request(
                serde_json::json!({"type":"feed","id":id,"mission":"m","limit":20}),
            ))
            .await
            .unwrap();
    }
    ready.await.unwrap();
    assert_eq!(adapter.requests.len(), 7);
    assert_eq!(fake.feed_calls.load(Ordering::Relaxed), 1);
    let refused = next(&mut adapter).await;
    assert_eq!(refused["type"], "error");
    assert_eq!(refused["id"], 108);
    adapter
        .request(request(
            serde_json::json!({"type":"input","id":999,"session":"a","data":"eA=="}),
        ))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["id"], 999);
    assert_eq!(fake.input.lock().unwrap()[0].1, b"x");
    adapter.streams[0]
        .queue
        .lock()
        .unwrap()
        .push(TerminalFrame::Output {
            seq: 11,
            bytes: b"live output".to_vec().into(),
        });
    assert_eq!(next(&mut adapter).await["type"], "output");
    assert_eq!(fake.feed_calls.load(Ordering::Relaxed), 1);
    release.send(()).unwrap();
    for id in 100..108 {
        let reply = next(&mut adapter).await;
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["before"], id.to_string());
    }
    assert_eq!(fake.feed_calls.load(Ordering::Relaxed), 8);
    assert!(adapter.requests.is_empty() && adapter.request_work.is_none());
}

#[tokio::test]
async fn credit_stalled_state_pushes_coalesce_at_the_tail_without_dropping_replies() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let mut overview = fake.overview.lock().unwrap().clone();
    overview.tabs[0].name = "x".repeat(300 * 1024);
    adapter
        .push(HostMessage::Overview(overview.clone()))
        .unwrap();
    let in_flight = adapter.next(false).await.unwrap().unwrap();
    adapter.in_flight(in_flight.len());
    adapter
        .push(HostMessage::Result(ResultMessage {
            id: 7,
            result: serde_json::Value::Null,
        }))
        .unwrap();
    for index in 0..20 {
        overview.tabs[0].name = format!("{index}{}", "x".repeat(300 * 1024));
        adapter
            .push(HostMessage::Overview(overview.clone()))
            .unwrap();
    }
    let mut status = overview.sessions.values().next().unwrap().status.clone();
    adapter
        .push(HostMessage::Status(StatusPush {
            session: "a".into(),
            status: status.clone(),
        }))
        .unwrap();
    adapter
        .push(HostMessage::FeedAppended(FeedAppended {
            mission: "m".into(),
            entries: vec![],
        }))
        .unwrap();
    status.unread = !status.unread;
    adapter
        .push(HostMessage::Status(StatusPush {
            session: "a".into(),
            status: status.clone(),
        }))
        .unwrap();
    assert_eq!(adapter.in_flight, in_flight.len());
    assert_eq!(next(&mut adapter).await["id"], 7);
    assert!(next(&mut adapter).await["tabs"][0]["name"]
        .as_str()
        .unwrap()
        .starts_with("19"));
    assert_eq!(next(&mut adapter).await["type"], "feedAppended");
    assert_eq!(next(&mut adapter).await["unread"], status.unread);
    assert!(adapter.next(false).await.unwrap().is_none());
    assert_eq!(adapter.queued, 0);
}
#[tokio::test]
async fn terminal_chunks_order_fairness_overflow_and_resync_sequence() {
    let fake = Arc::new(Fake::default());
    *fake.bytes.lock().unwrap() = vec![b'x'; TERMINAL_CHUNK_SIZE + 1];
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    attach(&mut adapter, "a").await;
    attach(&mut adapter, "b").await;
    let a = next(&mut adapter).await;
    let b = next(&mut adapter).await;
    assert_eq!(a["session"], "a");
    assert_eq!(b["session"], "b");
    assert_eq!(a["more"], true);
    let a2 = next(&mut adapter).await;
    let b2 = next(&mut adapter).await;
    assert_eq!(a2["more"], false);
    assert_eq!(a["seq"], a2["seq"]);
    assert_eq!(b["seq"], b2["seq"]);
    assert_eq!(next(&mut adapter).await["type"], "resized");
    assert_eq!(next(&mut adapter).await["type"], "resized");
    quiet(&mut adapter);
    for stream in &adapter.streams {
        stream.queue.lock().unwrap().push(TerminalFrame::Output {
            seq: 50,
            bytes: vec![b'y'; TERMINAL_CHUNK_SIZE + 1].into(),
        });
    }
    let a3 = next(&mut adapter).await;
    let b3 = next(&mut adapter).await;
    assert_eq!(a3["session"], "a");
    assert_eq!(b3["session"], "b");
    let a4 = next(&mut adapter).await;
    let b4 = next(&mut adapter).await;
    assert!(a4["seq"].as_u64().unwrap() > a3["seq"].as_u64().unwrap());
    assert!(b4["seq"].as_u64().unwrap() > b3["seq"].as_u64().unwrap());
    let stream = adapter.streams.front().unwrap();
    assert!(!stream.queue.lock().unwrap().push(TerminalFrame::Output {
        seq: 100,
        bytes: vec![0; MAX_MESSAGE_SIZE + 1].into(),
    }));
    assert!(adapter.next(false).await.unwrap().is_none());
    let fresh = next(&mut adapter).await;
    assert_eq!(fresh["type"], "snapshot");
    assert!(fresh["seq"].as_u64().unwrap() > a4["seq"].as_u64().unwrap());
    assert_eq!(*fake.history.lock().unwrap(), [2, 2, 2]);
}
// Behaviors of the output merge and window, with time paused: a message that arrives from `sent`
// went without time passing, and one from `delivered` needed the timed wake in `changed`.
async fn streaming(fake: &Arc<Fake>, sessions: &[&str]) -> Adapter {
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    for session in sessions {
        attach(&mut adapter, session).await;
    }
    for _ in sessions {
        assert_eq!(next(&mut adapter).await["type"], "snapshot");
    }
    for _ in sessions {
        assert_eq!(next(&mut adapter).await["type"], "resized");
    }
    adapter
}
fn stream_queue(adapter: &Adapter, session: &str) -> Arc<Mutex<Queue>> {
    let stream = adapter.streams.iter().find(|s| s.session == session);
    stream.unwrap().queue.clone()
}
fn push_output(adapter: &Adapter, session: &str, bytes: &[u8]) -> bool {
    stream_queue(adapter, session)
        .lock()
        .unwrap()
        .push(TerminalFrame::Output {
            seq: 0,
            bytes: bytes.to_vec().into(),
        })
}
fn push_resize(adapter: &Adapter, session: &str) {
    stream_queue(adapter, session)
        .lock()
        .unwrap()
        .push(TerminalFrame::Resized {
            seq: 0,
            cols: 100,
            rows: 40,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        });
}
async fn sent(adapter: &mut Adapter) -> Option<serde_json::Value> {
    let bytes = adapter.next(true).await.unwrap()?;
    Some(serde_json::from_slice(&bytes).unwrap())
}
async fn delivered(adapter: &mut Adapter) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(1), next(adapter))
        .await
        .expect("held output must come due with no further frame or event")
}
fn seq(message: &serde_json::Value) -> u64 {
    message["seq"].as_u64().unwrap()
}
fn data(message: &serde_json::Value) -> Vec<u8> {
    assert_eq!(message["type"], "output");
    serde_json::from_value::<TerminalBytes>(message["data"].clone())
        .unwrap()
        .0
}
// A first output, so what is pushed next falls inside its window.
async fn open_window(adapter: &mut Adapter, session: &str) -> u64 {
    push_output(adapter, session, b"first");
    let first = sent(adapter).await.expect("a first output goes at once");
    assert_eq!(data(&first), b"first");
    seq(&first)
}

#[tokio::test(start_paused = true)]
async fn output_after_a_quiet_period_goes_without_time_passing() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    let first = open_window(&mut adapter, "a").await;
    tokio::time::advance(OUTPUT_WINDOW).await;
    push_output(&adapter, "a", b"typed");
    let typed = sent(&mut adapter).await.expect("a quiet window has passed");
    assert_eq!(data(&typed), b"typed");
    assert_eq!(seq(&typed), first + 1);
}

#[tokio::test(start_paused = true)]
async fn frames_within_the_window_leave_as_one_output() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    let first = open_window(&mut adapter, "a").await;
    let start = Instant::now();
    push_output(&adapter, "a", b"one ");
    assert!(sent(&mut adapter).await.is_none());
    tokio::time::advance(Duration::from_millis(2)).await;
    push_output(&adapter, "a", b"two ");
    push_output(&adapter, "a", b"three");
    assert!(sent(&mut adapter).await.is_none());
    let merged = delivered(&mut adapter).await;
    assert_eq!(data(&merged), b"one two three");
    assert_eq!(seq(&merged), first + 1);
    assert!(start.elapsed() >= OUTPUT_WINDOW);
    assert_eq!(stream_queue(&adapter, "a").lock().unwrap().bytes, 0);
}

#[tokio::test(start_paused = true)]
async fn a_merge_stops_at_the_chunk_size_and_keeps_the_rest_queued() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    let first = open_window(&mut adapter, "a").await;
    let frames: Vec<Vec<u8>> = (0..4).map(|i| vec![b'a' + i; 10 * 1024]).collect();
    for frame in &frames {
        push_output(&adapter, "a", frame);
    }
    let full = sent(&mut adapter)
        .await
        .expect("what cannot grow does not wait");
    assert_eq!(data(&full), frames[..3].concat());
    assert_eq!(seq(&full), first + 1);
    assert_eq!(
        stream_queue(&adapter, "a").lock().unwrap().bytes,
        frames[3].len() + 64
    );
    assert!(sent(&mut adapter).await.is_none());
    let fill = vec![b'z'; TERMINAL_CHUNK_SIZE - frames[3].len()];
    push_output(&adapter, "a", &fill);
    let exact = sent(&mut adapter).await.expect("an exact fit is full");
    assert_eq!(data(&exact), [&frames[3][..], &fill].concat());
    assert_eq!(seq(&exact), first + 2);
    assert_eq!(stream_queue(&adapter, "a").lock().unwrap().bytes, 0);
}

#[tokio::test(start_paused = true)]
async fn an_oversized_frame_splits_without_waiting_between_its_chunks() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    let mut seen = open_window(&mut adapter, "a").await;
    let big: Vec<u8> = (0..TERMINAL_CHUNK_SIZE * 2 + 1)
        .map(|i| (i % 251) as u8)
        .collect();
    push_output(&adapter, "a", &big);
    push_output(&adapter, "a", b"after");
    let mut received = Vec::new();
    for len in [TERMINAL_CHUNK_SIZE, TERMINAL_CHUNK_SIZE, 1] {
        let piece = sent(&mut adapter).await.expect("a split never waits");
        assert_eq!(data(&piece).len(), len);
        assert_eq!(seq(&piece), seen + 1);
        seen = seq(&piece);
        received.extend(data(&piece));
    }
    assert_eq!(received, big);
    assert!(sent(&mut adapter).await.is_none());
    assert_eq!(data(&delivered(&mut adapter).await), b"after");
}

#[tokio::test(start_paused = true)]
async fn a_resize_ends_the_merge_and_is_not_delayed() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    let first = open_window(&mut adapter, "a").await;
    push_output(&adapter, "a", b"held");
    assert!(sent(&mut adapter).await.is_none());
    push_output(&adapter, "a", b" before");
    push_resize(&adapter, "a");
    push_output(&adapter, "a", b"after");
    let before = sent(&mut adapter)
        .await
        .expect("output ahead of a resize goes");
    assert_eq!(data(&before), b"held before");
    assert_eq!(seq(&before), first + 1);
    let resized = sent(&mut adapter).await.expect("a resize never waits");
    assert_eq!(resized["type"], "resized");
    assert_eq!(seq(&resized), first + 2);
    assert!(sent(&mut adapter).await.is_none());
    let after = delivered(&mut adapter).await;
    assert_eq!(data(&after), b"after");
    assert_eq!(seq(&after), first + 3);
}

#[tokio::test(start_paused = true)]
async fn held_output_is_delivered_by_changed_alone() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    open_window(&mut adapter, "a").await;
    let start = Instant::now();
    push_output(&adapter, "a", b"held");
    assert!(sent(&mut adapter).await.is_none());
    assert_eq!(adapter.output_due, Some(start + OUTPUT_WINDOW));
    tokio::time::timeout(Duration::from_secs(1), adapter.changed())
        .await
        .expect("the timed wake needs no other cause")
        .unwrap();
    assert!(start.elapsed() >= OUTPUT_WINDOW);
    assert_eq!(adapter.output_due, None);
    assert_eq!(data(&sent(&mut adapter).await.unwrap()), b"held");
}

#[tokio::test(start_paused = true)]
async fn an_ended_stream_flushes_held_output_then_closes() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    open_window(&mut adapter, "a").await;
    push_output(&adapter, "a", b"last ");
    assert!(sent(&mut adapter).await.is_none());
    push_output(&adapter, "a", b"words");
    stream_queue(&adapter, "a").lock().unwrap().ended = true;
    let last = sent(&mut adapter).await.expect("an end does not wait");
    assert_eq!(data(&last), b"last words");
    let closed = sent(&mut adapter).await.expect("closed follows the output");
    assert_eq!(closed["type"], "closed");
    assert!(adapter.streams.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_flood_never_waits_on_the_window_and_only_a_real_overflow_resyncs() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    let mut last = open_window(&mut adapter, "a").await;
    let start = Instant::now();
    let frame = vec![b'x'; 10 * 1024];
    let (mut pushed, mut received) = (0, 0);
    while pushed < MAX_MESSAGE_SIZE * 3 {
        assert!(
            push_output(&adapter, "a", &frame),
            "the flood overflowed the queue"
        );
        pushed += frame.len();
        while let Some(message) = sent(&mut adapter).await {
            assert_eq!(seq(&message), last + 1);
            last = seq(&message);
            received += data(&message).len();
        }
    }
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert!(pushed - received < TERMINAL_CHUNK_SIZE);
    let tail = delivered(&mut adapter).await;
    assert_eq!(seq(&tail), last + 1);
    last = seq(&tail);
    assert_eq!(received + data(&tail).len(), pushed);
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 1);

    assert!(!push_output(&adapter, "a", &vec![0; MAX_MESSAGE_SIZE + 1]));
    let snapshot = sent(&mut adapter).await.expect("an overflow does not wait");
    assert_eq!(snapshot["type"], "snapshot");
    assert!(seq(&snapshot) > last);
    assert_eq!(sent(&mut adapter).await.unwrap()["type"], "resized");
    push_output(&adapter, "a", b"fresh");
    let fresh = sent(&mut adapter)
        .await
        .expect("a new stream has no window");
    assert_eq!(data(&fresh), b"fresh");
    assert_eq!(seq(&fresh), seq(&snapshot) + 1);
}

#[tokio::test(start_paused = true)]
async fn a_held_stream_does_not_hold_back_other_streams_or_feeds() {
    let fake = Arc::new(Fake::default());
    fake.feed_enabled.store(true, Ordering::Relaxed);
    let mut adapter = streaming(&fake, &["a", "b"]).await;
    open_window(&mut adapter, "a").await;
    push_output(&adapter, "a", b"held");
    push_output(&adapter, "b", b"other");
    let other = sent(&mut adapter).await.expect("b has no window open");
    assert_eq!(other["session"], "b");
    assert_eq!(data(&other), b"other");
    fake.appended.lock().unwrap().push(FeedEntry {
        id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
        ts: chrono::Utc::now().to_rfc3339(),
        from: "coder".into(),
        to: vec![],
        content: FeedContent::Message {
            attachment_count: 0,
            attachments: vec![],
            text: "during a hold".into(),
            question: None,
        },
    });
    adapter.feeds.insert(
        "m".into(),
        FeedSubscription {
            cursor: 0,
            dirty: true,
        },
    );
    let feed = delivered(&mut adapter).await;
    assert_eq!(feed["type"], "feedAppended");
    assert!(sent(&mut adapter).await.is_none());
    let held = delivered(&mut adapter).await;
    assert_eq!(held["session"], "a");
    assert_eq!(data(&held), b"held");
}

#[tokio::test(start_paused = true)]
async fn output_queued_without_credit_merges_when_credit_returns() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    let first = open_window(&mut adapter, "a").await;
    for frame in [&b"one "[..], b"two ", b"three"] {
        push_output(&adapter, "a", frame);
        assert!(adapter.next(false).await.unwrap().is_none());
        tokio::time::advance(OUTPUT_WINDOW).await;
    }
    let merged = sent(&mut adapter).await.expect("the window has passed");
    assert_eq!(data(&merged), b"one two three");
    assert_eq!(seq(&merged), first + 1);
}

#[tokio::test(start_paused = true)]
async fn a_due_window_without_credit_wakes_once_and_does_not_spin() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a"]).await;
    open_window(&mut adapter, "a").await;
    push_output(&adapter, "a", b"held");
    assert!(sent(&mut adapter).await.is_none());
    assert!(adapter.next(false).await.unwrap().is_none());
    tokio::time::timeout(Duration::from_secs(1), adapter.changed())
        .await
        .expect("the window comes due once")
        .unwrap();
    assert!(adapter.next(false).await.unwrap().is_none());
    assert!(
        tokio::time::timeout(OUTPUT_WINDOW * 10, adapter.changed())
            .await
            .is_err(),
        "a wake that cannot send would spin the channel loop"
    );
    assert_eq!(data(&sent(&mut adapter).await.unwrap()), b"held");
}

#[test]
fn input_classification_and_queue_bound() {
    assert!(
        matches!(classify_input(b"\x1b[200~a\nb\x1b[201~"), InputEvent::Paste { text } if text == "a\nb")
    );
    assert!(matches!(
        classify_input(b"\r"),
        InputEvent::Key {
            kind: InputKind::Submit
        }
    ));
    assert!(matches!(
        classify_input("hello 世界".as_bytes()),
        InputEvent::Key {
            kind: InputKind::Content { .. }
        }
    ));
    for bytes in [&b"\x1b[A"[..], &b"\x03"[..], &b"\xff"[..]] {
        assert!(matches!(
            classify_input(bytes),
            InputEvent::Key {
                kind: InputKind::Navigate
            }
        ));
    }
    let mut queue = Queue::default();
    assert!(queue.push(TerminalFrame::Output {
        seq: 1,
        bytes: vec![0; MAX_MESSAGE_SIZE - 64].into(),
    }));
    assert!(!queue.push(TerminalFrame::Resized {
        seq: 2,
        cols: 80,
        rows: 24,
        cell_width: 0,
        cell_height: 0,
        controller: TerminalController::Desktop
    }));
    assert!(queue.subscription_lost);
    assert!(queue.frames.is_empty());
}

#[tokio::test]
async fn empty_snapshot_input_resize_and_close_preserve_per_terminal_order() {
    let fake = Arc::new(Fake::default());
    fake.bytes.lock().unwrap().clear();
    let mut adapter = Adapter::new(fake.clone(), 8, String::new()).unwrap();
    attach(&mut adapter, "a").await;
    let empty = next(&mut adapter).await;
    assert_eq!(empty["data"], "");
    assert_eq!(empty["more"], false);
    assert_eq!(next(&mut adapter).await["controller"]["kind"], "desktop");
    adapter
        .request(request(
            serde_json::json!({"type":"input","id":2,"session":"a","data":"DQ=="}),
        ))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["id"], 2);
    assert!(matches!(
        fake.input.lock().unwrap()[0].2,
        InputEvent::Key {
            kind: InputKind::Submit
        }
    ));
    {
        let stream = adapter.streams.front().unwrap();
        let mut queue = stream.queue.lock().unwrap();
        queue.push(TerminalFrame::Output {
            seq: 11,
            bytes: b"before resize".to_vec().into(),
        });
        queue.push(TerminalFrame::Resized {
            seq: 12,
            cols: 100,
            rows: 40,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Browser {
                channel: 8,
                name: "same".into(),
            },
        });
        queue.push(TerminalFrame::Output {
            seq: 13,
            bytes: b"after resize".to_vec().into(),
        });
        queue.push(TerminalFrame::Resized {
            seq: 14,
            cols: 90,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Browser {
                channel: 9,
                name: "other".into(),
            },
        });
        queue.ended = true;
    }
    let before = next(&mut adapter).await;
    let resized = next(&mut adapter).await;
    let after = next(&mut adapter).await;
    let other = next(&mut adapter).await;
    let closed = next(&mut adapter).await;
    assert_eq!(before["type"], "output");
    assert_eq!(resized["controller"]["kind"], "you");
    assert_eq!(after["type"], "output");
    assert_eq!(other["controller"]["name"], "other");
    assert_eq!(closed["reason"], "exited");
    assert!(adapter.streams.is_empty());
    adapter
        .request(request(
            serde_json::json!({"type":"input","id":3,"session":"a","data":"DQ=="}),
        ))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["code"], "badRequest");
}

#[tokio::test]
async fn results_precede_terminal_chunks_and_resync_keeps_the_requested_history() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    attach(&mut adapter, "a").await;
    adapter
        .request(request(serde_json::json!({"type":"overview","id":2})))
        .await
        .unwrap();
    while adapter.overview_work.is_some() {
        adapter.changed().await.unwrap();
    }
    assert_eq!(next(&mut adapter).await["id"], 2);
    let first = next(&mut adapter).await;
    next(&mut adapter).await;
    adapter
        .streams
        .front()
        .unwrap()
        .queue
        .lock()
        .unwrap()
        .push(TerminalFrame::Resync);
    let fresh = next(&mut adapter).await;
    assert_eq!(fresh["type"], "snapshot");
    assert!(fresh["seq"].as_u64().unwrap() > first["seq"].as_u64().unwrap());
    assert_eq!(*fake.history.lock().unwrap(), [2, 2]);
}

#[tokio::test]
async fn a_slow_core_request_holds_up_only_its_channel() {
    let fake = Arc::new(Fake::default());
    let (release, wait) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.overview_gate.lock().unwrap() = Some(wait);
    *fake.overview_started.lock().unwrap() = Some(started);
    let mut slow = Adapter::new(fake.clone(), 1, "slow".into()).unwrap();
    let mut other = Adapter::new(fake, 2, "other".into()).unwrap();
    let pending = tokio::spawn(async move {
        slow.request(request(serde_json::json!({"type":"overview","id":1})))
            .await
            .unwrap();
        slow
    });
    ready.await.unwrap();
    other
        .request(request(serde_json::json!({"type":"overview","id":2})))
        .await
        .unwrap();
    assert_eq!(next(&mut other).await["id"], 2);
    release.send(()).unwrap();
    let mut slow = pending.await.unwrap();
    assert_eq!(next(&mut slow).await["id"], 1);
}

#[tokio::test(start_paused = true)]
async fn an_event_append_invalidates_pending_asks_in_the_overview() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter.initialize().await.unwrap();
    fake.overview.lock().unwrap().missions[0].asks.clear();
    fake.events
        .emit("event/appended", &serde_json::json!({"mission_id":"test"}));
    adapter.changed().await.unwrap();
    adapter.changed().await.unwrap();
    assert_eq!(
        next(&mut adapter).await["missions"][0]["asks"],
        serde_json::json!([])
    );
}

#[tokio::test]
async fn a_stopped_session_still_closes_after_its_exit_event_was_lost() {
    let fake = Arc::new(Fake::default());
    let session = fake
        .overview
        .lock()
        .unwrap()
        .sessions
        .keys()
        .next()
        .unwrap()
        .clone();
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter.initialize().await.unwrap();
    attach(&mut adapter, &session).await;
    next(&mut adapter).await;
    next(&mut adapter).await;
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut(&session)
        .unwrap()
        .status
        .status = Status::Stopped;
    fake.events.emit("chat/tab-attention-changed", &());
    adapter.changed().await.unwrap();
    next_stopped(&mut adapter, &session).await;
    wait_for_end(&adapter).await;
    assert_eq!(next_non_overview(&mut adapter).await["type"], "closed");
}

async fn wait_for_end(adapter: &Adapter) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !adapter.streams.front().unwrap().queue.lock().unwrap().ended {
            adapter.ready.notified().await;
        }
    })
    .await
    .unwrap();
}

struct HeldFrame {
    entered: Option<tokio::sync::oneshot::Sender<()>>,
    release: std::sync::mpsc::Receiver<()>,
    cancelled: Arc<AtomicBool>,
}
impl TerminalSubscription for HeldFrame {
    fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
            self.release.recv().unwrap();
            return Ok(TerminalFrame::Output {
                seq: 11,
                bytes: b"final output".to_vec().into(),
            });
        }
        Err(ClientError::msg("closed"))
    }
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        let cancelled = self.cancelled.clone();
        Arc::new(move || {
            cancelled.store(true, Ordering::SeqCst);
        })
    }
}

#[tokio::test]
async fn exit_archive_and_status_recovery_drain_a_held_frame_before_closing() {
    for change in ["exit", "archive", "status"] {
        let fake = Arc::new(Fake::default());
        let session = fake
            .overview
            .lock()
            .unwrap()
            .sessions
            .keys()
            .next()
            .unwrap()
            .clone();
        fake.overview
            .lock()
            .unwrap()
            .sessions
            .get_mut(&session)
            .unwrap()
            .status
            .status = Status::Working;
        let (entered, ready) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        *fake.frames.lock().unwrap() = Some(Box::new(HeldFrame {
            entered: Some(entered),
            release: held,
            cancelled: cancelled.clone(),
        }));
        let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
        adapter.initialize().await.unwrap();
        attach(&mut adapter, &session).await;
        assert_eq!(next(&mut adapter).await["type"], "snapshot");
        assert_eq!(next(&mut adapter).await["type"], "resized");
        ready.await.unwrap();
        match change {
            "exit" => fake
                .events
                .emit("session/exit", &serde_json::json!({"session_id":session})),
            "archive" => {
                *fake.closed_reason.lock().unwrap() = ClosedReason::Archived;
                fake.overview.lock().unwrap().sessions.remove(&session);
                fake.events.emit(
                    "session/archived",
                    &serde_json::json!({"session_id":session}),
                );
            }
            _ => {
                fake.overview
                    .lock()
                    .unwrap()
                    .sessions
                    .get_mut(&session)
                    .unwrap()
                    .status
                    .status = Status::Stopped;
                fake.events.emit("chat/tab-attention-changed", &());
            }
        }
        adapter.changed().await.unwrap();
        if change == "status" {
            next_stopped(&mut adapter, &session).await;
        }
        assert!(cancelled.load(Ordering::SeqCst));
        let mut premature = adapter.next(true).await.unwrap();
        while premature.as_ref().is_some_and(|bytes| {
            serde_json::from_slice::<serde_json::Value>(bytes).unwrap()["type"] == "overview"
        }) {
            premature = adapter.next(true).await.unwrap();
        }
        release.send(()).unwrap();
        assert!(
            premature.is_none(),
            "{change} closed before its held output was forwarded"
        );
        wait_for_end(&adapter).await;
        let output = next_non_overview(&mut adapter).await;
        assert_eq!(output["type"], "output");
        let data: TerminalBytes = serde_json::from_value(output["data"].clone()).unwrap();
        assert_eq!(data.0, b"final output");
        let closed = next_non_overview(&mut adapter).await;
        assert_eq!(closed["type"], "closed");
        assert_eq!(
            closed["reason"],
            if change == "archive" {
                "archived"
            } else {
                "exited"
            }
        );
    }
}

pub(crate) fn with_output_held(adapter: &Adapter, produce: impl FnOnce()) {
    let _queue = adapter.streams[0].queue.lock().unwrap();
    produce();
}

pub(crate) async fn wait_for_buffered(adapter: &Adapter, frames: usize) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let buffered = {
                let queue = adapter.streams[0].queue.lock().unwrap();
                queue.subscription_lost || queue.frames.len() >= frames
            };
            if buffered {
                break;
            }
            adapter.ready.notified().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn snapshot_continuation_survives_chunking_attach_and_resync() {
    let fake = Arc::new(Fake::default());
    let mut bytes = vec![b'x'; TERMINAL_CHUNK_SIZE - 2];
    bytes.extend_from_slice(b"\x1b[3");
    *fake.bytes.lock().unwrap() = bytes.clone();
    *fake.continuation.lock().unwrap() = (Some('c'), 3);
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    attach(&mut adapter, "rep").await;
    let mut previous = 0;
    for resync in [false, true] {
        if resync {
            adapter.streams[0]
                .queue
                .lock()
                .unwrap()
                .push(TerminalFrame::Resync);
        }
        let mut body = Vec::new();
        let mut seq = None;
        loop {
            let HostMessage::Snapshot(snapshot) =
                serde_json::from_value(next(&mut adapter).await).unwrap()
            else {
                panic!()
            };
            assert_eq!(snapshot.preceding_char, Some('c'));
            assert_eq!(snapshot.unfinished_len, 3);
            assert_eq!(*seq.get_or_insert(snapshot.seq), snapshot.seq);
            body.extend_from_slice(&snapshot.data.0);
            if !snapshot.more {
                break;
            }
        }
        assert_eq!(body, bytes);
        assert!(seq.unwrap() > previous);
        previous = seq.unwrap();
        let resized = next(&mut adapter).await;
        assert_eq!(resized["type"], "resized");
        assert_eq!(resized["seq"], previous);
    }
}

#[tokio::test]
async fn a_ping_is_answered_with_its_id_while_overview_and_feed_work_runs() {
    let fake = Arc::new(Fake::default());
    fake.feed_enabled.store(true, Ordering::Relaxed);
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let (release_overview, gate) = std::sync::mpsc::channel();
    let (started, overview_ready) = tokio::sync::oneshot::channel();
    *fake.overview_gate.lock().unwrap() = Some(gate);
    *fake.overview_started.lock().unwrap() = Some(started);
    adapter
        .request(request(serde_json::json!({"type":"overview","id":1})))
        .await
        .unwrap();
    overview_ready.await.unwrap();
    let (release_feed, gate) = std::sync::mpsc::channel();
    let (started, feed_ready) = tokio::sync::oneshot::channel();
    *fake.feed_gate.lock().unwrap() = Some(gate);
    *fake.feed_started.lock().unwrap() = Some(started);
    adapter
        .request(request(
            serde_json::json!({"type":"feed","id":2,"mission":"m","before":null,"limit":10}),
        ))
        .await
        .unwrap();
    feed_ready.await.unwrap();

    adapter
        .request(request(serde_json::json!({"type":"ping","id":7})))
        .await
        .unwrap();
    assert_eq!(
        next(&mut adapter).await,
        serde_json::json!({"type":"pong","id":7})
    );

    release_overview.send(()).unwrap();
    release_feed.send(()).unwrap();
    let mut replies = BTreeMap::new();
    while replies.len() < 2 {
        let message = next(&mut adapter).await;
        replies.insert(message["id"].as_u64().unwrap(), message["type"].clone());
    }
    assert_eq!(replies[&1], "result");
    assert_eq!(replies[&2], "result");
}

fn feed_entry(id: &str) -> FeedEntry {
    FeedEntry {
        id: id.into(),
        ts: "2026-11-09T00:00:00Z".into(),
        from: "human".into(),
        to: vec![],
        content: FeedContent::Message {
            attachment_count: 0,
            attachments: vec![],
            text: id.into(),
            question: None,
        },
    }
}
/// A followed mission whose first feed read has started and is held by the returned gate.
async fn held_feed_read(fake: &Arc<Fake>, adapter: &mut Adapter) -> std::sync::mpsc::Sender<()> {
    fake.requests_enabled.store(true, Ordering::Relaxed);
    let (release, gate) = std::sync::mpsc::channel();
    let (started, read_started) = tokio::sync::oneshot::channel();
    *fake.feed_since_gate.lock().unwrap() = Some(gate);
    *fake.feed_since_started.lock().unwrap() = Some(started);
    fake.appended.lock().unwrap().push(feed_entry("first"));
    adapter
        .request(request(
            serde_json::json!({"type":"follow","id":1,"mission":"m"}),
        ))
        .await
        .unwrap();
    assert_eq!(delivered(adapter).await["id"], 1);
    tokio::time::timeout(Duration::from_secs(1), async {
        while adapter.feed_read.is_none() {
            if adapter.next(true).await.unwrap().is_none() && adapter.feed_read.is_none() {
                adapter.changed().await.unwrap();
            }
        }
    })
    .await
    .expect("the followed mission's first read must start");
    read_started.await.unwrap();
    release
}

#[tokio::test]
async fn a_ping_is_answered_while_a_followed_feed_read_is_held() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let release = held_feed_read(&fake, &mut adapter).await;

    adapter
        .request(request(serde_json::json!({"type":"ping","id":7})))
        .await
        .unwrap();
    assert_eq!(
        delivered(&mut adapter).await,
        serde_json::json!({"type":"pong","id":7})
    );
    assert!(adapter.feed_read.is_some(), "the read is still held");

    release.send(()).unwrap();
    let batch = delivered(&mut adapter).await;
    assert_eq!(batch["type"], "feedAppended");
    assert_eq!(batch["entries"][0]["id"], "first");
}

#[tokio::test]
async fn an_append_during_a_feed_read_is_read_after_it() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let release = held_feed_read(&fake, &mut adapter).await;

    fake.appended.lock().unwrap().push(feed_entry("second"));
    fake.events
        .emit("event/appended", &serde_json::json!({"mission_id":"m"}));
    drain(&mut adapter).await;

    release.send(()).unwrap();
    for (expected, cursor) in [("first", 18), ("second", 19)] {
        let batch = loop {
            let message = delivered(&mut adapter).await;
            if message["type"] == "feedAppended" {
                break message;
            }
        };
        assert_eq!(batch["entries"][0]["id"], expected);
        assert_eq!(adapter.feeds["m"].cursor, cursor);
    }
}

#[tokio::test]
async fn unfollowing_during_a_feed_read_delivers_no_later_batch() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let release = held_feed_read(&fake, &mut adapter).await;

    adapter
        .request(request(
            serde_json::json!({"type":"unfollow","id":2,"mission":"m"}),
        ))
        .await
        .unwrap();
    assert_eq!(delivered(&mut adapter).await["id"], 2);

    release.send(()).unwrap();
    while adapter.feed_read.is_some() {
        adapter.changed().await.unwrap();
    }
    assert!(adapter.feed_ready.is_none());
    assert!(adapter.feeds.is_empty());
    assert!(adapter.next(true).await.unwrap().is_none());
}

#[tokio::test]
async fn a_finished_batch_is_dropped_if_its_mission_is_unfollowed_before_sending() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let release = held_feed_read(&fake, &mut adapter).await;
    release.send(()).unwrap();
    while adapter.feed_read.is_some() {
        adapter.changed().await.unwrap();
    }
    assert!(adapter.feed_ready.is_some());

    adapter
        .request(request(
            serde_json::json!({"type":"unfollow","id":2,"mission":"m"}),
        ))
        .await
        .unwrap();
    assert_eq!(delivered(&mut adapter).await["id"], 2);
    assert!(adapter.feed_ready.is_none());
    assert!(adapter.next(true).await.unwrap().is_none());
}

#[tokio::test]
async fn a_read_from_before_a_refollow_does_not_reach_the_new_subscription() {
    for cursor in [17, 40] {
        let fake = Arc::new(Fake::default());
        let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
        let release = held_feed_read(&fake, &mut adapter).await;

        adapter
            .request(request(
                serde_json::json!({"type":"unfollow","id":2,"mission":"m"}),
            ))
            .await
            .unwrap();
        assert_eq!(delivered(&mut adapter).await["id"], 2);
        adapter.feeds.insert(
            "m".into(),
            FeedSubscription {
                cursor,
                dirty: true,
            },
        );

        release.send(()).unwrap();
        while adapter.feed_read.is_some() {
            adapter.changed().await.unwrap();
        }
        assert!(adapter.feed_ready.is_none(), "cursor {cursor}");
        assert_eq!(adapter.feeds["m"].cursor, cursor);
        assert!(adapter.feeds["m"].dirty);
    }
}

#[tokio::test]
async fn a_failed_read_from_before_a_same_cursor_refollow_leaves_the_new_subscription_working() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    let release = held_feed_read(&fake, &mut adapter).await;
    let cursor = adapter.feeds["m"].cursor;
    fake.fail_feed_since.store(true, Ordering::Relaxed);

    for (id, kind) in [(2, "unfollow"), (3, "follow")] {
        adapter
            .request(request(
                serde_json::json!({"type":kind,"id":id,"mission":"m"}),
            ))
            .await
            .unwrap();
        let reply = delivered(&mut adapter).await;
        assert_eq!(
            (reply["id"].as_u64(), &reply["type"]),
            (Some(id), &"result".into())
        );
    }
    assert_eq!(adapter.feeds["m"].cursor, cursor);
    assert!(adapter.feed_read.is_some(), "the old read is still running");

    release.send(()).unwrap();
    while adapter.feed_read.is_some() {
        adapter.changed().await.unwrap();
    }
    assert!(
        adapter.feeds.contains_key("m"),
        "the new subscription stays"
    );

    fake.fail_feed_since.store(false, Ordering::Relaxed);
    fake.appended.lock().unwrap().push(feed_entry("after"));
    fake.events
        .emit("event/appended", &serde_json::json!({"mission_id":"m"}));
    let batch = loop {
        let message = delivered(&mut adapter).await;
        if message["type"] == "feedAppended" {
            break message;
        }
    };
    assert_eq!(batch["entries"][0]["id"], "after");
    assert_eq!(batch["mission"], "m");
}

#[tokio::test]
async fn a_feed_read_waits_for_room_in_the_reply_queue() {
    let fake = Arc::new(Fake::default());
    fake.feed_enabled.store(true, Ordering::Relaxed);
    fake.appended.lock().unwrap().push(feed_entry("first"));
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter.feeds.insert(
        "m".into(),
        FeedSubscription {
            cursor: 0,
            dirty: true,
        },
    );
    adapter.in_flight(MAX_MESSAGE_SIZE - 10);
    assert!(adapter.next(true).await.unwrap().is_none());
    assert!(adapter.feed_read.is_none());
    adapter.in_flight(0);
    assert_eq!(delivered(&mut adapter).await["type"], "feedAppended");
}

#[tokio::test]
async fn a_ping_never_fails_the_channel_however_full_its_reply_queue_is() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake, 1, String::new()).unwrap();
    adapter.in_flight(MAX_MESSAGE_SIZE);
    for id in [9, 10] {
        adapter
            .request(request(serde_json::json!({"type":"ping","id":id})))
            .await
            .unwrap();
    }
    assert_eq!(
        next(&mut adapter).await,
        serde_json::json!({"type":"pong","id":10})
    );
}

#[test]
fn every_action_and_served_feed_request_is_advertised() {
    for name in ActionRequest::NAMES.iter().copied().chain([
        "feed",
        "follow",
        "unfollow",
        "answer",
        "post",
        "ping",
        TERMINAL_RESUME_FEATURE,
    ]) {
        assert!(FEATURES.contains(&name), "{name}");
    }
}

async fn drain(adapter: &mut Adapter) {
    while !adapter.events.is_empty() {
        adapter.changed().await.unwrap();
    }
}
#[tokio::test]
async fn clipboard_writes_reach_attached_channels_in_bounded_pieces_up_to_the_cap() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    attach(&mut adapter, "a").await;
    next(&mut adapter).await;
    next(&mut adapter).await;
    quiet(&mut adapter);
    let write = |session: &str, text: &str| {
        fake.events.emit(
            "session/clipboard",
            &serde_json::json!({"session_id":session,"target":"selection","text":text}),
        );
    };
    let cap = runner_terminal::terminal::MAX_CLIPBOARD_BYTES;
    let escaped = "\n\\\"\u{1}é"
        .repeat(cap)
        .chars()
        .take(cap / 2)
        .collect::<String>();
    let escaped = format!("{escaped}{}", "\n".repeat(cap - escaped.len()));
    for text in ["x".repeat(cap), escaped] {
        assert_eq!(text.len(), cap);
        write("other", "unattached");
        drain(&mut adapter).await;
        write("a", &text);
        drain(&mut adapter).await;
        let mut received = String::new();
        loop {
            let bytes = adapter.next(true).await.unwrap().expect("clipboard piece");
            assert!(bytes.len() <= TERMINAL_CHUNK_SIZE * 7);
            let piece: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(piece["type"], "clipboard");
            assert_eq!(piece["session"], "a");
            assert_eq!(piece["target"], "selection");
            assert_eq!(piece["offset"], received.len() as u64);
            received.push_str(piece["text"].as_str().unwrap());
            if piece["more"] == false {
                break;
            }
        }
        assert!(received == text);
        assert!(adapter.next(true).await.unwrap().is_none());
    }

    write("a", &"y".repeat(TERMINAL_CHUNK_SIZE * 2));
    drain(&mut adapter).await;
    let first: serde_json::Value =
        serde_json::from_slice(&adapter.next(true).await.unwrap().unwrap()).unwrap();
    assert_eq!(first["more"], true);
    write("a", "newer");
    drain(&mut adapter).await;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&adapter.next(true).await.unwrap().unwrap())
            .unwrap(),
        serde_json::json!({"type":"clipboard","session":"a","target":"selection","text":"newer","offset":0,"more":false})
    );
    assert!(adapter.next(true).await.unwrap().is_none());
    assert!(
        adapter.overview_due.is_none(),
        "a write is not an overview change"
    );
}

#[tokio::test]
async fn clipboard_and_selection_writes_both_complete_once() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    attach(&mut adapter, "a").await;
    next(&mut adapter).await;
    next(&mut adapter).await;
    quiet(&mut adapter);
    let write = |target: &str, text: &str| {
        fake.events.emit(
            "session/clipboard",
            &serde_json::json!({"session_id":"a","target":target,"text":text}),
        );
    };
    let piece = |bytes: Vec<u8>| serde_json::from_slice::<serde_json::Value>(&bytes).unwrap();
    let large = "c".repeat(TERMINAL_CHUNK_SIZE * 3);
    for selection_after_first_piece in [false, true] {
        write("clipboard", &large);
        let mut pieces = Vec::new();
        if selection_after_first_piece {
            drain(&mut adapter).await;
            pieces.push(piece(adapter.next(true).await.unwrap().unwrap()));
            assert_eq!(pieces[0]["more"], true);
        }
        write("selection", "primary");
        drain(&mut adapter).await;
        while let Some(bytes) = adapter.next(true).await.unwrap() {
            pieces.push(piece(bytes));
        }
        let mut whole = Vec::new();
        let mut text = String::new();
        for piece in pieces {
            assert_eq!(piece["offset"], text.len() as u64);
            text.push_str(piece["text"].as_str().unwrap());
            if piece["more"] == false {
                whole.push((
                    piece["target"].as_str().unwrap().to_owned(),
                    std::mem::take(&mut text),
                ));
            }
        }
        assert_eq!(
            whole,
            [
                ("clipboard".to_owned(), large.clone()),
                ("selection".to_owned(), "primary".to_owned())
            ]
        );
    }

    write("clipboard", "one");
    write("selection", "two");
    write("clipboard", "three");
    drain(&mut adapter).await;
    let mut whole = Vec::new();
    while let Some(bytes) = adapter.next(true).await.unwrap() {
        let piece = piece(bytes);
        assert_eq!(piece["more"], false);
        whole.push((
            piece["target"].as_str().unwrap().to_owned(),
            piece["text"].as_str().unwrap().to_owned(),
        ));
    }
    assert_eq!(
        whole,
        [
            ("selection".to_owned(), "two".to_owned()),
            ("clipboard".to_owned(), "three".to_owned())
        ],
        "the latest write lands last, where both targets share one clipboard"
    );
}

#[tokio::test(start_paused = true)]
async fn overview_pushes_ignore_unchanged_state_and_status_but_keep_real_changes_and_replies() {
    async fn settle(adapter: &mut Adapter) -> Vec<serde_json::Value> {
        let mut messages = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                while let Some(bytes) = adapter.next(true).await.unwrap() {
                    messages.push(serde_json::from_slice(&bytes).unwrap());
                }
                if adapter.events.is_empty()
                    && adapter.overview_due.is_none()
                    && adapter.overview_work.is_none()
                    && adapter.status_work.is_none()
                {
                    break;
                }
                adapter.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        messages
    }
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter.initialize().await.unwrap();
    fake.events.emit("session/status-changed", &());
    assert_eq!(
        settle(&mut adapter)
            .await
            .iter()
            .filter(|m| m["type"] == "overview")
            .count(),
        1
    );
    fake.events.emit("event/appended", &());
    assert!(settle(&mut adapter).await.is_empty());
    {
        let mut overview = fake.overview.lock().unwrap();
        let session = overview.sessions.values_mut().next().unwrap();
        session.status.unread = !session.status.unread;
        session.status.interrupted_since = Some(123);
    }
    fake.events.emit("session/status-changed", &());
    let messages = settle(&mut adapter).await;
    assert!(messages.iter().any(|m| m["type"] == "status"));
    assert!(!messages.iter().any(|m| m["type"] == "overview"));
    for change in 0..5 {
        {
            let mut overview = fake.overview.lock().unwrap();
            match change {
                0 => {
                    let mut tab = overview.tabs[0].clone();
                    tab.id = "new-chat".into();
                    overview.tabs.push(tab);
                }
                1 => overview.tabs.last_mut().unwrap().name = "renamed".into(),
                2 => {
                    overview.tabs.pop();
                }
                3 => {
                    let mut mission = overview.missions[0].clone();
                    mission.id = "new-mission".into();
                    overview.missions.push(mission);
                }
                _ => {
                    let mut project = overview.projects[0].clone();
                    project.id = "new-project".into();
                    overview.projects.push(project);
                }
            }
        }
        fake.events.emit("chat/layout-changed", &());
        assert_eq!(
            settle(&mut adapter)
                .await
                .iter()
                .filter(|m| m["type"] == "overview")
                .count(),
            1,
            "change {change}"
        );
    }
    adapter
        .request(request(serde_json::json!({"type":"overview","id":42})))
        .await
        .unwrap();
    let messages = settle(&mut adapter).await;
    assert!(messages
        .iter()
        .any(|m| m["type"] == "result" && m["id"] == 42));
    let mut second = Adapter::new(fake.clone(), 2, String::new()).unwrap();
    fake.events.emit("session/status-changed", &());
    assert!(settle(&mut second)
        .await
        .iter()
        .any(|m| m["type"] == "overview"));
}

#[tokio::test]
async fn a_flood_resync_finishes_the_current_snapshot_before_starting_another() {
    let fake = Arc::new(Fake::default());
    *fake.bytes.lock().unwrap() = vec![b'x'; TERMINAL_CHUNK_SIZE * 2 + 1];
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    attach(&mut adapter, "flood").await;
    let first = next(&mut adapter).await;
    assert_eq!(first["type"], "snapshot");
    assert_eq!(first["more"], true);
    let seq = first["seq"].clone();
    for more in [true, false] {
        stream_queue(&adapter, "flood")
            .lock()
            .unwrap()
            .push(TerminalFrame::Resync);
        assert!(adapter.next_paced(true, true, 0).await.unwrap().is_none());
        let chunk = next(&mut adapter).await;
        assert_eq!(chunk["type"], "snapshot");
        assert_eq!(
            chunk["seq"], seq,
            "queue overflow interrupted an in-progress snapshot"
        );
        assert_eq!(chunk["more"], more);
    }
    stream_queue(&adapter, "flood")
        .lock()
        .unwrap()
        .push(TerminalFrame::Resync);
    assert!(adapter.next_paced(true, true, 0).await.unwrap().is_none());
    let end = next(&mut adapter).await;
    assert_eq!(end["type"], "resized");
    assert_eq!(end["seq"], seq);
    let fresh = next(&mut adapter).await;
    assert_eq!(fresh["type"], "snapshot");
    assert!(fresh["seq"].as_u64().unwrap() > seq.as_u64().unwrap());
}

#[tokio::test(start_paused = true)]
async fn delivery_pacing_holds_output_but_preserves_priority_and_order() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["terminal"]).await;
    push_output(&adapter, "terminal", b"first ");
    push_output(&adapter, "terminal", b"second");
    adapter
        .request(ClientMessage::Ping(PingRequest { id: 1 }))
        .await
        .unwrap();
    adapter
        .push(HostMessage::Result(ResultMessage {
            id: 2,
            result: serde_json::Value::Null,
        }))
        .unwrap();
    adapter
        .push(HostMessage::Status(StatusPush {
            session: "terminal".into(),
            status: fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .values()
                .next()
                .unwrap()
                .status
                .clone(),
        }))
        .unwrap();
    adapter.feed_ready = Some((
        "mission".into(),
        serde_json::to_vec(&HostMessage::FeedAppended(FeedAppended {
            mission: "mission".into(),
            entries: vec![],
        }))
        .unwrap(),
    ));
    adapter.feed_turn = false;
    for expected in ["pong", "result", "status", "feedAppended"] {
        let bytes = adapter.next_paced(true, true, 0).await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["type"],
            expected
        );
    }
    assert!(adapter.next_paced(true, true, 0).await.unwrap().is_none());
    let output: HostMessage =
        serde_json::from_slice(&adapter.next_paced(true, false, 0).await.unwrap().unwrap())
            .unwrap();
    let HostMessage::Output(output) = output else {
        panic!("expected the paused output");
    };
    assert_eq!(output.data.0, b"first second");
}

#[tokio::test(start_paused = true)]
async fn delivery_pacing_keeps_a_quiet_stream_responsive_beside_a_slow_link_flood() {
    use runner_core::{
        companion::channel::{self, BrowserConnect, NoiseKeys, Records},
        remote::HostKey,
    };
    async fn simulate(pacing: bool) -> (Vec<Duration>, usize) {
        let host = HostKey::generate().unwrap();
        let device = HostKey::generate().unwrap();
        let (connect, first) = BrowserConnect::start(
            NoiseKeys {
                private: &device.private,
                fixed_ephemeral: None,
            },
            &host.public,
        )
        .unwrap();
        let (transport, accept, _) = channel::connect(
            NoiseKeys {
                private: &host.private,
                fixed_ephemeral: None,
            },
            &first,
            |_| true,
        )
        .unwrap();
        let mut sender = Records::new(transport);
        let mut receiver = Records::new(connect.accept(&accept).unwrap());
        let fake = Arc::new(Fake::default());
        let mut adapter = streaming(&fake, &["flood", "quiet"]).await;
        let start = Instant::now();
        let mut tail = start;
        let mut forward = VecDeque::<(Instant, Vec<u8>)>::new();
        let mut credits = VecDeque::<(Instant, Vec<u8>)>::new();
        let mut sent = BTreeMap::new();
        let mut echoes = Vec::new();
        let mut pauses = 0;
        let mut produced = 0;
        let mut delivered = 0;
        let mut next_quiet = 300;
        for step in 0..1800u64 {
            let now = Instant::now();
            while credits.front().is_some_and(|(due, _)| *due <= now) {
                sender.receive(&credits.pop_front().unwrap().1).unwrap();
            }
            while forward.front().is_some_and(|(due, _)| *due <= now) {
                if let Some(bytes) = receiver.receive(&forward.pop_front().unwrap().1).unwrap() {
                    let message: HostMessage = serde_json::from_slice(&bytes).unwrap();
                    if let HostMessage::Output(output) = message {
                        if output.session == "flood" {
                            delivered += output.data.0.len();
                        }
                        if output.session == "quiet" {
                            for &id in output.data.0.as_chunks::<8>().0 {
                                let id = u64::from_be_bytes(id);
                                assert_eq!(id, next_quiet, "quiet output was reordered");
                                next_quiet += 20;
                                echoes.push(now - sent.remove(&id).unwrap());
                            }
                        }
                    }
                    receiver.handled();
                }
                while let Some(credit) = receiver.next_frame().unwrap() {
                    credits.push_back((now + Duration::from_millis(20), credit));
                }
            }
            if step < 1500 {
                if stream_queue(&adapter, "flood")
                    .lock()
                    .unwrap()
                    .frames
                    .is_empty()
                {
                    assert!(push_output(
                        &adapter,
                        "flood",
                        &vec![b'x'; TERMINAL_CHUNK_SIZE]
                    ));
                    produced += TERMINAL_CHUNK_SIZE;
                }
                if (300..1300).contains(&step) && step % 20 == 0 {
                    sent.insert(step, now);
                    assert!(push_output(&adapter, "quiet", &step.to_be_bytes()));
                }
            }
            for _ in 0..64 {
                let paused = pacing && sender.output_paced(now.into_std());
                pauses += usize::from(paused);
                if !sender.sending() {
                    if let Some(message) = adapter
                        .next_paced(sender.send_credit() > 0, paused, sender.in_flight_cost())
                        .await
                        .unwrap()
                    {
                        sender.queue(message).unwrap();
                    }
                }
                let Some(frame) = sender.next_frame_at(now.into_std()).unwrap() else {
                    break;
                };
                tail = tail.max(now)
                    + Duration::from_nanos(frame.len() as u64 * 1_000_000_000 / 500_000);
                forward.push_back((tail + Duration::from_millis(10), frame));
            }
            tokio::time::advance(Duration::from_millis(10)).await;
        }
        assert!(sent.is_empty(), "a quiet echo was lost");
        assert_eq!(echoes.len(), 50);
        assert_eq!(delivered, produced, "flood output was lost across pacing");
        echoes.sort();
        (echoes, pauses)
    }
    let (unpaced, _) = simulate(false).await;
    let (paced, pauses) = simulate(true).await;
    let baseline = unpaced[unpaced.len() / 2];
    let median = paced[paced.len() / 2];
    eprintln!(
        "simulated flooded echo: paced={}ms, unpaced={}ms",
        median.as_millis(),
        baseline.as_millis()
    );
    assert!(pauses > 0);
    assert!(baseline > Duration::from_millis(800));
    assert!(
        median <= Duration::from_millis(700),
        "paced median {median:?}, unpaced {baseline:?}"
    );
    assert!(
        median + Duration::from_millis(200) < baseline,
        "paced {median:?}, unpaced {baseline:?}"
    );
}

#[tokio::test]
async fn stale_status_worker_before_attention_changed_cannot_push_stale_unread() {
    let fake = Arc::new(Fake::default());
    let id = fake
        .overview
        .lock()
        .unwrap()
        .sessions
        .keys()
        .next()
        .unwrap()
        .clone();
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter
        .request(request(serde_json::json!({"type": "overview", "id": 1})))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "result");

    // Start from `unread = false` so an accepted stale `unread: true` snapshot would
    // differ from `adapter.statuses` and emit a stale `status` push.
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut(&id)
        .unwrap()
        .status
        .unread = true;
    let (release, gate) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    *fake.status_gate.lock().unwrap() = Some(gate);
    *fake.status_started.lock().unwrap() = Some(started);
    fake.events.emit("chat/tab-attention-changed", &());
    adapter.changed().await.unwrap();
    ready.await.unwrap();

    // Let the status worker finish with its pre-clear `unread: true` snapshot before
    // draining the queued attention-clear event, then force `finish_status_work` to run
    // directly as if `tokio::select!` chose the worker arm before `events.recv()`.
    release.send(()).unwrap();
    let result = adapter.status_work.as_mut().unwrap().await;
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut(&id)
        .unwrap()
        .status
        .unread = false;
    fake.events.emit("chat/tab-attention-changed", &());
    adapter.finish_status_work(result).unwrap();

    while adapter.status_work.is_some() {
        adapter.changed().await.unwrap();
    }
    assert!(adapter.next(false).await.unwrap().is_none());

    adapter
        .request(request(serde_json::json!({"type": "overview", "id": 2})))
        .await
        .unwrap();
    let msg = next(&mut adapter).await;
    assert_eq!(msg["type"], "result");
    let overview: runner_core::companion::Overview =
        serde_json::from_value(msg["result"].clone()).unwrap();
    assert!(!overview.sessions[&id].status.unread);
}

#[tokio::test]
async fn overview_waits_for_newer_status_revision_before_publishing_clean_status() {
    let fake = Arc::new(Fake::default());
    let id = fake
        .overview
        .lock()
        .unwrap()
        .sessions
        .keys()
        .next()
        .unwrap()
        .clone();
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut(&id)
        .unwrap()
        .status
        .unread = true;
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter
        .request(request(serde_json::json!({"type": "overview", "id": 1})))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "result");

    fake.capture_overview_before_gate
        .store(true, Ordering::Relaxed);
    let (release_ov, ov_gate) = std::sync::mpsc::channel();
    let (ov_started, ov_ready) = tokio::sync::oneshot::channel();
    *fake.overview_gate.lock().unwrap() = Some(ov_gate);
    *fake.overview_started.lock().unwrap() = Some(ov_started);
    adapter
        .request(request(serde_json::json!({"type": "overview", "id": 2})))
        .await
        .unwrap();
    ov_ready.await.unwrap();

    // Host clears unread while `overview_work` already captured `unread: true`,
    // and the newer status worker is still in flight.
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut(&id)
        .unwrap()
        .status
        .unread = false;
    let (release_st, st_gate) = std::sync::mpsc::channel();
    let (st_started, st_ready) = tokio::sync::oneshot::channel();
    *fake.status_gate.lock().unwrap() = Some(st_gate);
    *fake.status_started.lock().unwrap() = Some(st_started);
    fake.events.emit("chat/tab-attention-changed", &());
    adapter.changed().await.unwrap();
    st_ready.await.unwrap();

    release_ov.send(()).unwrap();
    while adapter.overview_work.is_some() {
        adapter.changed().await.unwrap();
    }
    assert!(adapter.next(true).await.unwrap().is_none());
    assert!(adapter.pending_overview.is_some());
    assert!(adapter.status_work.is_some());

    release_st.send(()).unwrap();
    let mut seen_status_false = false;
    let mut seen_overview_false = false;
    for _ in 0..2 {
        let msg = next(&mut adapter).await;
        match msg["type"].as_str().unwrap() {
            "status" => {
                let status: runner_core::companion::StatusPush =
                    serde_json::from_value(msg).unwrap();
                assert_eq!(status.session, id);
                assert!(!status.status.unread);
                seen_status_false = true;
            }
            "result" => {
                assert_eq!(msg["id"], 2);
                let overview: runner_core::companion::Overview =
                    serde_json::from_value(msg["result"].clone()).unwrap();
                assert!(!overview.sessions[&id].status.unread);
                seen_overview_false = true;
            }
            other => panic!("unexpected companion message {other}: {msg}"),
        }
    }
    assert!(seen_status_false && seen_overview_false);
    assert!(adapter.next(false).await.unwrap().is_none());
}

#[tokio::test]
async fn files_events_schedule_overview_without_marking_statuses_dirty_and_watch_cleans_up() {
    use runner_core::protocol::files::{FILES_CHANGED_EVENT, FILES_STATUS_EVENT};

    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();

    // Non-root files/changed does not schedule overview or mark statuses dirty.
    fake.events.emit(
        FILES_CHANGED_EVENT,
        &serde_json::json!({"folders": ["src"]}),
    );
    adapter.changed().await.unwrap();
    assert!(adapter.overview_due.is_none());
    assert!(!adapter.status_dirty);

    // files/status schedules overview without touching status worker.
    fake.events
        .emit(FILES_STATUS_EVENT, &serde_json::json!({"root": "/tmp/r"}));
    adapter.changed().await.unwrap();
    assert!(adapter.overview_due.is_some());
    assert!(!adapter.status_dirty);
    adapter.overview_due = None;

    // Root files/changed ([""]) schedules overview too.
    fake.events
        .emit(FILES_CHANGED_EVENT, &serde_json::json!({"folders": [""]}));
    adapter.changed().await.unwrap();
    assert!(adapter.overview_due.is_some());
    assert!(!adapter.status_dirty);

    // Real DaemonCore channel watches non-missing git roots in overview and releases watches on drop.
    let temp = tempfile::Builder::new()
        .prefix("1213-m2-comp-watch-")
        .tempdir()
        .unwrap();
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let status = std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&repo_dir)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::write(repo_dir.join("a.txt"), "hi\n").unwrap();
    assert!(std::process::Command::new("git")
        .args(["add", "-A"])
        .current_dir(&repo_dir)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@e")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@e")
        .current_dir(&repo_dir)
        .status()
        .unwrap()
        .success());

    let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
    let backend = Arc::new(super::core::DaemonCore::new(Arc::downgrade(&core)));
    let repo_str = repo_dir.to_string_lossy().into_owned();
    let norm_repo = runner_core::app_paths::normalize_checkout_path(&repo_dir);
    backend.sync_overview_watches(99, vec![norm_repo.clone()], vec![]);
    assert!(core.files.watched_roots().contains(&norm_repo));
    backend.release_channel(99);
    assert!(core.files.watched_roots().is_empty());
    let _ = repo_str;
}

fn init_worktree_git_repo(repo_dir: &std::path::Path, branch: &str) -> std::path::PathBuf {
    let run_git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@e")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@e")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::create_dir_all(repo_dir).unwrap();
    run_git(repo_dir, &["init", "-q", "-b", "main"]);
    run_git(repo_dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo_dir.join("README.md"), "base\n").unwrap();
    run_git(repo_dir, &["add", "-A"]);
    run_git(repo_dir, &["commit", "-q", "-m", "init"]);
    let leaf = branch.replace('/', "-");
    let wt = repo_dir.join(".worktrees").join(leaf);
    run_git(
        repo_dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            wt.to_str().unwrap(),
            "main",
        ],
    );
    wt
}

fn seed_worktree_tab_session(
    core: &crate::AppCore,
    repo_dir: &std::path::Path,
    wt_dir: &std::path::Path,
) {
    let conn = core.db.get().unwrap();
    let project =
        crate::repo::project::create(&conn, "Repo", Some(repo_dir.to_str().unwrap())).unwrap();
    crate::test_support::insert_test_role(&conn, "role", "coder", "codex", "codex");
    let wt_str = runner_core::app_paths::normalize_checkout_path(wt_dir)
        .to_string_lossy()
        .into_owned();
    let mut s = crate::repo::session::SessionRowDb::new_running("s-wt".into());
    s.status = crate::model::SessionStatus::Stopped;
    s.role_id = Some("role".into());
    s.agent_runtime = Some("codex".into());
    s.project_id = Some(project.id.clone());
    s.cwd = Some(wt_str);
    s.title = Some("WT Chat".into());
    crate::repo::session::insert(&conn, &s).unwrap();
    let project_node = crate::repo::node::ensure_project_node(&conn, &project.id).unwrap();
    let layout = serde_json::json!({"preset": "single", "slots": ["s-wt"], "sizes": {}});
    crate::repo::node::create_tab(
        &conn,
        Some(&project_node.id),
        "WT Tab",
        0,
        &layout.to_string(),
    )
    .unwrap();
}

async fn pump_adapter_message(adapter: &mut Adapter) -> HostMessage {
    loop {
        if let Some(bytes) = adapter.next(false).await.unwrap() {
            return serde_json::from_slice(&bytes).unwrap();
        }
        adapter.changed().await.unwrap();
    }
}

#[tokio::test]
async fn disconnect_during_delayed_overview_watch_registration_releases_all_watches() {
    let temp = tempfile::Builder::new()
        .prefix("1213-m2-comp-r7-")
        .tempdir()
        .unwrap();
    let repo_dir = temp.path().join("repo");
    let wt = init_worktree_git_repo(&repo_dir, "feat/r7");
    let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
    seed_worktree_tab_session(&core, &repo_dir, &wt);

    struct DelayedWatchCore {
        inner: super::core::DaemonCore,
        core: Arc<crate::AppCore>,
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        released: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        watched_during_sync: std::sync::atomic::AtomicUsize,
    }
    impl Core for DelayedWatchCore {
        fn overview(&self) -> core::Result<Overview> {
            self.inner.overview()
        }
        fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
            self.inner.statuses()
        }
        fn subscribe(&self) -> core::Result<broadcast::Receiver<crate::events::AppEvent>> {
            self.inner.subscribe()
        }
        fn attach(
            self: Arc<Self>,
            session: &str,
            history: usize,
            channel: u64,
        ) -> core::Result<super::core::Attachment> {
            Arc::new(super::core::DaemonCore::new(Arc::downgrade(&self.core)))
                .attach(session, history, channel)
        }
        fn resize(
            &self,
            session: &str,
            channel: u64,
            name: &str,
            size: (u16, u16),
            cell_size: (u16, u16),
            control: Control,
        ) -> core::Result<()> {
            self.inner
                .resize(session, channel, name, size, cell_size, control)
        }
        fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> core::Result<()> {
            self.inner.input(session, channel, bytes)
        }
        fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
            self.inner.detach(session, subscriber, channel, release)
        }
        fn closed_reason(&self, session: &str) -> ClosedReason {
            self.inner.closed_reason(session)
        }
        fn release_channel(&self, channel: u64) {
            self.inner.release_channel(channel);
            if let Some(tx) = self.released.lock().unwrap().take() {
                let _ = tx.send(());
            }
        }
        fn sync_overview_watches(
            &self,
            channel: u64,
            to_watch: Vec<std::path::PathBuf>,
            to_unwatch: Vec<std::path::PathBuf>,
        ) -> Vec<std::path::PathBuf> {
            if let Some(tx) = self.entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release.lock().unwrap().take() {
                let _ = rx.recv();
            }
            let failed = self
                .inner
                .sync_overview_watches(channel, to_watch, to_unwatch);
            self.watched_during_sync
                .store(self.core.files.watched_roots().len(), Ordering::SeqCst);
            failed
        }
    }

    let (entered_tx, mut entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let (released_tx, released_rx) = tokio::sync::oneshot::channel();
    let delayed = Arc::new(DelayedWatchCore {
        inner: super::core::DaemonCore::new(Arc::downgrade(&core)),
        core: core.clone(),
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(Some(release_rx)),
        released: Mutex::new(Some(released_tx)),
        watched_during_sync: Default::default(),
    });
    let mut adapter = Adapter::new(delayed.clone(), 42, String::new()).unwrap();
    adapter
        .request(serde_json::from_str::<ClientMessage>(r#"{"id":1,"type":"overview"}"#).unwrap())
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            tokio::select! {
                _ = &mut entered_rx => break,
                _ = pump_adapter_message(&mut adapter) => {}
            }
        }
    })
    .await
    .expect("overview worker reached sync_overview_watches");

    // Disconnect while watch registration is paused inside spawn_blocking.
    drop(adapter);
    assert_eq!(core.files.watched_roots().len(), 0);

    release_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), released_rx)
        .await
        .expect("channel lease released after overview worker finished")
        .unwrap();
    assert_eq!(
        delayed.watched_during_sync.load(Ordering::SeqCst),
        2,
        "overview worker must subscribe both main and worktree roots before Lease drops"
    );
    assert!(
        core.files.watched_roots().is_empty(),
        "disconnect during delayed watch registration must not leak watches"
    );
}

#[tokio::test]
async fn quiet_companion_tracks_missing_worktree_removal_and_external_recreation_without_synthetic_events(
) {
    use runner_core::protocol::files::{FilesStatusChanged, FILES_STATUS_EVENT};

    let temp = tempfile::Builder::new()
        .prefix("1213-m2-comp-r8-")
        .tempdir()
        .unwrap();
    let repo_dir = temp.path().join("repo");
    let wt = init_worktree_git_repo(&repo_dir, "feat/r8");
    let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
    seed_worktree_tab_session(&core, &repo_dir, &wt);
    let norm_repo = runner_core::app_paths::normalize_checkout_path(&repo_dir);
    let norm_wt = runner_core::app_paths::normalize_checkout_path(&wt);

    let mut events = core.events.subscribe();
    let backend = Arc::new(super::core::DaemonCore::new(Arc::downgrade(&core)));
    let mut adapter = Adapter::new(backend, 77, String::new()).unwrap();
    adapter
        .request(serde_json::from_str::<ClientMessage>(r#"{"id":1,"type":"overview"}"#).unwrap())
        .await
        .unwrap();

    let mut saw_initial_reply = false;
    let mut saw_repo_watch = false;
    let mut saw_wt_watch = false;
    tokio::time::timeout(Duration::from_secs(15), async {
        while !(saw_initial_reply && saw_repo_watch && saw_wt_watch) {
            tokio::select! {
                msg = pump_adapter_message(&mut adapter) => {
                    if let HostMessage::Result(reply) = msg
                        && reply.id == 1
                    {
                        let ov: Overview = serde_json::from_value(reply.result).unwrap();
                        assert!(matches!(
                            ov.sessions["s-wt"].checkout.as_ref(),
                            Some(Checkout::Git { missing: false, branch: Some(b), .. }) if b == "feat/r8"
                        ));
                        saw_initial_reply = true;
                    }
                }
                event = events.recv() => {
                    if let Ok(event) = event
                        && event.name == FILES_STATUS_EVENT
                        && let Ok(changed) = serde_json::from_value::<FilesStatusChanged>(event.payload)
                    {
                        if runner_core::app_paths::same_normalized_checkout_path(&changed.root, &norm_repo) {
                            saw_repo_watch = true;
                        }
                        if runner_core::app_paths::same_normalized_checkout_path(&changed.root, &norm_wt) {
                            saw_wt_watch = true;
                        }
                    }
                }
            }
        }
    })
    .await
    .expect("initial overview reply and both watches armed");

    // Let decoupled watch setup and any initial-status overview refresh settle
    // so no background `git` process holds `.worktrees/feat-r8` as its cwd when
    // Windows deletes the directory below.
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            while adapter.next(false).await.unwrap().is_some() {}
            if adapter.is_overview_idle() {
                break;
            }
            adapter.changed().await.unwrap();
        }
    })
    .await
    .expect("initial overview, watch sync, and follow-up refresh settled");
    let initial_watched = core.files.watched_roots();
    assert!(initial_watched.contains(&norm_repo) && initial_watched.contains(&norm_wt));
    assert_eq!(core.files.path_lookup.active_entries(), 0);

    // 1. Remove the worktree externally -> overview transitions to missing: true while keeping main_checkout watched.
    let remove = std::process::Command::new("git")
        .args(["worktree", "remove", ".worktrees/feat-r8"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();
    assert!(
        remove.status.success(),
        "git worktree remove failed: {}",
        String::from_utf8_lossy(&remove.stderr)
    );

    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let HostMessage::Overview(ov) = pump_adapter_message(&mut adapter).await
                && matches!(
                    ov.sessions["s-wt"].checkout.as_ref(),
                    Some(Checkout::Git {
                        missing: true,
                        branch: Some(b),
                        missing_branch: Some(MissingBranchState::Surviving),
                        ..
                    }) if b == "feat/r8"
                )
            {
                break;
            }
        }
    })
    .await
    .expect("missing overview pushed without synthetic Runner event");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let watched_while_missing = core.files.watched_roots();
            if watched_while_missing.contains(&norm_repo)
                && !watched_while_missing.contains(&norm_wt)
            {
                break;
            }
            adapter.changed().await.unwrap();
        }
    })
    .await
    .expect("main_checkout watch must remain and missing worktree watch must drop");

    // 2. Recreate the worktree externally -> surviving main_checkout watch refreshes overview back to live.
    let add = std::process::Command::new("git")
        .args(["worktree", "add", "-q", ".worktrees/feat-r8", "feat/r8"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "git worktree add failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );

    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let HostMessage::Overview(ov) = pump_adapter_message(&mut adapter).await
                && matches!(
                    ov.sessions["s-wt"].checkout.as_ref(),
                    Some(Checkout::Git { missing: false, branch: Some(b), .. }) if b == "feat/r8"
                )
            {
                break;
            }
        }
    })
    .await
    .expect("recreated worktree refreshed overview automatically via main_checkout watch");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if core.files.watched_roots().contains(&norm_wt) {
                break;
            }
            adapter.changed().await.unwrap();
        }
    })
    .await
    .expect("recreated worktree path re-watched after overview");

    drop(adapter);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !core.files.watched_roots().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("offloaded Lease::drop releases companion watches");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_stream_delayed_cleanup_after_detach_releases_control_1377() {
    type NonReleaseGate = (
        tokio::sync::oneshot::Sender<u64>,
        std::sync::mpsc::Receiver<()>,
        tokio::sync::oneshot::Sender<u64>,
    );
    struct GatedDetachCore {
        app: crate::AppCore,
        non_release_gate: Mutex<Option<NonReleaseGate>>,
    }

    impl Core for GatedDetachCore {
        fn overview(&self) -> core::Result<Overview> {
            Ok(Overview {
                projects: vec![],
                tabs: vec![],
                missions: vec![],
                sessions: BTreeMap::new(),
                sidebar: None,
                terminal_palette: None,
            })
        }
        fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
            Ok(BTreeMap::new())
        }
        fn subscribe(&self) -> core::Result<broadcast::Receiver<AppEvent>> {
            Ok(self.app.events.subscribe())
        }
        fn attach(
            self: Arc<Self>,
            session: &str,
            history: usize,
            channel: u64,
        ) -> core::Result<core::Attachment> {
            let (terminal, source) = self
                .app
                .sessions
                .attach_companion_terminal(session, history)
                .map_err(core::failed)?;
            self.app
                .sessions
                .browser_attached(session, terminal.subscriber_id, channel, &self.app.db)
                .map_err(core::failed)?;
            let session = session.to_owned();
            let app = self.app.clone();
            Ok(core::Attachment {
                terminal,
                resync: Arc::new(move |channel| {
                    let attachment = source.attach().map_err(core::failed)?;
                    app.sessions
                        .browser_attached(&session, attachment.subscriber_id, channel, &app.db)
                        .map_err(core::failed)?;
                    Ok(attachment)
                }),
            })
        }
        fn resize(
            &self,
            session: &str,
            channel: u64,
            name: &str,
            size: (u16, u16),
            cell_size: (u16, u16),
            control: Control,
        ) -> core::Result<()> {
            self.app
                .sessions
                .browser_resize(
                    session,
                    channel,
                    name,
                    size.0,
                    size.1,
                    cell_size.0,
                    cell_size.1,
                    matches!(control, Control::Take),
                    matches!(control, Control::Viewport),
                    &self.app.db,
                )
                .map_err(core::failed)
        }
        fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> core::Result<()> {
            self.app
                .sessions
                .browser_input(session, channel, bytes)
                .map_err(core::failed)
        }
        fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
            let done = if !release {
                if let Some((entered, allow, finished)) =
                    self.non_release_gate.lock().unwrap().take()
                {
                    let _ = entered.send(subscriber);
                    let _ = allow.recv();
                    Some(finished)
                } else {
                    None
                }
            } else {
                None
            };
            self.app.sessions.detach_terminal(session, subscriber);
            self.app
                .sessions
                .browser_detached(session, subscriber, channel, release, &self.app.db)
                .unwrap();
            if let Some(finished) = done {
                let _ = finished.send(subscriber);
            }
        }
        fn closed_reason(&self, _: &str) -> ClosedReason {
            ClosedReason::Unknown
        }
        fn release_channel(&self, channel: u64) {
            self.app.sessions.release_browser_channel(channel);
        }
    }

    let root = tempfile::tempdir().unwrap();
    let app = crate::test_support::test_core_in(root.path().to_owned());
    let events: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(app.session_events());
    app.sessions
        .prepare_unlisted_terminal("s1", (80, 24), &app.db, &events)
        .unwrap();
    let _rx = app.sessions.record_terminal_input("s1");

    let gated = Arc::new(GatedDetachCore {
        app: app.clone(),
        non_release_gate: Mutex::new(None),
    });
    let mut adapter = Adapter::new(gated.clone(), 1, "Browser".into()).unwrap();

    // 1. Re-Attach replacement where old `release=false` cleanup finishes AFTER new `release=true` Detach.
    adapter
        .request(request(serde_json::json!({
            "type": "attach",
            "id": 1,
            "session": "s1",
            "cols": 80,
            "rows": 24,
            "control": "take",
            "history": 10
        })))
        .await
        .unwrap();
    while !adapter.terminal_work.is_empty() {
        adapter.changed().await.unwrap();
    }
    assert_eq!(next(&mut adapter).await["id"], 1);
    assert_eq!(app.sessions.browser_controller("s1", 1), Controller::You);
    // Drain initial snapshot + resized chunks from first attach.
    assert_eq!(next(&mut adapter).await["type"], "snapshot");
    assert_eq!(next(&mut adapter).await["type"], "resized");

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (allow_tx, allow_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    *gated.non_release_gate.lock().unwrap() = Some((entered_tx, allow_rx, done_tx));

    adapter
        .request(request(serde_json::json!({
            "type": "attach",
            "id": 2,
            "session": "s1",
            "cols": 90,
            "rows": 26,
            "control": "take",
            "history": 10
        })))
        .await
        .unwrap();
    while !adapter.terminal_work.is_empty() {
        adapter.changed().await.unwrap();
    }
    assert_eq!(next(&mut adapter).await["id"], 2);
    let old_sub = tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("old subscriber release=false cleanup started")
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "snapshot");
    assert_eq!(next(&mut adapter).await["type"], "resized");

    adapter
        .request(request(serde_json::json!({
            "type": "detach",
            "id": 3,
            "session": "s1"
        })))
        .await
        .unwrap();
    while !adapter.terminal_work.is_empty() {
        adapter.changed().await.unwrap();
    }
    assert_eq!(next(&mut adapter).await["id"], 3);
    assert_eq!(
        app.sessions.browser_controller("s1", 1),
        Controller::None,
        "explicit detach must release control before delayed replacement cleanup finishes"
    );

    allow_tx.send(()).unwrap();
    let finished_sub = tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .expect("old subscriber release=false cleanup finished")
        .unwrap();
    assert_eq!(finished_sub, old_sub);
    assert_eq!(
        app.sessions.browser_controller("s1", 1),
        Controller::None,
        "control must stay None on still-open channel after delayed release=false cleanup completes"
    );

    // 2. Resync replacement where old `release=false` cleanup finishes AFTER new `release=true` Detach.
    adapter
        .request(request(serde_json::json!({
            "type": "attach",
            "id": 4,
            "session": "s1",
            "cols": 84,
            "rows": 25,
            "control": "take",
            "history": 10
        })))
        .await
        .unwrap();
    while !adapter.terminal_work.is_empty() {
        adapter.changed().await.unwrap();
    }
    assert_eq!(next(&mut adapter).await["id"], 4);
    assert_eq!(next(&mut adapter).await["type"], "snapshot");
    assert_eq!(next(&mut adapter).await["type"], "resized");
    assert_eq!(app.sessions.browser_controller("s1", 1), Controller::You);

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (allow_tx, allow_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    *gated.non_release_gate.lock().unwrap() = Some((entered_tx, allow_rx, done_tx));

    adapter
        .streams
        .front()
        .unwrap()
        .queue
        .lock()
        .unwrap()
        .push(TerminalFrame::Resync);
    assert_eq!(next(&mut adapter).await["type"], "snapshot");
    let old_resync_sub = tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("resync replaced subscriber release=false cleanup started")
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "resized");

    adapter
        .request(request(serde_json::json!({
            "type": "detach",
            "id": 5,
            "session": "s1"
        })))
        .await
        .unwrap();
    while !adapter.terminal_work.is_empty() {
        adapter.changed().await.unwrap();
    }
    assert_eq!(next(&mut adapter).await["id"], 5);
    assert_eq!(app.sessions.browser_controller("s1", 1), Controller::None);

    allow_tx.send(()).unwrap();
    let finished_resync_sub = tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .expect("resync replaced subscriber release=false cleanup finished")
        .unwrap();
    assert_eq!(finished_resync_sub, old_resync_sub);
    assert_eq!(
        app.sessions.browser_controller("s1", 1),
        Controller::None,
        "resync replacement cleanup finishing late must keep controller=None on open channel"
    );

    drop(adapter);
    app.sessions.drain_terminal_workers();
}

#[test]
fn cleanup_dropped_by_a_shutting_down_blocking_pool_still_runs_its_nested_cleanup() {
    struct Nested(std::sync::mpsc::Sender<()>);
    impl Drop for Nested {
        fn drop(&mut self) {
            let done = self.0.clone();
            offload_cleanup(move || {
                tokio::spawn(async {});
                let _ = done.send(());
            });
        }
    }
    struct Outer(Option<Nested>);
    impl Drop for Outer {
        fn drop(&mut self) {
            let nested = self.0.take();
            offload_cleanup(move || drop(nested));
        }
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (done_tx, done) = std::sync::mpsc::channel();
    drop(runtime.spawn_blocking(move || {
        entered_tx.send(()).unwrap();
        let _ = released.recv();
        Outer(Some(Nested(done_tx)))
    }));
    entered.recv().unwrap();
    runtime.shutdown_timeout(Duration::ZERO);
    release.send(()).unwrap();
    assert!(
        done.recv_timeout(Duration::from_secs(10)).is_ok(),
        "a cleanup dropped unrun during pool shutdown must neither deadlock nor be lost"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn companion_defers_unavailable_snapshot_without_blanking_prior_screen() {
    use base64::Engine as _;

    struct RealCore {
        app: crate::AppCore,
    }
    impl Core for RealCore {
        fn overview(&self) -> core::Result<Overview> {
            Ok(Overview {
                projects: vec![],
                tabs: vec![],
                missions: vec![],
                sessions: BTreeMap::new(),
                sidebar: None,
                terminal_palette: None,
            })
        }
        fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
            Ok(BTreeMap::new())
        }
        fn subscribe(&self) -> core::Result<broadcast::Receiver<AppEvent>> {
            Ok(self.app.events.subscribe())
        }
        fn attach(
            self: Arc<Self>,
            session: &str,
            history: usize,
            channel: u64,
        ) -> core::Result<core::Attachment> {
            let (terminal, source) = self
                .app
                .sessions
                .attach_companion_terminal(session, history)
                .map_err(core::failed)?;
            self.app
                .sessions
                .browser_attached(session, terminal.subscriber_id, channel, &self.app.db)
                .map_err(core::failed)?;
            let session = session.to_owned();
            let app = self.app.clone();
            Ok(core::Attachment {
                terminal,
                resync: Arc::new(move |channel| {
                    let attachment = source.attach().map_err(core::failed)?;
                    app.sessions
                        .browser_attached(&session, attachment.subscriber_id, channel, &app.db)
                        .map_err(core::failed)?;
                    Ok(attachment)
                }),
            })
        }
        fn resize(
            &self,
            session: &str,
            channel: u64,
            name: &str,
            size: (u16, u16),
            cell_size: (u16, u16),
            control: Control,
        ) -> core::Result<()> {
            self.app
                .sessions
                .browser_resize(
                    session,
                    channel,
                    name,
                    size.0,
                    size.1,
                    cell_size.0,
                    cell_size.1,
                    matches!(control, Control::Take),
                    matches!(control, Control::Viewport),
                    &self.app.db,
                )
                .map_err(core::failed)
        }
        fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> core::Result<()> {
            self.app
                .sessions
                .browser_input(session, channel, bytes)
                .map_err(core::failed)
        }
        fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
            self.app.sessions.detach_terminal(session, subscriber);
            self.app
                .sessions
                .browser_detached(session, subscriber, channel, release, &self.app.db)
                .unwrap();
        }
        fn closed_reason(&self, _: &str) -> ClosedReason {
            ClosedReason::Unknown
        }
        fn release_channel(&self, channel: u64) {
            self.app.sessions.release_browser_channel(channel);
        }
    }

    let root = tempfile::tempdir().unwrap();
    let app = crate::test_support::test_core_in(root.path().to_owned());
    let events: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(app.session_events());
    app.sessions
        .prepare_unlisted_terminal("s-unavail", (40, 4), &app.db, &events)
        .unwrap();
    app.sessions
        .ingest_output_chunk("s-unavail", None, b"KEEPME", events.as_ref());

    let core = Arc::new(RealCore { app: app.clone() });
    let mut adapter = Adapter::new(core, 1, "Phone".into()).unwrap();
    adapter
        .request(request(serde_json::json!({
            "type": "attach",
            "id": 1,
            "session": "s-unavail",
            "cols": 40,
            "rows": 4,
            "control": "ifFree"
        })))
        .await
        .unwrap();
    while !adapter.terminal_work.is_empty() {
        adapter.changed().await.unwrap();
    }
    assert_eq!(next(&mut adapter).await["id"], 1);
    let init_snap = next(&mut adapter).await;
    assert_eq!(init_snap["type"], "snapshot");
    let init_bytes = base64::engine::general_purpose::STANDARD
        .decode(init_snap["data"].as_str().unwrap())
        .unwrap();
    assert!(init_bytes.windows(b"KEEPME".len()).any(|w| w == b"KEEPME"));
    assert_eq!(next(&mut adapter).await["type"], "resized");

    // Feed an open >64 KiB OSC so continuation capture fails (`unavailable: true`)
    // and force a companion resync.
    let mut oversize = b"\x1b]2;".to_vec();
    oversize.resize(oversize.len() + 65_537, b'x');
    app.sessions
        .ingest_output_chunk("s-unavail", None, &oversize, events.as_ref());
    adapter
        .streams
        .front()
        .unwrap()
        .queue
        .lock()
        .unwrap()
        .push(TerminalFrame::Resync);

    // Drive the adapter briefly while unavailable: it must NEVER emit an empty
    // HostMessage::Snapshot that would blank the remote client's KEEPME screen.
    let emitted_while_unavailable = tokio::time::timeout(Duration::from_millis(120), async {
        loop {
            if let Some(bytes) = adapter.next(true).await.unwrap() {
                let msg: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                if msg["type"] == "snapshot" {
                    return Some(msg);
                }
            }
            adapter.changed().await.unwrap();
        }
    })
    .await
    .ok()
    .flatten();
    assert!(
        emitted_while_unavailable.is_none(),
        "unavailable companion snapshot must not cross v1 as an empty snapshot: {emitted_while_unavailable:?}"
    );

    // Abort the oversize OSC with CAN, write AFTER, and open a short partial CSI:
    // snapshot becomes representable again and the host automatically pushes a
    // valid non-empty snapshot + resized pair carrying KEEPME and AFTER.
    app.sessions
        .ingest_output_chunk("s-unavail", None, b"\x18AFTER\x1b[", events.as_ref());
    let mut recovered = Vec::new();
    let snap_seq = loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), next(&mut adapter))
            .await
            .expect("companion recovered snapshot");
        if msg["type"] != "snapshot" {
            continue;
        }
        let chunk = base64::engine::general_purpose::STANDARD
            .decode(msg["data"].as_str().unwrap())
            .unwrap();
        recovered.extend_from_slice(&chunk);
        if !msg["more"].as_bool().unwrap() {
            break msg["seq"].as_u64().unwrap();
        }
    };
    let resized = next(&mut adapter).await;
    assert_eq!(resized["type"], "resized");
    assert_eq!(resized["seq"].as_u64().unwrap(), snap_seq);
    assert!(
        recovered.windows(b"KEEPME".len()).any(|w| w == b"KEEPME")
            && recovered.windows(b"AFTER".len()).any(|w| w == b"AFTER"),
        "recovered companion snapshot lost content: {:?}",
        String::from_utf8_lossy(&recovered)
    );

    drop(adapter);
    app.sessions.drain_terminal_workers();
}

fn run_bounded_git(dir: &std::path::Path, args: &[&str]) {
    let mut command = std::process::Command::new("git");
    command
        .current_dir(dir)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    crate::session::process::prepare_headless_fork(&mut command);
    let output = crate::session::process::run_command_with_timeout(
        command,
        crate::files::git::GIT_COMMAND_DEADLINE,
    )
    .unwrap_or_else(|error| panic!("git {args:?} in {}: {error}", dir.display()));
    assert!(
        output.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
}

fn init_git_repo(repo_dir: &std::path::Path) {
    std::fs::create_dir_all(repo_dir).unwrap();
    run_bounded_git(repo_dir, &["init", "-q", "-b", "main"]);
    std::fs::write(repo_dir.join("README.md"), "hello\n").unwrap();
    run_bounded_git(repo_dir, &["add", "-A"]);
    run_bounded_git(repo_dir, &["commit", "-q", "-m", "init"]);
}

async fn next_reply(adapter: &mut Adapter) -> serde_json::Value {
    loop {
        let msg = next(adapter).await;
        if matches!(msg["type"].as_str(), Some("result" | "error")) {
            return msg;
        }
    }
}

#[tokio::test]
async fn remote_overview_returns_at_deadline_with_none_for_stalled_project_and_watch_does_not_delay_it_1507(
) {
    let temp = tempfile::tempdir().unwrap();
    let healthy_repo = temp.path().join("healthy-repo");
    let stalled_repo = temp.path().join("stalled-repo");
    init_git_repo(&healthy_repo);
    init_git_repo(&stalled_repo);

    let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
    {
        let conn = core.db.get().unwrap();
        let healthy_project =
            crate::repo::project::create(&conn, "Healthy", Some(healthy_repo.to_str().unwrap()))
                .unwrap();
        let stalled_project =
            crate::repo::project::create(&conn, "Stalled", Some(stalled_repo.to_str().unwrap()))
                .unwrap();
        let healthy_parent =
            crate::repo::node::ensure_project_node(&conn, &healthy_project.id).unwrap();
        let stalled_parent =
            crate::repo::node::ensure_project_node(&conn, &stalled_project.id).unwrap();

        for (sid, parent_id, project_id, cwd) in [
            (
                "s-healthy-1507",
                healthy_parent.id.as_str(),
                healthy_project.id.as_str(),
                healthy_repo.to_str().unwrap(),
            ),
            (
                "s-stalled-1507",
                stalled_parent.id.as_str(),
                stalled_project.id.as_str(),
                stalled_repo.to_str().unwrap(),
            ),
        ] {
            let mut row =
                crate::test_support::test_session_row(sid, crate::model::SessionStatus::Stopped);
            row.project_id = Some(project_id.into());
            row.cwd = Some(cwd.into());
            crate::test_support::insert_session_row(&conn, &row).unwrap();
            crate::repo::node::create_tab(
                &conn,
                Some(parent_id),
                sid,
                0,
                &serde_json::json!({ "preset": "single", "slots": [sid], "sizes": {} }).to_string(),
            )
            .unwrap();
        }
    }

    // Keep the full per-path deadline while `healthy_repo` runs its real git
    // lookup, then lower it inside `healthy_repo`'s hook so only `stalled_repo`
    // hits a short timeout (zero flakiness under heavy parallel test load).
    let pl = core.files.path_lookup.clone();
    core.files.path_lookup.add_hook(&healthy_repo, move || {
        pl.set_timeout(Duration::from_millis(120));
    });
    let (stalled_entered, stalled_release) = core.files.path_lookup.hold_path(&stalled_repo);

    struct BlockingWatchCore {
        inner: super::core::DaemonCore,
        watch_entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        watch_release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }
    impl Core for BlockingWatchCore {
        fn overview(&self) -> core::Result<Overview> {
            self.inner.overview()
        }
        fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
            self.inner.statuses()
        }
        fn subscribe(&self) -> core::Result<broadcast::Receiver<crate::events::AppEvent>> {
            self.inner.subscribe()
        }
        fn attach(
            self: Arc<Self>,
            session: &str,
            history: usize,
            channel: u64,
        ) -> core::Result<super::core::Attachment> {
            Arc::new(self.inner.clone()).attach(session, history, channel)
        }
        fn resize(
            &self,
            session: &str,
            channel: u64,
            name: &str,
            size: (u16, u16),
            cell_size: (u16, u16),
            control: Control,
        ) -> core::Result<()> {
            self.inner
                .resize(session, channel, name, size, cell_size, control)
        }
        fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> core::Result<()> {
            self.inner.input(session, channel, bytes)
        }
        fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
            self.inner.detach(session, subscriber, channel, release)
        }
        fn closed_reason(&self, session: &str) -> ClosedReason {
            self.inner.closed_reason(session)
        }
        fn release_channel(&self, channel: u64) {
            self.inner.release_channel(channel)
        }
        fn sync_overview_watches(
            &self,
            channel: u64,
            to_watch: Vec<std::path::PathBuf>,
            to_unwatch: Vec<std::path::PathBuf>,
        ) -> Vec<std::path::PathBuf> {
            if let Some(tx) = self.watch_entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.watch_release.lock().unwrap().take() {
                let _ = rx.recv();
            }
            self.inner
                .sync_overview_watches(channel, to_watch, to_unwatch)
        }
    }

    let (watch_entered_tx, watch_entered_rx) = tokio::sync::oneshot::channel();
    let (watch_release_tx, watch_release_rx) = std::sync::mpsc::channel();
    let backend = Arc::new(BlockingWatchCore {
        inner: super::core::DaemonCore::new(Arc::downgrade(&core)),
        watch_entered: Mutex::new(Some(watch_entered_tx)),
        watch_release: Mutex::new(Some(watch_release_rx)),
    });
    let mut adapter = Adapter::new(backend, 1507, String::new()).unwrap();
    adapter
        .request(serde_json::from_str::<ClientMessage>(r#"{"id":1,"type":"overview"}"#).unwrap())
        .await
        .unwrap();

    // Overview reply MUST arrive while watch setup is still held on `watch_release_rx`.
    let reply = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("overview must return at its scan deadline without waiting for watch setup");
    assert_eq!(reply["type"], "result");
    assert_eq!(reply["id"], 1);
    assert_eq!(
        reply["result"]["sessions"]["s-healthy-1507"]["checkout"]["status"], "git",
        "healthy project must include git checkout: {reply}"
    );
    assert_eq!(
        reply["result"]["sessions"]["s-healthy-1507"]["checkout"]["kind"], "main",
        "healthy project checkout kind must be main: {reply}"
    );
    assert!(
        reply["result"]["sessions"]["s-stalled-1507"]["checkout"].is_null(),
        "stalled project must degrade to checkout=None: {reply}"
    );
    stalled_entered
        .recv_timeout(Duration::from_secs(5))
        .unwrap();

    // Confirm background watch setup did start after overview replied, then release both gates.
    tokio::time::timeout(Duration::from_secs(5), watch_entered_rx)
        .await
        .expect("background watch sync starts after overview reply")
        .unwrap();
    watch_release_tx.send(()).unwrap();
    stalled_release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_repo, Duration::from_secs(5)));

    // Restore normal deadlines and verify the stalled project recovers without restart.
    core.files
        .path_lookup
        .set_timeout(crate::files::path_lookup::PATH_LOOKUP_DEADLINE);
    core.files
        .set_overview_deadline(super::core::OVERVIEW_DEADLINE);
    adapter
        .request(serde_json::from_str::<ClientMessage>(r#"{"id":2,"type":"overview"}"#).unwrap())
        .await
        .unwrap();
    let recovered = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("recovered overview reply");
    assert_eq!(recovered["type"], "result");
    assert_eq!(recovered["id"], 2);
    assert_eq!(
        recovered["result"]["sessions"]["s-stalled-1507"]["checkout"]["status"], "git",
        "stalled project checkout must recover after hold releases: {recovered}"
    );
    assert_eq!(
        recovered["result"]["sessions"]["s-stalled-1507"]["checkout"]["kind"], "main",
        "recovered project checkout kind must be main: {recovered}"
    );

    // Also verify `overview_deadline` independently caps the scan even when
    // the per-path lookup timeout is much larger (30 s).
    core.files.path_lookup.set_timeout(Duration::from_secs(30));
    core.files.set_overview_deadline(Duration::from_millis(200));
    let (_scan_entered, scan_release) = core.files.path_lookup.hold_path(&stalled_repo);
    adapter
        .request(serde_json::from_str::<ClientMessage>(r#"{"id":3,"type":"overview"}"#).unwrap())
        .await
        .unwrap();
    let capped = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("overview must return at overview_deadline instead of waiting 30 s");
    assert_eq!(capped["type"], "result");
    assert_eq!(capped["id"], 3);
    assert!(
        capped["result"]["sessions"]["s-stalled-1507"]["checkout"].is_null(),
        "scan-deadline-capped stalled project must degrade to checkout=None: {capped}"
    );
    let _ = scan_release.send(());
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_repo, Duration::from_secs(5)));
}

#[tokio::test]
async fn remote_overview_watch_and_unwatch_stay_in_order_per_channel_1507() {
    let temp = tempfile::tempdir().unwrap();
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);

    let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
    let project_a_id;
    let tab_a_id;
    let session_a_id = "s-a-order-1507".to_owned();
    {
        let conn = core.db.get().unwrap();
        let project_a =
            crate::repo::project::create(&conn, "Repo A", Some(repo_a.to_str().unwrap())).unwrap();
        project_a_id = project_a.id.clone();
        let parent_a = crate::repo::node::ensure_project_node(&conn, &project_a.id).unwrap();
        let mut row = crate::test_support::test_session_row(
            &session_a_id,
            crate::model::SessionStatus::Stopped,
        );
        row.project_id = Some(project_a.id);
        row.cwd = Some(repo_a.to_str().unwrap().into());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
        tab_a_id = crate::repo::node::create_tab(
            &conn,
            Some(&parent_a.id),
            "A",
            0,
            &serde_json::json!({ "preset": "single", "slots": [session_a_id], "sizes": {} })
                .to_string(),
        )
        .unwrap()
        .id;
    }

    type WatchRecord = (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>);
    struct OrderedWatchCore {
        inner: super::core::DaemonCore,
        first_entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        first_release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        second_done: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        in_flight: std::sync::atomic::AtomicUsize,
        max_concurrent: std::sync::atomic::AtomicUsize,
        calls: Mutex<Vec<WatchRecord>>,
    }
    impl Core for OrderedWatchCore {
        fn overview(&self) -> core::Result<Overview> {
            self.inner.overview()
        }
        fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
            self.inner.statuses()
        }
        fn subscribe(&self) -> core::Result<broadcast::Receiver<crate::events::AppEvent>> {
            self.inner.subscribe()
        }
        fn attach(
            self: Arc<Self>,
            session: &str,
            history: usize,
            channel: u64,
        ) -> core::Result<super::core::Attachment> {
            Arc::new(self.inner.clone()).attach(session, history, channel)
        }
        fn resize(
            &self,
            session: &str,
            channel: u64,
            name: &str,
            size: (u16, u16),
            cell_size: (u16, u16),
            control: Control,
        ) -> core::Result<()> {
            self.inner
                .resize(session, channel, name, size, cell_size, control)
        }
        fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> core::Result<()> {
            self.inner.input(session, channel, bytes)
        }
        fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
            self.inner.detach(session, subscriber, channel, release)
        }
        fn closed_reason(&self, session: &str) -> ClosedReason {
            self.inner.closed_reason(session)
        }
        fn release_channel(&self, channel: u64) {
            self.inner.release_channel(channel)
        }
        fn sync_overview_watches(
            &self,
            channel: u64,
            to_watch: Vec<std::path::PathBuf>,
            to_unwatch: Vec<std::path::PathBuf>,
        ) -> Vec<std::path::PathBuf> {
            let active = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_concurrent.fetch_max(active, Ordering::SeqCst);
            let is_first = self.first_entered.lock().unwrap().take();
            if let Some(tx) = is_first {
                let _ = tx.send(());
                if let Some(rx) = self.first_release.lock().unwrap().take() {
                    let _ = rx.recv();
                }
            }
            self.calls
                .lock()
                .unwrap()
                .push((to_watch.clone(), to_unwatch.clone()));
            let failed = self
                .inner
                .sync_overview_watches(channel, to_watch, to_unwatch);
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            if self.calls.lock().unwrap().len() == 2 {
                if let Some(tx) = self.second_done.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
            failed
        }
    }

    let (first_entered_tx, first_entered_rx) = tokio::sync::oneshot::channel();
    let (first_release_tx, first_release_rx) = std::sync::mpsc::channel();
    let (second_done_tx, mut second_done_rx) = tokio::sync::oneshot::channel();
    let backend = Arc::new(OrderedWatchCore {
        inner: super::core::DaemonCore::new(Arc::downgrade(&core)),
        first_entered: Mutex::new(Some(first_entered_tx)),
        first_release: Mutex::new(Some(first_release_rx)),
        second_done: Mutex::new(Some(second_done_tx)),
        in_flight: Default::default(),
        max_concurrent: Default::default(),
        calls: Mutex::default(),
    });
    let mut adapter = Adapter::new(backend.clone(), 1508, String::new()).unwrap();

    // Overview 1 watches repo_a and blocks inside sync_overview_watches #1.
    adapter
        .request(serde_json::from_str::<ClientMessage>(r#"{"id":1,"type":"overview"}"#).unwrap())
        .await
        .unwrap();
    let first = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .unwrap();
    assert_eq!(first["id"], 1);
    tokio::time::timeout(Duration::from_secs(5), first_entered_rx)
        .await
        .unwrap()
        .unwrap();

    // Replace repo_a with repo_b and request Overview 2 while watch sync #1 is still held.
    {
        let conn = core.db.get().unwrap();
        crate::repo::node::delete(&conn, &tab_a_id).unwrap();
        crate::repo::session::archive(&conn, &session_a_id, chrono::Utc::now()).unwrap();
        let _ = project_a_id;
        let project_b =
            crate::repo::project::create(&conn, "Repo B", Some(repo_b.to_str().unwrap())).unwrap();
        let parent_b = crate::repo::node::ensure_project_node(&conn, &project_b.id).unwrap();
        let mut row = crate::test_support::test_session_row(
            "s-b-order-1507",
            crate::model::SessionStatus::Stopped,
        );
        row.project_id = Some(project_b.id);
        row.cwd = Some(repo_b.to_str().unwrap().into());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
        crate::repo::node::create_tab(
            &conn,
            Some(&parent_b.id),
            "B",
            0,
            &serde_json::json!({ "preset": "single", "slots": ["s-b-order-1507"], "sizes": {} })
                .to_string(),
        )
        .unwrap();
    }
    adapter
        .request(serde_json::from_str::<ClientMessage>(r#"{"id":2,"type":"overview"}"#).unwrap())
        .await
        .unwrap();
    let second = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .unwrap();
    assert_eq!(second["id"], 2);
    assert_eq!(
        backend.max_concurrent.load(Ordering::SeqCst),
        1,
        "watch sync #2 must wait for watch sync #1 to finish"
    );

    // Release watch sync #1 and pump adapter so watch sync #2 runs in strict order.
    first_release_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                _ = &mut second_done_rx => break,
                _ = adapter.changed() => {}
            }
        }
    })
    .await
    .expect("watch sync #2 completed after #1");

    assert_eq!(backend.max_concurrent.load(Ordering::SeqCst), 1);
    let calls = backend.calls.lock().unwrap().clone();
    let norm_a = runner_core::app_paths::normalize_checkout_path(&repo_a);
    let norm_b = runner_core::app_paths::normalize_checkout_path(&repo_b);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0], (vec![norm_a.clone()], vec![]));
    assert_eq!(calls[1], (vec![norm_b], vec![norm_a]));
}

#[tokio::test]
async fn stalled_folders_and_start_chat_actions_fail_at_lookup_deadline_and_next_action_runs_in_order_1507(
) {
    let temp = tempfile::tempdir().unwrap();
    let stalled_dir = temp.path().join("stalled-dir");
    let healthy_dir = temp.path().join("healthy-dir");
    std::fs::create_dir_all(stalled_dir.join("inside-stalled")).unwrap();
    std::fs::create_dir_all(healthy_dir.join("inside-healthy")).unwrap();

    let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
    let stalled_project_id;
    let healthy_project_id;
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-pi-1507", "pi", "pi", "pi");
        stalled_project_id =
            crate::repo::project::create(&conn, "Stalled", Some(stalled_dir.to_str().unwrap()))
                .unwrap()
                .id;
        healthy_project_id =
            crate::repo::project::create(&conn, "Healthy", Some(healthy_dir.to_str().unwrap()))
                .unwrap()
                .id;
    }

    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(200));
    let backend = Arc::new(super::core::DaemonCore::new(Arc::downgrade(&core)));
    let mut adapter = Adapter::new(backend, 1509, String::new()).unwrap();

    // 1. Queue stalled `folders` action (#1) followed by healthy `folders` action (#2).
    let (entered1, release1) = core.files.path_lookup.hold_path(&stalled_dir);
    adapter
        .request(ClientMessage::Action(Box::new(ActionRequest::Folders {
            id: 1,
            path: Some(stalled_dir.to_string_lossy().into_owned()),
        })))
        .await
        .unwrap();
    adapter
        .request(ClientMessage::Action(Box::new(ActionRequest::Folders {
            id: 2,
            path: Some(healthy_dir.to_string_lossy().into_owned()),
        })))
        .await
        .unwrap();

    let reply1 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("stalled folders action must fail at its lookup deadline");
    assert_eq!(reply1["type"], "error");
    assert_eq!(reply1["id"], 1);
    assert_eq!(reply1["message"], "The folder on the host is unavailable.");
    entered1.recv_timeout(Duration::from_secs(5)).unwrap();

    let reply2 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("next action after stalled folders must run in FIFO order");
    assert_eq!(reply2["type"], "result");
    assert_eq!(reply2["id"], 2);
    assert_eq!(
        reply2["result"]["folders"],
        serde_json::json!(["inside-healthy"])
    );

    // 2. While `stalled_dir` is STILL stuck, queue `start_chat` in `stalled_project` (#3)
    //    followed by `rename` on `healthy_project` (#4): #3 fast-fails and #4 runs in order.
    adapter
        .request(ClientMessage::Action(Box::new(ActionRequest::StartChat {
            id: 3,
            role: Some("r-pi-1507".into()),
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            project: Some(stalled_project_id),
            cwd: None,
            worktree: None,
            initial_prompt: None,
            create_tab: false,
            cols: 80,
            rows: 24,
        })))
        .await
        .unwrap();
    adapter
        .request(ClientMessage::Action(Box::new(ActionRequest::Rename {
            id: 4,
            target: ActionTarget {
                kind: ActionKind::Project,
                id: healthy_project_id.clone(),
            },
            name: "Healthy After Stall".into(),
        })))
        .await
        .unwrap();

    let reply3 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("start_chat on stuck path must fail");
    assert_eq!(reply3["type"], "error");
    assert_eq!(reply3["id"], 3);
    assert_eq!(reply3["message"], "The folder on the host is unavailable.");

    let reply4 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("next action after failed start_chat must run in FIFO order");
    assert_eq!(reply4["type"], "result");
    assert_eq!(reply4["id"], 4);
    {
        let conn = core.db.get().unwrap();
        assert_eq!(
            crate::repo::project::get(&conn, &healthy_project_id)
                .unwrap()
                .unwrap()
                .name,
            "Healthy After Stall"
        );
    }

    // 3. Release the stalled path and confirm `folders` recovers without restart.
    release1.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_dir, Duration::from_secs(5)));
    core.files
        .path_lookup
        .set_timeout(crate::files::path_lookup::PATH_LOOKUP_DEADLINE);
    adapter
        .request(ClientMessage::Action(Box::new(ActionRequest::Folders {
            id: 5,
            path: Some(stalled_dir.to_string_lossy().into_owned()),
        })))
        .await
        .unwrap();
    let reply5 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("folders on previously stalled path must recover");
    assert_eq!(reply5["type"], "result");
    assert_eq!(reply5["id"], 5);
    assert_eq!(
        reply5["result"]["folders"],
        serde_json::json!(["inside-stalled"])
    );

    // 4. Actual Resume action on a fresh stalled path with the VERY FIRST probe held
    //    must fail at its lookup deadline and let the next FIFO action run.
    let stalled_resume_dir = temp.path().join("stalled-resume-dir");
    std::fs::create_dir_all(&stalled_resume_dir).unwrap();
    {
        let conn = core.db.get().unwrap();
        let mut row = crate::test_support::test_session_row(
            "s-resume-stalled-1507",
            crate::model::SessionStatus::Stopped,
        );
        row.role_id = Some("r-pi-1507".into());
        row.cwd = Some(stalled_resume_dir.to_string_lossy().into_owned());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }
    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(150));
    let (resume_entered, resume_release) = core.files.path_lookup.hold_path(&stalled_resume_dir);
    adapter
        .request(ClientMessage::Action(Box::new(ActionRequest::Resume {
            id: 6,
            session: "s-resume-stalled-1507".into(),
            cols: 80,
            rows: 24,
            restore_in_main: false,
        })))
        .await
        .unwrap();
    adapter
        .request(ClientMessage::Action(Box::new(ActionRequest::Rename {
            id: 7,
            target: ActionTarget {
                kind: ActionKind::Project,
                id: healthy_project_id.clone(),
            },
            name: "Healthy After Stalled Resume".into(),
        })))
        .await
        .unwrap();

    let reply6 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("stalled Resume action must fail at its lookup deadline");
    assert_eq!(reply6["type"], "error");
    assert_eq!(reply6["id"], 6);
    assert_eq!(reply6["message"], "The folder on the host is unavailable.");
    resume_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("Resume must hit bounded lookup at its very first filesystem probe");

    let reply7 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("next action after stalled Resume must run in FIFO order");
    assert_eq!(reply7["type"], "result");
    assert_eq!(reply7["id"], 7);
    {
        let conn = core.db.get().unwrap();
        assert_eq!(
            crate::repo::project::get(&conn, &healthy_project_id)
                .unwrap()
                .unwrap()
                .name,
            "Healthy After Stalled Resume"
        );
    }
    resume_release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_resume_dir, Duration::from_secs(5)));
}

#[tokio::test]
async fn remote_overview_auto_base_timeout_degrades_checkout_to_none_while_no_base_stays_git_1507()
{
    let temp = tempfile::tempdir().unwrap();
    let main_repo = temp.path().join("main-repo");
    let orphan_repo = temp.path().join("orphan-repo");
    init_git_repo(&main_repo);
    init_git_repo(&orphan_repo);

    // Linked worktree with a real auto-base (`main`).
    let feat_wt = main_repo.join(".worktrees/feat-ab");
    run_bounded_git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/ab",
            ".worktrees/feat-ab",
        ],
    );
    // Linked worktree on an unrelated branch with no default base (`main` deleted).
    run_bounded_git(&orphan_repo, &["branch", "-m", "main", "sole"]);
    let orphan_wt = orphan_repo.join(".worktrees/orphan-wt");
    run_bounded_git(
        &orphan_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            ".worktrees/orphan-wt",
        ],
    );

    let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
    {
        let conn = core.db.get().unwrap();
        let p_orphan =
            crate::repo::project::create(&conn, "Orphan", Some(orphan_repo.to_str().unwrap()))
                .unwrap();
        let p_main =
            crate::repo::project::create(&conn, "Main", Some(main_repo.to_str().unwrap())).unwrap();
        let n_orphan = crate::repo::node::ensure_project_node(&conn, &p_orphan.id).unwrap();
        let n_main = crate::repo::node::ensure_project_node(&conn, &p_main.id).unwrap();
        for (sid, parent, pid, cwd) in [
            (
                "s-orphan-wt",
                n_orphan.id.as_str(),
                p_orphan.id.as_str(),
                orphan_wt.to_str().unwrap(),
            ),
            (
                "s-feat-ab",
                n_main.id.as_str(),
                p_main.id.as_str(),
                feat_wt.to_str().unwrap(),
            ),
        ] {
            let mut row =
                crate::test_support::test_session_row(sid, crate::model::SessionStatus::Stopped);
            row.project_id = Some(pid.into());
            row.cwd = Some(cwd.into());
            crate::test_support::insert_session_row(&conn, &row).unwrap();
            crate::repo::node::create_tab(
                &conn,
                Some(parent),
                sid,
                0,
                &serde_json::json!({ "preset": "single", "slots": [sid], "sizes": {} }).to_string(),
            )
            .unwrap();
        }
    }

    // Keep the full per-path deadline for `orphan_wt` and `feat_wt`'s
    // `worktree_checkout` (1st lookup on `feat_wt`), shrink it inside
    // `feat_wt`'s checkout hook so ONLY `worktree_auto_base` (2nd lookup on
    // `feat_wt`) takes the 120 ms deadline, then restore the default as soon as
    // the auto-base hold is entered.
    let feat_top = runner_core::app_paths::normalize_checkout_path(&feat_wt);
    let pl_shrink = core.files.path_lookup.clone();
    core.files.path_lookup.add_hook(&feat_wt, move || {
        pl_shrink.set_timeout(Duration::from_millis(120));
    });
    let (ab_entered, ab_release) = {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let pl_restore = core.files.path_lookup.clone();
        core.files.path_lookup.add_hook(&feat_top, move || {
            pl_restore.set_timeout(crate::files::path_lookup::PATH_LOOKUP_DEADLINE);
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        (entered_rx, release_tx)
    };

    // Overview watch setup is tested separately; skip spawning background
    // `RootWatch` / `git status` threads on temp repos so they cannot race
    // lookup deadlines or teardown on Windows.
    struct NoWatchCore(super::core::DaemonCore);
    impl Core for NoWatchCore {
        fn overview(&self) -> core::Result<Overview> {
            self.0.overview()
        }
        fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
            self.0.statuses()
        }
        fn subscribe(&self) -> core::Result<broadcast::Receiver<crate::events::AppEvent>> {
            self.0.subscribe()
        }
        fn attach(
            self: Arc<Self>,
            session: &str,
            history: usize,
            channel: u64,
        ) -> core::Result<super::core::Attachment> {
            Arc::new(self.0.clone()).attach(session, history, channel)
        }
        fn resize(
            &self,
            session: &str,
            channel: u64,
            name: &str,
            size: (u16, u16),
            cell_size: (u16, u16),
            control: Control,
        ) -> core::Result<()> {
            self.0
                .resize(session, channel, name, size, cell_size, control)
        }
        fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> core::Result<()> {
            self.0.input(session, channel, bytes)
        }
        fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
            self.0.detach(session, subscriber, channel, release)
        }
        fn closed_reason(&self, session: &str) -> ClosedReason {
            self.0.closed_reason(session)
        }
        fn release_channel(&self, channel: u64) {
            self.0.release_channel(channel)
        }
        fn sync_overview_watches(
            &self,
            _channel: u64,
            _to_watch: Vec<std::path::PathBuf>,
            _to_unwatch: Vec<std::path::PathBuf>,
        ) -> Vec<std::path::PathBuf> {
            Vec::new()
        }
    }

    let backend = Arc::new(NoWatchCore(super::core::DaemonCore::new(Arc::downgrade(
        &core,
    ))));
    let mut adapter = Adapter::new(backend, 1510, String::new()).unwrap();
    adapter
        .request(serde_json::from_str::<ClientMessage>(r#"{"id":1,"type":"overview"}"#).unwrap())
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("overview returns with auto-base timeout degraded to None");
    assert_eq!(reply["type"], "result");
    assert_eq!(reply["id"], 1);
    assert!(
        reply["result"]["sessions"]["s-feat-ab"]["checkout"].is_null(),
        "timed-out auto-base must degrade checkout to None: {reply}"
    );
    assert_eq!(
        reply["result"]["sessions"]["s-orphan-wt"]["checkout"]["status"], "git",
        "ordinary no-base linked worktree must stay git: {reply}"
    );
    assert!(
        reply["result"]["sessions"]["s-orphan-wt"]["checkout"]["autoBase"].is_null(),
        "ordinary no-base linked worktree must preserve absent autoBase: {reply}"
    );
    ab_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("auto-base stage was the lookup held");
    assert_eq!(
        core.files.path_lookup.timeout(),
        crate::files::path_lookup::PATH_LOOKUP_DEADLINE
    );

    // Release and confirm recovery restores checkout + autoBase.
    ab_release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&feat_top, Duration::from_secs(5)));
    adapter
        .request(serde_json::from_str::<ClientMessage>(r#"{"id":2,"type":"overview"}"#).unwrap())
        .await
        .unwrap();
    let recovered = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("recovered overview");
    assert_eq!(recovered["type"], "result");
    assert_eq!(recovered["id"], 2);
    assert_eq!(
        recovered["result"]["sessions"]["s-feat-ab"]["checkout"]["status"], "git",
        "{recovered}"
    );
    assert_eq!(
        recovered["result"]["sessions"]["s-feat-ab"]["checkout"]["autoBase"], "main",
        "{recovered}"
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            while adapter.next(false).await.unwrap().is_some() {}
            if adapter.is_overview_idle() {
                break;
            }
            adapter.changed().await.unwrap();
        }
    })
    .await
    .expect("overview and watch sync settle before teardown");
    assert_eq!(core.files.path_lookup.active_entries(), 0);
}

#[tokio::test]
async fn create_project_bounds_trimmed_metadata_once_and_lets_next_action_run_1507() {
    let temp = tempfile::tempdir().unwrap();
    let stalled_dir = temp.path().join("stalled-create-project");
    let healthy_dir = temp.path().join("healthy-create-project");
    std::fs::create_dir_all(&stalled_dir).unwrap();
    std::fs::create_dir_all(&healthy_dir).unwrap();

    let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(120));
    let backend = Arc::new(super::core::DaemonCore::new(Arc::downgrade(&core)));
    let mut adapter = Adapter::new(backend, 1511, String::new()).unwrap();

    // 1. Stalled `CreateProject` with padded whitespace must enter PathLookupGate
    //    ONCE on the trimmed path, fail at the lookup deadline without mutating
    //    SQLite, and let the next FIFO healthy `CreateProject` succeed in order.
    let (stalled_entered, stalled_release) = core.files.path_lookup.hold_path(&stalled_dir);
    let spawns_before = core.files.path_lookup.spawn_count();
    adapter
        .request(ClientMessage::Action(Box::new(
            ActionRequest::CreateProject {
                id: 1,
                name: "Stalled Project".into(),
                path: Some(format!("  {}  ", stalled_dir.display())),
            },
        )))
        .await
        .unwrap();
    adapter
        .request(ClientMessage::Action(Box::new(
            ActionRequest::CreateProject {
                id: 2,
                name: "Healthy Project".into(),
                path: Some(format!("  {}  ", healthy_dir.display())),
            },
        )))
        .await
        .unwrap();

    let reply1 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("stalled CreateProject must time out");
    assert_eq!(reply1["type"], "error");
    assert_eq!(reply1["id"], 1);
    assert_eq!(reply1["message"], "The folder on the host is unavailable.");
    stalled_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("CreateProject entered PathLookupGate on trimmed stalled path");

    let reply2 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("following healthy CreateProject must run in FIFO order");
    assert_eq!(reply2["type"], "result");
    assert_eq!(reply2["id"], 2);
    let healthy_id = reply2["result"]["project"].as_str().unwrap().to_owned();
    assert_eq!(
        core.files.path_lookup.spawn_count(),
        spawns_before + 2,
        "each CreateProject must perform exactly one bounded metadata check"
    );
    {
        let conn = core.db.get().unwrap();
        let projects = crate::repo::project::list(&conn).unwrap();
        assert_eq!(
            projects.len(),
            1,
            "stalled CreateProject must not insert a row"
        );
        assert_eq!(projects[0].id, healthy_id);
        assert_eq!(
            projects[0].cwd.as_deref(),
            Some(healthy_dir.to_string_lossy().as_ref())
        );
    }

    stalled_release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_dir, Duration::from_secs(5)));

    // 2. On Unix, an execute-only (non-readable, 0o111) directory fails `read_dir`
    //    but qualifies under `metadata().is_dir()` — proving CreateProject keeps
    //    its original metadata check instead of adding `read_dir`.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let exec_only = temp.path().join("exec-only-dir");
        std::fs::create_dir_all(&exec_only).unwrap();
        std::fs::set_permissions(&exec_only, std::fs::Permissions::from_mode(0o111)).unwrap();

        core.files
            .path_lookup
            .set_timeout(crate::files::path_lookup::PATH_LOOKUP_DEADLINE);
        adapter
            .request(ClientMessage::Action(Box::new(
                ActionRequest::CreateProject {
                    id: 3,
                    name: "Exec Only".into(),
                    path: Some(format!(" {} ", exec_only.display())),
                },
            )))
            .await
            .unwrap();
        let reply3 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
            .await
            .expect("exec-only CreateProject completes");
        // Restore permissions so tempfile cleanup succeeds cleanly.
        let _ = std::fs::set_permissions(&exec_only, std::fs::Permissions::from_mode(0o755));
        assert_eq!(
            reply3["type"], "result",
            "CreateProject must preserve metadata().is_dir() semantics without read_dir: {reply3}"
        );
        assert_eq!(reply3["id"], 3);
    }
}

fn push_test_frame(queue: &TestQueue, frame: TerminalFrame) {
    queue.state.lock().unwrap().0.push_back(frame);
    queue.ready.notify_one();
}

async fn recv_message(adapter: &mut Adapter) -> serde_json::Value {
    loop {
        if let Some(bytes) = adapter.next(true).await.unwrap() {
            return serde_json::from_slice(&bytes).unwrap();
        }
        adapter.changed().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn terminal_resume_replays_buffered_output_and_resized_with_contiguous_seq_and_releases_control_at_once(
) {
    let fake = Arc::new(Fake::default());
    let queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
    let linger = LingerStore::new();

    let token = linger.token("fp-a");
    let mut ch1 = Adapter::with_linger(
        fake.clone(),
        1,
        "Client A".into(),
        linger.clone(),
        "fp-a".into(),
        token,
    )
    .unwrap();
    ch1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "a", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch1).await,
        serde_json::json!({"type":"result","id":1,"result":null})
    );
    assert_eq!(recv_message(&mut ch1).await["type"], "snapshot");
    let initial = recv_message(&mut ch1).await;
    assert_eq!(initial["type"], "resized");
    let base_seq = initial["seq"].as_u64().unwrap();
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 1);

    push_test_frame(
        &queue,
        TerminalFrame::Output {
            seq: 1,
            bytes: b"one".to_vec().into(),
        },
    );
    let m1 = recv_message(&mut ch1).await;
    assert_eq!(m1["type"], "output");
    assert_eq!(m1["seq"], base_seq + 1);

    push_test_frame(
        &queue,
        TerminalFrame::Resized {
            seq: 2,
            cols: 90,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Browser {
                channel: 1,
                name: "Client A".into(),
            },
        },
    );
    let m2 = recv_message(&mut ch1).await;
    assert_eq!(m2["type"], "resized");
    assert_eq!(m2["seq"], base_seq + 2);
    assert_eq!(m2["cols"], 90);

    tokio::time::advance(OUTPUT_WINDOW).await;
    push_test_frame(
        &queue,
        TerminalFrame::Output {
            seq: 3,
            bytes: b"two".to_vec().into(),
        },
    );
    let m3 = recv_message(&mut ch1).await;
    assert_eq!(m3["type"], "output");
    assert_eq!(m3["seq"], base_seq + 3);

    // Drop channel 1: control is released at once while the stream lingers.
    drop(ch1);
    assert!(linger.contains("fp-a", "a"));
    while !fake.released.lock().unwrap().contains(&1) {
        tokio::task::yield_now().await;
    }
    assert!(fake.detached.lock().unwrap().is_empty());

    // Output arriving while lingering is queued for the resumed channel.
    push_test_frame(
        &queue,
        TerminalFrame::Output {
            seq: 4,
            bytes: b"while-gone".to_vec().into(),
        },
    );

    // Channel 2 resumes from base_seq + 1 (simulating m2 & m3 lost in flight + while-gone).
    let mut ch2 = Adapter::with_linger(
        fake.clone(),
        2,
        "Client A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch2.request(request(serde_json::json!({
        "type": "attach", "id": 2, "session": "a", "cols": 90, "rows": 30,
        "control": "ifFree", "history": null, "resume": base_seq + 1
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":2,"result":{"resumed":true}})
    );
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 1);

    let r2 = recv_message(&mut ch2).await;
    assert_eq!(r2["type"], "resized");
    assert_eq!(r2["seq"], base_seq + 2);
    assert_eq!(r2["cols"], 90);

    // Drop channel 2 mid-replay before m3/while-gone leave, then resume again on channel 3.
    drop(ch2);
    assert!(linger.contains("fp-a", "a"));
    let mut ch3 = Adapter::with_linger(
        fake.clone(),
        3,
        "Client A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch3.request(request(serde_json::json!({
        "type": "attach", "id": 3, "session": "a", "cols": 90, "rows": 30,
        "control": "ifFree", "history": null, "resume": base_seq + 2
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch3).await,
        serde_json::json!({"type":"result","id":3,"result":{"resumed":true}})
    );
    let r3 = recv_message(&mut ch3).await;
    assert_eq!(r3["type"], "output");
    assert_eq!(r3["seq"], base_seq + 3);
    assert_eq!(
        serde_json::from_value::<TerminalBytes>(r3["data"].clone())
            .unwrap()
            .0,
        b"two"
    );
    let r4 = recv_message(&mut ch3).await;
    assert_eq!(r4["type"], "output");
    assert_eq!(r4["seq"], base_seq + 4);
    assert_eq!(
        serde_json::from_value::<TerminalBytes>(r4["data"].clone())
            .unwrap()
            .0,
        b"while-gone"
    );
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 1);
}

#[tokio::test(start_paused = true)]
async fn terminal_resume_falls_back_to_snapshot_past_256_kib_buffer_both_sent_and_while_lingering()
{
    // 1. Sent messages exceeding 256 KiB evict older seqs; an evicted seq falls back to snapshot.
    let fake = Arc::new(Fake::default());
    let queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
    let linger = LingerStore::new();
    let mut ch1 = Adapter::with_linger(
        fake.clone(),
        1,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "a", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch1).await["type"], "result");
    assert_eq!(recv_message(&mut ch1).await["type"], "snapshot");
    let base_seq = recv_message(&mut ch1).await["seq"].as_u64().unwrap();

    // Send 9 chunks of 32 KiB (> 256 KiB total), evicting base_seq + 1.
    for i in 0..9u64 {
        push_test_frame(
            &queue,
            TerminalFrame::Output {
                seq: i + 1,
                bytes: vec![b'a' + (i as u8); TERMINAL_CHUNK_SIZE].into(),
            },
        );
        let msg = recv_message(&mut ch1).await;
        assert_eq!(msg["type"], "output");
        assert_eq!(msg["seq"], base_seq + i + 1);
    }
    drop(ch1);

    let mut ch2 = Adapter::with_linger(
        fake.clone(),
        2,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch2.request(request(serde_json::json!({
        "type": "attach", "id": 2, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": base_seq
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":2,"result":null})
    );
    assert_eq!(recv_message(&mut ch2).await["type"], "snapshot");
    assert_eq!(recv_message(&mut ch2).await["type"], "resized");
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 2);
    drop(ch2);
    linger.drop_all();

    // 2. Output > 256 KiB arriving while lingering overflows and reaps without leaking memory.
    let fake = Arc::new(Fake::default());
    let queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
    let linger = LingerStore::new();
    let mut ch1 = Adapter::with_linger(
        fake.clone(),
        1,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "a", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch1).await["type"], "result");
    assert_eq!(recv_message(&mut ch1).await["type"], "snapshot");
    let base_seq = recv_message(&mut ch1).await["seq"].as_u64().unwrap();
    drop(ch1);
    assert!(linger.contains("fp-a", "a"));

    for i in 0..9u64 {
        push_test_frame(
            &queue,
            TerminalFrame::Output {
                seq: i + 1,
                bytes: vec![b'z'; TERMINAL_CHUNK_SIZE].into(),
            },
        );
    }
    while linger.len() > 0 {
        tokio::task::yield_now().await;
    }
    while fake.detached.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }

    let mut ch2 = Adapter::with_linger(
        fake.clone(),
        2,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch2.request(request(serde_json::json!({
        "type": "attach", "id": 2, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": base_seq
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":2,"result":null})
    );
    assert_eq!(recv_message(&mut ch2).await["type"], "snapshot");
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 2);
}

#[tokio::test(start_paused = true)]
async fn terminal_resume_expires_after_sixty_seconds_and_reaps_without_reconnect() {
    let fake = Arc::new(Fake::default());
    let queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
    let linger = LingerStore::new();

    let mut ch1 = Adapter::with_linger(
        fake.clone(),
        1,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "a", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch1).await["type"], "result");
    assert_eq!(recv_message(&mut ch1).await["type"], "snapshot");
    let base_seq = recv_message(&mut ch1).await["seq"].as_u64().unwrap();
    drop(ch1);

    assert_eq!(linger.len(), 1);
    tokio::time::advance(Duration::from_secs(59)).await;
    tokio::task::yield_now().await;
    assert_eq!(linger.len(), 1);
    assert!(fake.detached.lock().unwrap().is_empty());

    tokio::time::advance(Duration::from_secs(1)).await;
    while linger.len() > 0 {
        tokio::task::yield_now().await;
    }
    while fake.detached.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }

    let mut ch2 = Adapter::with_linger(
        fake.clone(),
        2,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch2.request(request(serde_json::json!({
        "type": "attach", "id": 2, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": base_seq
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":2,"result":null})
    );
    assert_eq!(recv_message(&mut ch2).await["type"], "snapshot");
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 2);
}

#[tokio::test(start_paused = true)]
async fn terminal_resume_enforces_device_key_isolation_and_route_switch_ordering() {
    let fake = Arc::new(Fake::default());
    let queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
    let linger = LingerStore::new();

    let mut ch1 = Adapter::with_linger(
        fake.clone(),
        1,
        "Device A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "a", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch1).await["type"], "result");
    assert_eq!(recv_message(&mut ch1).await["type"], "snapshot");
    let base_seq = recv_message(&mut ch1).await["seq"].as_u64().unwrap();

    // Drop old channel first -> now stream lingers for fp-a.
    drop(ch1);
    assert!(linger.contains("fp-a", "a"));

    // Different device key gets a snapshot and cannot steal fp-a's lingering stream.
    let mut other = Adapter::with_linger(
        fake.clone(),
        4,
        "Device B".into(),
        linger.clone(),
        "fp-b".into(),
        linger.token("fp-b"),
    )
    .unwrap();
    other
        .request(request(serde_json::json!({
            "type": "attach", "id": 4, "session": "a", "cols": 80, "rows": 24,
            "control": "ifFree", "history": null, "resume": base_seq
        })))
        .await
        .unwrap();
    assert_eq!(
        recv_message(&mut other).await,
        serde_json::json!({"type":"result","id":4,"result":null})
    );
    assert_eq!(recv_message(&mut other).await["type"], "snapshot");
    assert_eq!(recv_message(&mut other).await["type"], "resized");
    assert!(linger.contains("fp-a", "a"));

    // Same device key then attaches with resume and continues from the lingering stream.
    let mut resumed = Adapter::with_linger(
        fake.clone(),
        5,
        "Device A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    resumed
        .request(request(serde_json::json!({
            "type": "attach", "id": 5, "session": "a", "cols": 80, "rows": 24,
            "control": "ifFree", "history": null, "resume": base_seq
        })))
        .await
        .unwrap();
    assert_eq!(
        recv_message(&mut resumed).await,
        serde_json::json!({"type":"result","id":5,"result":{"resumed":true}})
    );
}

#[tokio::test(start_paused = true)]
async fn terminal_resume_overlapping_routes_both_close_orders_never_mix_histories() {
    // Close order 1: A stays open, B attaches early (gets snapshot), B drops while A is open,
    // C attaches while A is open (must not take B's history), then A drops late (superseded by B,
    // must not park over B), and D conservatively gets a fresh snapshot.
    let fake = Arc::new(Fake::default());
    let q_a = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(q_a.clone())));
    *fake.bytes.lock().unwrap() = b"snap-a".to_vec();
    let linger = LingerStore::new();

    let mut ch_a = Adapter::with_linger(
        fake.clone(),
        1,
        "Device A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch_a.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "a", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch_a).await["type"], "result");
    assert_eq!(recv_message(&mut ch_a).await["type"], "snapshot");
    assert_eq!(recv_message(&mut ch_a).await["type"], "resized");
    push_test_frame(
        &q_a,
        TerminalFrame::Output {
            seq: 1,
            bytes: b"from-a-live".to_vec().into(),
        },
    );
    let out_a = recv_message(&mut ch_a).await;
    assert_eq!(out_a["type"], "output");
    let seq_a = out_a["seq"].as_u64().unwrap();

    // B attaches early while A is still open -> gets fresh snapshot B.
    let q_b = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(q_b.clone())));
    *fake.bytes.lock().unwrap() = b"snap-b".to_vec();
    let mut ch_b = Adapter::with_linger(
        fake.clone(),
        2,
        "Device A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch_b.request(request(serde_json::json!({
        "type": "attach", "id": 2, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": seq_a
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch_b).await,
        serde_json::json!({"type":"result","id":2,"result":null})
    );
    assert_eq!(recv_message(&mut ch_b).await["type"], "snapshot");
    let seq_b = recv_message(&mut ch_b).await["seq"].as_u64().unwrap();
    push_test_frame(
        &q_b,
        TerminalFrame::Output {
            seq: 1,
            bytes: b"from-b-wrong".to_vec().into(),
        },
    );
    let _ = recv_message(&mut ch_b).await;

    // B drops while A is still open: ownership is ambiguous, so B must NOT park.
    drop(ch_b);
    assert!(!linger.contains("fp-a", "a"));

    // C reconnects with A's seq while A is still open -> gets fresh snapshot, never B's history.
    *fake.bytes.lock().unwrap() = b"snap-c".to_vec();
    let mut ch_c = Adapter::with_linger(
        fake.clone(),
        3,
        "Device A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch_c.request(request(serde_json::json!({
        "type": "attach", "id": 3, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": seq_b
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch_c).await,
        serde_json::json!({"type":"result","id":3,"result":null})
    );
    let snap_c = recv_message(&mut ch_c).await;
    assert_eq!(snap_c["type"], "snapshot");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(snap_c["data"].as_str().unwrap())
            .unwrap(),
        b"snap-c"
    );
    assert_eq!(recv_message(&mut ch_c).await["type"], "resized");
    ch_c.request(request(
        serde_json::json!({"type":"detach","id":4,"session":"a"}),
    ))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch_c).await["type"], "result");
    drop(ch_c);

    // Late close of A (superseded by B and C) must NOT park A's stale history.
    push_test_frame(
        &q_a,
        TerminalFrame::Output {
            seq: 2,
            bytes: b"from-a-stale".to_vec().into(),
        },
    );
    drop(ch_a);
    assert!(!linger.contains("fp-a", "a"));

    *fake.bytes.lock().unwrap() = b"snap-d".to_vec();
    let mut ch_d = Adapter::with_linger(
        fake.clone(),
        4,
        "Device A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch_d.request(request(serde_json::json!({
        "type": "attach", "id": 5, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": seq_a
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch_d).await,
        serde_json::json!({"type":"result","id":5,"result":null})
    );
    let snap_d = recv_message(&mut ch_d).await;
    assert_eq!(snap_d["type"], "snapshot");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(snap_d["data"].as_str().unwrap())
            .unwrap(),
        b"snap-d"
    );
    drop(ch_d);

    // Close order 2: A attaches, B attaches early while A is open (gets snapshot), A drops FIRST
    // (superseded -> must not park), then B drops SECOND (sole remaining latest owner -> parks B's
    // history), and C resumes B's distinguishable output (not A's).
    let fake = Arc::new(Fake::default());
    let q_a = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(q_a.clone())));
    *fake.bytes.lock().unwrap() = b"snap-a2".to_vec();
    let linger = LingerStore::new();

    let mut ch_a = Adapter::with_linger(
        fake.clone(),
        10,
        "Device A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch_a.request(request(serde_json::json!({
        "type": "attach", "id": 10, "session": "a", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch_a).await["type"], "result");
    assert_eq!(recv_message(&mut ch_a).await["type"], "snapshot");
    let seq_a2 = recv_message(&mut ch_a).await["seq"].as_u64().unwrap();

    let q_b = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(q_b.clone())));
    *fake.bytes.lock().unwrap() = b"snap-b2".to_vec();
    let mut ch_b = Adapter::with_linger(
        fake.clone(),
        11,
        "Device A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch_b.request(request(serde_json::json!({
        "type": "attach", "id": 11, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": seq_a2
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch_b).await,
        serde_json::json!({"type":"result","id":11,"result":null})
    );
    assert_eq!(recv_message(&mut ch_b).await["type"], "snapshot");
    let seq_b2 = recv_message(&mut ch_b).await["seq"].as_u64().unwrap();

    // A drops first -> superseded by B, must not park.
    push_test_frame(
        &q_a,
        TerminalFrame::Output {
            seq: 1,
            bytes: b"from-a2-never".to_vec().into(),
        },
    );
    drop(ch_a);
    assert!(!linger.contains("fp-a", "a"));

    // B drops second -> now sole owner, parks cleanly.
    drop(ch_b);
    assert!(linger.contains("fp-a", "a"));
    push_test_frame(
        &q_b,
        TerminalFrame::Output {
            seq: 1,
            bytes: b"from-b2-only".to_vec().into(),
        },
    );

    let mut ch_c = Adapter::with_linger(
        fake.clone(),
        12,
        "Device A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch_c.request(request(serde_json::json!({
        "type": "attach", "id": 12, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": seq_b2
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch_c).await,
        serde_json::json!({"type":"result","id":12,"result":{"resumed":true}})
    );
    let out = recv_message(&mut ch_c).await;
    assert_eq!(out["type"], "output");
    assert_eq!(out["seq"], seq_b2 + 1);
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(out["data"].as_str().unwrap())
            .unwrap(),
        b"from-b2-only"
    );
}

#[tokio::test(start_paused = true)]
async fn terminal_resume_rejects_and_reaps_ended_subscription_when_session_restarts() {
    let fake = Arc::new(Fake::default());
    let q_old = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(q_old.clone())));
    *fake.bytes.lock().unwrap() = b"old-process".to_vec();
    let linger = LingerStore::new();

    let mut ch1 = Adapter::with_linger(
        fake.clone(),
        1,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "a", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch1).await["type"], "result");
    assert_eq!(recv_message(&mut ch1).await["type"], "snapshot");
    let base_seq = recv_message(&mut ch1).await["seq"].as_u64().unwrap();

    drop(ch1);
    assert!(linger.contains("fp-a", "a"));

    // Simulate host stopping the old session (closing its terminal subscription) and restarting
    // a fresh process under the same session ID within the 60s linger window.
    {
        let mut state = q_old.state.lock().unwrap();
        state.1 = true;
        q_old.ready.notify_one();
    }
    while linger.len() > 0 {
        std::thread::yield_now();
        tokio::task::yield_now().await;
    }
    assert!(!linger.contains("fp-a", "a"));

    let q_new = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(q_new.clone())));
    *fake.bytes.lock().unwrap() = b"restarted-process".to_vec();

    let mut ch2 = Adapter::with_linger(
        fake.clone(),
        2,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch2.request(request(serde_json::json!({
        "type": "attach", "id": 2, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": base_seq
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":2,"result":null})
    );
    let snap = recv_message(&mut ch2).await;
    assert_eq!(snap["type"], "snapshot");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(snap["data"].as_str().unwrap())
            .unwrap(),
        b"restarted-process"
    );
    assert_eq!(recv_message(&mut ch2).await["type"], "resized");

    // Also cover a stream that already ended right before channel drop (enter_linger must reject).
    {
        let mut state = q_new.state.lock().unwrap();
        state.1 = true;
        q_new.ready.notify_one();
    }
    while !ch2.streams[0].queue.lock().unwrap().ended {
        std::thread::yield_now();
        tokio::task::yield_now().await;
    }
    drop(ch2);
    assert!(!linger.contains("fp-a", "a"));

    // Also cover the race where the session restarted and SessionManager already removed the old
    // subscriber while the old reader thread still has ended=false: reattach_channel returns
    // Ok(false) and the host falls back to a fresh snapshot without returning resumed or Closed.
    let q_stale = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(q_stale.clone())));
    *fake.bytes.lock().unwrap() = b"before-restart".to_vec();
    let mut ch3 = Adapter::with_linger(
        fake.clone(),
        3,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch3.request(request(serde_json::json!({
        "type": "attach", "id": 3, "session": "a", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch3).await["type"], "result");
    assert_eq!(recv_message(&mut ch3).await["type"], "snapshot");
    let seq_before_restart = recv_message(&mut ch3).await["seq"].as_u64().unwrap();
    drop(ch3);
    assert!(linger.contains("fp-a", "a"));

    // Do NOT close q_stale (ended stays false); simulate the stale subscriber ID check failing.
    fake.reject_reattach.store(true, Ordering::Relaxed);
    let q_live = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(q_live.clone())));
    *fake.bytes.lock().unwrap() = b"after-restart-race".to_vec();

    let mut ch4 = Adapter::with_linger(
        fake.clone(),
        4,
        "Client".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    ch4.request(request(serde_json::json!({
        "type": "attach", "id": 4, "session": "a", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": seq_before_restart
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch4).await,
        serde_json::json!({"type":"result","id":4,"result":null})
    );
    let snap = recv_message(&mut ch4).await;
    assert_eq!(snap["type"], "snapshot");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(snap["data"].as_str().unwrap())
            .unwrap(),
        b"after-restart-race"
    );
    assert_eq!(recv_message(&mut ch4).await["type"], "resized");
    push_test_frame(
        &q_live,
        TerminalFrame::Output {
            seq: 1,
            bytes: b"live-after-race".to_vec().into(),
        },
    );
    let live_out = recv_message(&mut ch4).await;
    assert_eq!(live_out["type"], "output");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(live_out["data"].as_str().unwrap())
            .unwrap(),
        b"live-after-race"
    );
    drop(ch4);
}

#[tokio::test]
async fn terminal_resume_with_real_session_manager_releases_control_at_once_and_reclaims_if_free() {
    struct LiveCore {
        app: Arc<crate::AppCore>,
    }
    impl Core for LiveCore {
        fn overview(&self) -> core::Result<Overview> {
            Err(Failure(ErrorCode::Failed, "unused", None))
        }
        fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
            Ok(BTreeMap::new())
        }
        fn subscribe(&self) -> core::Result<broadcast::Receiver<AppEvent>> {
            Ok(self.app.events.subscribe())
        }
        fn attach(
            self: Arc<Self>,
            session: &str,
            history: usize,
            channel: u64,
        ) -> core::Result<core::Attachment> {
            let (terminal, source) = self
                .app
                .sessions
                .attach_companion_terminal(session, history)
                .map_err(core::failed)?;
            self.app
                .sessions
                .browser_attached(session, terminal.subscriber_id, channel, &self.app.db)
                .map_err(core::failed)?;
            let session = session.to_owned();
            let app = self.app.clone();
            Ok(core::Attachment {
                terminal,
                resync: Arc::new(move |channel| {
                    let attachment = source.attach().map_err(core::failed)?;
                    app.sessions
                        .browser_attached(&session, attachment.subscriber_id, channel, &app.db)
                        .map_err(core::failed)?;
                    Ok(attachment)
                }),
            })
        }
        fn resize(
            &self,
            session: &str,
            channel: u64,
            name: &str,
            size: (u16, u16),
            cell_size: (u16, u16),
            control: Control,
        ) -> core::Result<()> {
            self.app
                .sessions
                .browser_resize(
                    session,
                    channel,
                    name,
                    size.0,
                    size.1,
                    cell_size.0,
                    cell_size.1,
                    matches!(control, Control::Take),
                    matches!(control, Control::Viewport),
                    &self.app.db,
                )
                .map_err(core::failed)
        }
        fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> core::Result<()> {
            self.app
                .sessions
                .browser_input(session, channel, bytes)
                .map_err(core::failed)
        }
        fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
            self.app.sessions.detach_terminal(session, subscriber);
            let _ = self.app.sessions.browser_detached(
                session,
                subscriber,
                channel,
                release,
                &self.app.db,
            );
        }
        fn reattach_channel(
            &self,
            session: &str,
            subscriber: u64,
            channel: u64,
        ) -> core::Result<bool> {
            self.app
                .sessions
                .browser_reattach_subscriber(session, subscriber, channel, &self.app.db)
                .map_err(core::failed)
        }
        fn controller_cutoff_seq(&self, session: &str) -> Option<u64> {
            self.app.sessions.browser_controller_cutoff_seq(session)
        }
        fn closed_reason(&self, _: &str) -> ClosedReason {
            ClosedReason::Unknown
        }
        fn release_channel(&self, channel: u64) {
            self.app.sessions.release_browser_channel(channel);
        }
    }

    let root = tempfile::tempdir().unwrap();
    let app = Arc::new(crate::test_support::test_core_in(root.path().to_owned()));
    let events: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(app.session_events());
    app.sessions
        .prepare_unlisted_terminal("s1", (80, 24), &app.db, &events)
        .unwrap();
    let input_rx = app.sessions.record_terminal_input("s1");
    let backend = Arc::new(LiveCore { app: app.clone() });
    let linger = LingerStore::new();

    // Channel 1 takes control and receives initial snapshot.
    let mut ch1 = Adapter::with_linger(
        backend.clone(),
        1,
        "Laptop".into(),
        linger.clone(),
        "fp-laptop".into(),
        linger.token("fp-laptop"),
    )
    .unwrap();
    ch1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "s1", "cols": 80, "rows": 24,
        "control": "take", "history": 10
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch1).await["type"], "result");
    assert_eq!(recv_message(&mut ch1).await["type"], "snapshot");
    let initial = recv_message(&mut ch1).await;
    assert_eq!(initial["type"], "resized");
    assert_eq!(initial["controller"]["kind"], "you");
    let last_seq = initial["seq"].as_u64().unwrap();

    // Channel 1 drops: control must be released at once while the stream lingers.
    drop(ch1);
    assert!(linger.contains("fp-laptop", "s1"));
    tokio::time::timeout(Duration::from_secs(5), async {
        while app.sessions.browser_controller("s1", 1) != Controller::None {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("channel drop must release terminal control immediately");

    // Channel 2 resumes with ifFree: reclaims control without flashing transient None.
    let mut ch2 = Adapter::with_linger(
        backend.clone(),
        2,
        "Laptop".into(),
        linger.clone(),
        "fp-laptop".into(),
        linger.token("fp-laptop"),
    )
    .unwrap();
    ch2.request(request(serde_json::json!({
        "type": "attach", "id": 2, "session": "s1", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": last_seq
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":2,"result":{"resumed":true}})
    );
    let reclaimed = recv_message(&mut ch2).await;
    assert_eq!(reclaimed["type"], "resized");
    assert_eq!(reclaimed["seq"], last_seq + 1);
    assert_eq!(reclaimed["controller"]["kind"], "you");
    assert_eq!(app.sessions.browser_controller("s1", 2), Controller::You);

    // Input works on channel 2, and explicit Detach releases control back to None.
    ch2.request(request(serde_json::json!({
        "type": "input", "id": 3, "session": "s1", "data": "aGk="
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":3,"result":null})
    );
    assert_eq!(
        input_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        b"hi"
    );

    // Triggering a resync on a resumed stream rebinds the new subscriber to channel 2 (not old channel 1).
    let prev_seq = reclaimed["seq"].as_u64().unwrap();
    {
        let mut q = ch2.streams[0].queue.lock().unwrap();
        q.subscription_lost = true;
    }
    ch2.ready.notify_one();
    let resync_snap = recv_message(&mut ch2).await;
    assert_eq!(resync_snap["type"], "snapshot");
    assert!(resync_snap["seq"].as_u64().unwrap() > prev_seq);
    let resync_resized = recv_message(&mut ch2).await;
    assert_eq!(resync_resized["type"], "resized");
    assert_eq!(resync_resized["controller"]["kind"], "you");

    // Explicit detach on channel 2 releases control cleanly back to None.
    ch2.request(request(
        serde_json::json!({"type": "detach", "id": 4, "session": "s1"}),
    ))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":4,"result":null})
    );
    assert_eq!(app.sessions.browser_controller("s1", 2), Controller::None);
    assert!(!linger.contains("fp-laptop", "s1"));

    // Re-attach on channel 2, drop channel 2, let host desktop take back control, then resume on
    // channel 3 even with control="take": host must enforce ifFree and never steal desktop control.
    ch2.request(request(serde_json::json!({
        "type": "attach", "id": 5, "session": "s1", "cols": 80, "rows": 24,
        "control": "take", "history": 10
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch2).await["type"], "result");
    assert_eq!(recv_message(&mut ch2).await["type"], "snapshot");
    let reattached = recv_message(&mut ch2).await;
    assert_eq!(reattached["type"], "resized");
    let seq_before_desktop = reattached["seq"].as_u64().unwrap();
    drop(ch2);
    tokio::time::timeout(Duration::from_secs(5), async {
        while app.sessions.browser_controller("s1", 2) != Controller::None {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    app.sessions
        .take_back_terminal("s1", 100, 30, 0, 0, &app.db)
        .unwrap();
    let mut ch3 = Adapter::with_linger(
        backend.clone(),
        3,
        "Laptop".into(),
        linger.clone(),
        "fp-laptop".into(),
        linger.token("fp-laptop"),
    )
    .unwrap();
    ch3.request(request(serde_json::json!({
        "type": "attach", "id": 6, "session": "s1", "cols": 80, "rows": 24,
        "control": "take", "history": null, "resume": seq_before_desktop
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch3).await,
        serde_json::json!({"type":"result","id":6,"result":{"resumed":true}})
    );
    let desktop = recv_message(&mut ch3).await;
    assert_eq!(desktop["type"], "resized");
    assert_eq!(desktop["seq"], seq_before_desktop + 1);
    assert_eq!(desktop["cols"], 100);
    assert_eq!(desktop["rows"], 30);
    assert_eq!(desktop["controller"]["kind"], "desktop");
    assert_eq!(
        app.sessions.browser_controller("s1", 3),
        Controller::Desktop
    );

    // Input from channel 3 is rejected while desktop owns control.
    ch3.request(request(serde_json::json!({
        "type": "input", "id": 7, "session": "s1", "data": "aGk="
    })))
    .await
    .unwrap();
    let err = recv_message(&mut ch3).await;
    assert_eq!(err["type"], "error");
    assert_eq!(err["id"], 7);
    assert_eq!(
        app.sessions.browser_controller("s1", 3),
        Controller::Desktop
    );

    // Verify real SessionManager::browser_reattach_subscriber rejects a stale subscriber ID
    // (as happens when a session restarts under the same ID before the old reader sees closure)
    // and triggers snapshot fallback instead of resuming the stale subscription.
    let live_sub = ch3.streams[0].subscriber;
    assert!(app
        .sessions
        .browser_reattach_subscriber("s1", live_sub, 3, &app.db)
        .unwrap());
    assert!(!app
        .sessions
        .browser_reattach_subscriber("s1", live_sub + 999, 4, &app.db)
        .unwrap());
    let seq_before_stale = desktop["seq"].as_u64().unwrap();
    // Mutate the lingering stream's subscriber to a stale ID before dropping ch3 so ended stays
    // false while SessionManager no longer knows that subscriber.
    ch3.streams[0].subscriber = live_sub + 999;
    drop(ch3);
    assert!(linger.contains("fp-laptop", "s1"));
    let mut ch4 = Adapter::with_linger(
        backend.clone(),
        4,
        "Laptop".into(),
        linger.clone(),
        "fp-laptop".into(),
        linger.token("fp-laptop"),
    )
    .unwrap();
    ch4.request(request(serde_json::json!({
        "type": "attach", "id": 8, "session": "s1", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": seq_before_stale
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch4).await,
        serde_json::json!({"type":"result","id":8,"result":null})
    );
    assert_eq!(recv_message(&mut ch4).await["type"], "snapshot");
    let fallback_resized = recv_message(&mut ch4).await;
    assert_eq!(fallback_resized["type"], "resized");
    assert_eq!(fallback_resized["controller"]["kind"], "desktop");
    app.sessions.detach_terminal("s1", live_sub);
}

#[tokio::test(start_paused = true)]
async fn terminal_metadata_changed_schedules_overview_push_without_dirtying_status() {
    let fake = Arc::new(Fake::default());
    let attached_id = {
        let mut overview = fake.overview.lock().unwrap();
        let id = overview.sessions.keys().next().unwrap().clone();
        let mut bg = overview.sessions[&id].clone();
        bg.kind = SessionKind::Shell;
        bg.title = "zsh".into();
        overview.sessions.insert("s-bg".into(), bg);
        let attached = overview.sessions.get_mut(&id).unwrap();
        attached.kind = SessionKind::Shell;
        attached.title = "zsh".into();
        id
    };
    let mut adapter = Adapter::new(fake.clone(), 1, String::new()).unwrap();
    adapter.initialize().await.unwrap();
    while adapter.next(true).await.unwrap().is_some() {}

    // Attach stream to `attached_id` and wait until its stream is active.
    adapter
        .request(request(serde_json::json!({
            "type": "attach",
            "id": 1,
            "session": attached_id,
            "cols": 80,
            "rows": 24,
            "control": "ifFree",
            "history": null
        })))
        .await
        .unwrap();
    assert_eq!(
        recv_message(&mut adapter).await,
        serde_json::json!({"type": "result", "id": 1, "result": null})
    );
    assert!(
        adapter.streams.iter().any(|s| s.session == attached_id),
        "attached stream must be registered"
    );
    adapter.drain_events().unwrap();
    adapter.overview_due = None;
    adapter.status_dirty = false;

    // Metadata updates keep the normal 250 ms overview schedule even when a stream is attached
    // (multiple remote windows share one connection/follow while only one may stream the pane),
    // without dirtying agent status snapshots.
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut(&attached_id)
        .unwrap()
        .title = "newsboat".into();
    fake.events.emit(
        "terminal/metadata-changed",
        &serde_json::json!({ "session_id": attached_id }),
    );
    adapter.drain_events().unwrap();
    assert!(
        adapter.overview_due.is_some(),
        "attached stream metadata tick must still schedule debounced overview push for sibling windows"
    );
    assert!(
        !adapter.status_dirty,
        "terminal/metadata-changed must not dirty agent status"
    );

    adapter.overview_due = None;
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut("s-bg")
        .unwrap()
        .title = "htop".into();
    fake.events.emit(
        "terminal/metadata-changed",
        &serde_json::json!({ "session_id": "s-bg" }),
    );
    adapter.drain_events().unwrap();
    assert!(
        adapter.overview_due.is_some(),
        "unattached shell metadata tick must schedule overview push"
    );
    assert!(!adapter.status_dirty);
}

#[tokio::test(start_paused = true)]
async fn two_channels_share_mission_log_cache_across_title_rebuilds_and_drop_archived_mission() {
    let temp = tempfile::tempdir().unwrap();
    let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
    let now = chrono::Utc::now();
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-coder", "coder", "codex", "codex");
        crate::repo::crew::insert(
            &conn,
            &crate::repo::crew::CrewRow {
                id: "crew".into(),
                name: "Crew".into(),
                system_prompt_addendum: None,
                created_at: now,
                updated_at: now,
            },
        )
        .unwrap();
        crate::test_support::insert_test_slot(&conn, "slot", "crew", "r-coder", "coder", 0, true);
        for (mission_id, session_id) in [("m-keep", "s-keep"), ("m-archive", "s-archive")] {
            crate::repo::mission::insert(
                &conn,
                &crate::repo::mission::MissionRow {
                    id: mission_id.into(),
                    crew_id: Some("crew".into()),
                    project_id: None,
                    title: format!("Title {mission_id}"),
                    status: crate::model::MissionStatus::Running,
                    goal_override: None,
                    cwd: None,
                    started_at: now,
                    stopped_at: None,
                    pinned_at: None,
                    archived_at: None,
                    linked_session_id: None,
                    report_to_chat: true,
                },
            )
            .unwrap();
            let mut agent = crate::repo::session::SessionRowDb::new_running(session_id.into());
            agent.mission_id = Some(mission_id.into());
            agent.slot_id = Some("slot".into());
            agent.role_id = Some("r-coder".into());
            agent.agent_runtime = Some("codex".into());
            crate::repo::session::insert(&conn, &agent).unwrap();
            crate::repo::node::ensure_mission_node(&conn, mission_id, None).unwrap();
        }
        let mut shell = crate::repo::session::SessionRowDb::new_running("shell-live".into());
        shell.agent_runtime = Some("shell".into());
        shell.agent_command = Some("/bin/zsh".into());
        shell.launch_definition =
            Some(crate::test_support::session_definition("shell", "/bin/zsh"));
        crate::repo::session::insert(&conn, &shell).unwrap();
        crate::repo::node::create_tab(
            &conn,
            None,
            "",
            0,
            &serde_json::json!({"preset": "single", "slots": ["shell-live"], "sizes": {}})
                .to_string(),
        )
        .unwrap();
    }
    let events: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("shell-live", (80, 24), &core.db, &events)
        .unwrap();

    let keep_dir = runner_core::event_log::mission_dir(temp.path(), Some("crew"), "m-keep");
    let archive_dir = runner_core::event_log::mission_dir(temp.path(), Some("crew"), "m-archive");
    for (dir, id) in [(&keep_dir, "m-keep"), (&archive_dir, "m-archive")] {
        let log = runner_core::event_log::EventLog::open(dir).unwrap();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew"),
            id,
            "system",
            "mission_start",
            serde_json::json!({"title": format!("Title {id}")}),
        ))
        .unwrap();
    }

    let backend = Arc::new(super::core::DaemonCore::new(Arc::downgrade(&core)));
    let mut ch1 = Adapter::new(backend.clone(), 1, String::new()).unwrap();
    let mut ch2 = Adapter::new(backend.clone(), 2, String::new()).unwrap();
    ch1.initialize().await.unwrap();
    ch2.initialize().await.unwrap();
    while ch1.next(true).await.unwrap().is_some() {}
    while ch2.next(true).await.unwrap().is_some() {}

    // Build overviews on both channels at once through spawn_blocking.
    ch1.request(request(serde_json::json!({"type": "overview", "id": 1})))
        .await
        .unwrap();
    ch2.request(request(serde_json::json!({"type": "overview", "id": 2})))
        .await
        .unwrap();
    let (msg1, msg2) = tokio::join!(recv_message(&mut ch1), recv_message(&mut ch2));
    assert_eq!(msg1["type"], "result");
    assert_eq!(msg2["type"], "result");
    let ov1: Overview = serde_json::from_value(msg1["result"].clone()).unwrap();
    let ov2: Overview = serde_json::from_value(msg2["result"].clone()).unwrap();
    assert_eq!(ov1.missions.len(), 2);
    assert_eq!(ov2.missions.len(), 2);
    assert_eq!(
        serde_json::to_value(&ov1).unwrap(),
        serde_json::to_value(&ov2).unwrap()
    );
    assert!(backend.mission_logs().contains("m-keep"));
    assert!(backend.mission_logs().contains("m-archive"));

    // Emit terminal/metadata-changed via live OSC 2 title and rebuild on both channels with zero log opens.
    let (_guard, mut keep_opens) = crate::ops::mission::LogOpenStageProbeGuard::install(keep_dir);
    let shell_model = core.sessions.terminal_model("shell-live").unwrap();
    shell_model.feed_output(1, b"\x1b]2;newsboat\x1b\\");
    shell_model.flush_events();
    ch1.drain_events().unwrap();
    ch2.drain_events().unwrap();
    assert!(ch1.overview_due.is_some());
    assert!(ch2.overview_due.is_some());
    tokio::time::advance(Duration::from_millis(260)).await;
    let (push1, push2) = tokio::join!(recv_message(&mut ch1), recv_message(&mut ch2));
    assert_eq!(push1["type"], "overview");
    assert_eq!(push2["type"], "overview");
    assert_eq!(push1["sessions"]["shell-live"]["title"], "newsboat");
    assert_eq!(push2["sessions"]["shell-live"]["title"], "newsboat");
    assert!(
        keep_opens.try_recv().is_err(),
        "both channels' metadata-changed rebuilds must reuse the shared mission log cache"
    );

    // Archive m-archive (sets archived_at and removes its sidebar node) -> rebuild drops its entry.
    {
        let conn = core.db.get().unwrap();
        crate::repo::node::delete_mission_node(&conn, "m-archive").unwrap();
        conn.execute(
            "UPDATE missions SET archived_at = ?1 WHERE id = 'm-archive'",
            rusqlite::params![now.to_rfc3339()],
        )
        .unwrap();
    }
    ch1.request(request(serde_json::json!({"type": "overview", "id": 3})))
        .await
        .unwrap();
    let after_archive = recv_message(&mut ch1).await;
    let ov_after: Overview = serde_json::from_value(after_archive["result"].clone()).unwrap();
    assert_eq!(ov_after.missions.len(), 1);
    assert_eq!(ov_after.missions[0].id, "m-keep");
    assert!(
        !backend.mission_logs().contains("m-archive"),
        "archived mission must be dropped from mission log cache"
    );
    assert!(backend.mission_logs().contains("m-keep"));
    assert!(
        keep_opens.try_recv().is_err(),
        "archiving another mission must not reopen m-keep's log"
    );

    // Direct read of an archived mission must not repopulate the cache.
    let _ = crate::ops::mission::feed::mission_status_cached(
        &core,
        "m-archive",
        backend.mission_logs(),
    )
    .unwrap();
    assert!(!backend.mission_logs().contains("m-archive"));
}

#[tokio::test]
async fn stalled_survivor_bounds_worktree_preview_and_list_without_blocking_subsequent_actions() {
    use runner_core::companion::{
        WorktreeArchivePreviewResult, WorktreeArchiveSessionTarget, WorktreeListResult,
    };

    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = temp.path().join("repo");
    let stalled_preview_dir = temp.path().join("stalled-preview");
    let stalled_list_dir = temp.path().join("stalled-list");
    let healthy_dir = temp.path().join("healthy-dir");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&stalled_preview_dir).unwrap();
    std::fs::create_dir_all(&stalled_list_dir).unwrap();
    std::fs::create_dir_all(healthy_dir.join("inside-healthy")).unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "Runner Test"]);
    git(&["config", "user.email", "test@runner.local"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "initial"]);

    let wt_clean = repo.join(".worktrees/feat-clean");
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "feat/clean",
        &wt_clean.to_string_lossy(),
    ]);

    let core = Arc::new(crate::test_support::test_core_in(data_dir));
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-wt", "coder", "codex", "codex");
        let now = chrono::Utc::now();
        crate::repo::crew::insert(
            &conn,
            &crate::repo::crew::CrewRow {
                id: "c-wt".into(),
                name: "Team".into(),
                system_prompt_addendum: None,
                created_at: now,
                updated_at: now,
            },
        )
        .unwrap();
        crate::test_support::insert_test_slot(&conn, "sl-wt", "c-wt", "r-wt", "coder", 0, true);

        let mut target = crate::test_support::test_session_row(
            "chat-arch",
            crate::model::SessionStatus::Stopped,
        );
        target.role_id = Some("r-wt".into());
        target.cwd = Some(wt_clean.to_string_lossy().into_owned());
        crate::test_support::insert_session_row(&conn, &target).unwrap();

        conn.execute(
            "INSERT INTO missions(id,crew_id,title,status,cwd,linked_session_id,started_at)
             VALUES ('m-linked','c-wt','Linked M','running',?1,'chat-arch','2026-11-17T00:00:00Z')",
            [wt_clean.to_string_lossy().as_ref()],
        )
        .unwrap();

        let mut stalled_preview = crate::test_support::test_session_row(
            "chat-stalled-preview",
            crate::model::SessionStatus::Stopped,
        );
        stalled_preview.role_id = Some("r-wt".into());
        stalled_preview.cwd = Some(stalled_preview_dir.to_string_lossy().into_owned());
        crate::test_support::insert_session_row(&conn, &stalled_preview).unwrap();

        let mut stalled_list = crate::test_support::test_session_row(
            "chat-stalled-list",
            crate::model::SessionStatus::Running,
        );
        stalled_list.role_id = Some("r-wt".into());
        stalled_list.cwd = Some(stalled_list_dir.to_string_lossy().into_owned());
        crate::test_support::insert_session_row(&conn, &stalled_list).unwrap();
    }

    let backend = Arc::new(super::core::DaemonCore::new(Arc::downgrade(&core)));
    let mut adapter = Adapter::new(backend, 1514, String::new()).unwrap();

    // 1. Hold an unrelated surviving session's cwd and queue `worktreeArchivePreview` (#1)
    //    followed immediately by `archive` (#2): preview must return promptly at the lookup
    //    deadline failing closed (empty candidates, linkedMissions intact), and archive alone
    //    must proceed in FIFO order right after. Keep the full lookup deadline for real Git
    //    commands (so Windows CI cannot race them), shortening only the held survivor probe.
    let pl_shrink_preview = core.files.path_lookup.clone();
    core.files.path_lookup.add_hook(&wt_clean, move || {
        pl_shrink_preview.set_timeout(Duration::from_millis(250));
    });
    let (entered_preview, release_preview) = {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let pl_restore = core.files.path_lookup.clone();
        core.files
            .path_lookup
            .add_hook(&stalled_preview_dir, move || {
                pl_restore.set_timeout(crate::files::path_lookup::PATH_LOOKUP_DEADLINE);
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            });
        (entered_rx, release_tx)
    };
    adapter
        .request(ClientMessage::Action(Box::new(
            ActionRequest::WorktreeArchivePreview {
                id: 1,
                sessions: vec![WorktreeArchiveSessionTarget {
                    id: "chat-arch".into(),
                    with_missions: true,
                }],
                missions: vec![],
            },
        )))
        .await
        .unwrap();
    adapter
        .request(ClientMessage::Action(Box::new(ActionRequest::Archive {
            id: 2,
            target: ActionTarget {
                kind: ActionKind::Session,
                id: "chat-arch".into(),
            },
            with_missions: true,
        })))
        .await
        .unwrap();

    let reply1 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("worktreeArchivePreview must finish at lookup deadline despite stalled survivor");
    assert_eq!(reply1["type"], "result", "{reply1:?}");
    assert_eq!(reply1["id"], 1);
    let preview: WorktreeArchivePreviewResult =
        serde_json::from_value(reply1["result"].clone()).unwrap();
    assert_eq!(preview.linked_missions, vec!["m-linked"]);
    assert!(
        preview.candidates.is_empty(),
        "stalled survivor occupancy must fail closed with no removal candidates: {preview:?}"
    );
    entered_preview
        .recv_timeout(Duration::from_secs(5))
        .expect("stalled survivor path must have been probed via path_lookup");

    let reply2 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("subsequent archive action must not be blocked by stalled preview survivor");
    assert_eq!(reply2["type"], "result", "{reply2:?}");
    assert_eq!(reply2["id"], 2);
    assert_eq!(
        reply2["result"]["archivedMissions"],
        serde_json::json!(["m-linked"])
    );

    // 2. Hold an unrelated running session's cwd and queue `worktreeList` (#3) followed by
    //    `folders` (#4): list must return promptly without holding a DB lock or hanging, and
    //    `folders` must run immediately afterward in FIFO order.
    let pl_shrink_list = core.files.path_lookup.clone();
    core.files.path_lookup.add_hook(&repo, move || {
        pl_shrink_list.set_timeout(Duration::from_millis(250));
    });
    let (entered_list, release_list) = {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let pl_restore = core.files.path_lookup.clone();
        core.files.path_lookup.add_hook(&stalled_list_dir, move || {
            pl_restore.set_timeout(crate::files::path_lookup::PATH_LOOKUP_DEADLINE);
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        (entered_rx, release_tx)
    };
    adapter
        .request(ClientMessage::Action(Box::new(
            ActionRequest::WorktreeList {
                id: 3,
                cwd: repo.to_string_lossy().into_owned(),
            },
        )))
        .await
        .unwrap();
    adapter
        .request(ClientMessage::Action(Box::new(ActionRequest::Folders {
            id: 4,
            path: Some(healthy_dir.to_string_lossy().into_owned()),
        })))
        .await
        .unwrap();

    let reply3 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("worktreeList must finish at lookup deadline despite stalled running session");
    assert_eq!(reply3["type"], "result", "{reply3:?}");
    assert_eq!(reply3["id"], 3);
    let listed: WorktreeListResult = serde_json::from_value(reply3["result"].clone()).unwrap();
    assert!(
        listed
            .entries
            .iter()
            .any(|entry| entry.branch.as_deref() == Some("feat/clean")),
        "{listed:?}"
    );
    entered_list
        .recv_timeout(Duration::from_secs(5))
        .expect("stalled running session path must have been probed via path_lookup");

    let reply4 = tokio::time::timeout(Duration::from_secs(5), next_reply(&mut adapter))
        .await
        .expect("subsequent folders action must run in FIFO order after stalled worktreeList");
    assert_eq!(reply4["type"], "result", "{reply4:?}");
    assert_eq!(reply4["id"], 4);
    assert_eq!(
        reply4["result"]["folders"],
        serde_json::json!(["inside-healthy"])
    );

    release_preview.send(()).unwrap();
    release_list.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_preview_dir, Duration::from_secs(5)));
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_list_dir, Duration::from_secs(5)));
    core.files
        .path_lookup
        .set_timeout(crate::files::path_lookup::PATH_LOOKUP_DEADLINE);
}

#[tokio::test]
async fn attach_observe_never_claims_free_terminal_or_resizes_owned_channel_1563() {
    struct ObserveLiveCore {
        app: Arc<crate::AppCore>,
        resize_calls: std::sync::atomic::AtomicUsize,
    }
    impl core::Core for ObserveLiveCore {
        fn overview(&self) -> core::Result<Overview> {
            Err(Failure(ErrorCode::Failed, "unused", None))
        }
        fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
            Ok(BTreeMap::new())
        }
        fn subscribe(&self) -> core::Result<broadcast::Receiver<AppEvent>> {
            Ok(self.app.events.subscribe())
        }
        fn attach(
            self: Arc<Self>,
            session: &str,
            history: usize,
            channel: u64,
        ) -> core::Result<core::Attachment> {
            let (terminal, source) = self
                .app
                .sessions
                .attach_companion_terminal(session, history)
                .map_err(core::failed)?;
            self.app
                .sessions
                .browser_attached(session, terminal.subscriber_id, channel, &self.app.db)
                .map_err(core::failed)?;
            let session = session.to_owned();
            let app = self.app.clone();
            Ok(core::Attachment {
                terminal,
                resync: Arc::new(move |channel| {
                    let attachment = source.attach().map_err(core::failed)?;
                    app.sessions
                        .browser_attached(&session, attachment.subscriber_id, channel, &app.db)
                        .map_err(core::failed)?;
                    Ok(attachment)
                }),
            })
        }
        fn resize(
            &self,
            session: &str,
            channel: u64,
            name: &str,
            size: (u16, u16),
            cell_size: (u16, u16),
            control: Control,
        ) -> core::Result<()> {
            self.resize_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if matches!(control, Control::Observe) {
                return Ok(());
            }
            self.app
                .sessions
                .browser_resize(
                    session,
                    channel,
                    name,
                    size.0,
                    size.1,
                    cell_size.0,
                    cell_size.1,
                    matches!(control, Control::Take),
                    matches!(control, Control::Viewport),
                    &self.app.db,
                )
                .map_err(core::failed)
        }
        fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> core::Result<()> {
            self.app
                .sessions
                .browser_input(session, channel, bytes)
                .map_err(core::failed)
        }
        fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
            self.app.sessions.detach_terminal(session, subscriber);
            let _ = self.app.sessions.browser_detached(
                session,
                subscriber,
                channel,
                release,
                &self.app.db,
            );
        }
        fn closed_reason(&self, _: &str) -> ClosedReason {
            ClosedReason::Unknown
        }
        fn release_channel(&self, channel: u64) {
            self.app.sessions.release_browser_channel(channel);
        }
    }

    let root = tempfile::tempdir().unwrap();
    let app = Arc::new(crate::test_support::test_core_in(root.path().to_owned()));
    let conn = app.db.get().unwrap();
    conn.execute(
        "INSERT INTO sessions (id, status, agent_runtime, agent_command)
             VALUES ('obs-1', 'running', 'codex', 'codex'),
                    ('obs-2', 'running', 'codex', 'codex')",
        [],
    )
    .unwrap();
    drop(conn);
    let events: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(app.session_events());
    app.sessions
        .prepare_unlisted_terminal("obs-1", (132, 42), &app.db, &events)
        .unwrap();
    app.sessions
        .prepare_unlisted_terminal("obs-2", (110, 34), &app.db, &events)
        .unwrap();

    // Put obs-1 in Controller::None (remote detached, preserving 132x42).
    app.sessions
        .browser_resize("obs-1", 99, "Phone", 132, 42, 0, 0, true, false, &app.db)
        .unwrap();
    app.sessions.release_browser_channel(99);
    assert_eq!(
        app.sessions.browser_controller("obs-1", 1),
        Controller::None
    );

    // Put obs-2 under channel 1 at 110x34.
    app.sessions
        .browser_resize("obs-2", 1, "MacBook", 110, 34, 0, 0, true, false, &app.db)
        .unwrap();
    assert_eq!(app.sessions.browser_controller("obs-2", 1), Controller::You);

    // Defense-in-depth: DaemonCore::resize with Control::Observe is a no-op.
    let daemon_core = crate::companion::core::DaemonCore::new(Arc::downgrade(&app));
    core::Core::resize(
        &daemon_core,
        "obs-1",
        1,
        "MacBook",
        (80, 24),
        (0, 0),
        Control::Observe,
    )
    .unwrap();
    assert_eq!(
        app.sessions.browser_controller("obs-1", 1),
        Controller::None
    );

    let backend = Arc::new(ObserveLiveCore {
        app: app.clone(),
        resize_calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let mut adapter = Adapter::new(backend.clone(), 1, "MacBook".into()).unwrap();

    // 1. Observe on free Controller::None terminal with 80x24: must NOT claim and must NOT resize!
    adapter
        .request(request(serde_json::json!({
            "type": "attach", "id": 1, "session": "obs-1", "cols": 80, "rows": 24,
            "control": "observe", "history": 10
        })))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut adapter).await["type"], "result");
    let snap1 = recv_message(&mut adapter).await;
    assert_eq!(snap1["type"], "snapshot");
    assert_eq!(snap1["cols"], 132);
    assert_eq!(snap1["rows"], 42);
    let resized1 = recv_message(&mut adapter).await;
    assert_eq!(resized1["type"], "resized");
    assert_eq!(resized1["controller"]["kind"], "none");
    assert_eq!(
        app.sessions.browser_controller("obs-1", 1),
        Controller::None
    );

    // 2. Observe on same-channel owned terminal obs-2 with 80x24: must NOT resize 110x34 -> 80x24!
    adapter
        .request(request(serde_json::json!({
            "type": "attach", "id": 2, "session": "obs-2", "cols": 80, "rows": 24,
            "control": "observe", "history": 10
        })))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut adapter).await["type"], "result");
    let snap2 = recv_message(&mut adapter).await;
    assert_eq!(snap2["type"], "snapshot");
    assert_eq!(snap2["cols"], 110);
    assert_eq!(snap2["rows"], 34);
    let resized2 = recv_message(&mut adapter).await;
    assert_eq!(resized2["type"], "resized");
    assert_eq!(resized2["controller"]["kind"], "you");
    assert_eq!(app.sessions.browser_controller("obs-2", 1), Controller::You);
    assert_eq!(
        backend
            .resize_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "Adapter must skip core.resize entirely for ControlMode::Observe"
    );
}

fn paired_records() -> (
    runner_core::companion::channel::Records,
    runner_core::companion::channel::Records,
) {
    use runner_core::{
        companion::channel::{self, BrowserConnect, NoiseKeys, Records},
        remote::HostKey,
    };
    let host = HostKey::generate().unwrap();
    let device = HostKey::generate().unwrap();
    let (connect, first) = BrowserConnect::start(
        NoiseKeys {
            private: &device.private,
            fixed_ephemeral: None,
        },
        &host.public,
    )
    .unwrap();
    let (transport, accept, _) = channel::connect(
        NoiseKeys {
            private: &host.private,
            fixed_ephemeral: None,
        },
        &first,
        |_| true,
    )
    .unwrap();
    (
        Records::new(transport),
        Records::new(connect.accept(&accept).unwrap()),
    )
}

#[tokio::test(start_paused = true)]
async fn legacy_client_without_stream_priority_preserves_5ms_128kib_and_round_robin() {
    assert!(FEATURES.contains(&TERMINAL_PRIORITY_FEATURE));
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["a", "b"]).await;
    assert!(!adapter.priority_active);

    // 1:1 round-robin and no 64 KiB soft gate when priority_active == false (even at 96 KiB in flight).
    let chunk = vec![b'x'; TERMINAL_CHUNK_SIZE];
    for _ in 0..3 {
        assert!(push_output(&adapter, "a", &chunk));
        assert!(push_output(&adapter, "b", &chunk));
    }
    let mut order = Vec::new();
    for _ in 0..6 {
        let bytes = adapter
            .next_paced(true, false, 96 * 1024)
            .await
            .unwrap()
            .expect("legacy client ignores 64 KiB soft gate");
        let HostMessage::Output(output) = serde_json::from_slice(&bytes).unwrap() else {
            panic!("expected output");
        };
        order.push(output.session);
    }
    assert_eq!(order, ["a", "b", "a", "b", "a", "b"]);

    // Legacy coalescing window remains 5 ms for all streams.
    assert!(push_output(&adapter, "a", b"tail"));
    assert!(adapter.next_paced(true, false, 0).await.unwrap().is_none());
    let due = adapter
        .output_due_deadline()
        .expect("5 ms coalescing timer set");
    assert!(due <= Instant::now() + OUTPUT_WINDOW);
    tokio::time::advance(OUTPUT_WINDOW).await;
    let bytes = adapter
        .next_paced(true, false, 0)
        .await
        .unwrap()
        .expect("emits after 5 ms");
    let HostMessage::Output(output) = serde_json::from_slice(&bytes).unwrap() else {
        panic!("expected output");
    };
    assert_eq!(output.session, "a");
    assert_eq!(output.data.0, b"tail");
}

#[tokio::test(start_paused = true)]
async fn stream_priority_retains_desired_sets_across_pending_attaches_and_replies_null() {
    let fake = Arc::new(Fake::default());
    let mut adapter = Adapter::new(fake.clone(), 1, "Mac".into()).unwrap();
    adapter.initialize().await.unwrap();

    // Send StreamPriority BEFORE attaching either session; focused omits "later" from visible.
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 77,
            focused: vec!["later".into()],
            visible: vec!["bg".into()],
        }))
        .await
        .unwrap();
    let reply = next(&mut adapter).await;
    assert_eq!(reply["type"], "result");
    assert_eq!(reply["id"], 77);
    assert!(reply["result"].is_null());

    // Now attach both sessions — desired sets must classify them immediately without a new hint.
    for session in ["later", "bg"] {
        attach(&mut adapter, session).await;
        assert_eq!(next(&mut adapter).await["type"], "snapshot");
        assert_eq!(next(&mut adapter).await["type"], "resized");
    }

    assert_eq!(adapter.stream_tier("later"), StreamTier::Focused);
    assert_eq!(adapter.stream_tier("bg"), StreamTier::Visible);

    // At 80 KiB in-flight, "bg" is blocked by the 64 KiB soft gate while "later" sends immediately.
    assert!(push_output(
        &adapter,
        "bg",
        &vec![b'b'; TERMINAL_CHUNK_SIZE]
    ));
    assert!(adapter
        .next_paced(true, false, BACKGROUND_IN_FLIGHT_CAP)
        .await
        .unwrap()
        .is_none());
    assert!(push_output(&adapter, "later", b"hi"));
    let bytes = adapter
        .next_paced(true, false, BACKGROUND_IN_FLIGHT_CAP)
        .await
        .unwrap()
        .expect("focused session bypasses 64 KiB soft gate");
    let HostMessage::Output(output) = serde_json::from_slice(&bytes).unwrap() else {
        panic!("expected output");
    };
    assert_eq!(output.session, "later");
    assert_eq!(output.data.0, b"hi");
}

#[tokio::test(start_paused = true)]
async fn real_records_soft_gate_bounds_lone_visible_flood_without_tripping_pacing() {
    let (mut sender, mut receiver) = paired_records();
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["flood", "quiet"]).await;
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 1,
            focused: vec!["quiet".into()],
            visible: vec!["quiet".into(), "flood".into()],
        }))
        .await
        .unwrap();
    let reply = next(&mut adapter).await;
    assert_eq!(reply["type"], "result");

    let start = Instant::now();
    let mut tail = start;
    let mut forward = VecDeque::<(Instant, Vec<u8>)>::new();
    let mut credits = VecDeque::<(Instant, Vec<u8>)>::new();
    let mut sent = BTreeMap::new();
    let mut echoes = Vec::new();
    let mut pauses = 0usize;
    let mut max_in_flight_lone_visible = 0usize;
    let mut produced = 0usize;
    let mut delivered = 0usize;
    let mut next_quiet = 200u64;

    for step in 0..1200u64 {
        let now = Instant::now();
        while credits.front().is_some_and(|(due, _)| *due <= now) {
            sender.receive(&credits.pop_front().unwrap().1).unwrap();
        }
        while forward.front().is_some_and(|(due, _)| *due <= now) {
            if let Some(bytes) = receiver.receive(&forward.pop_front().unwrap().1).unwrap() {
                let message: HostMessage = serde_json::from_slice(&bytes).unwrap();
                if let HostMessage::Output(output) = message {
                    if output.session == "flood" {
                        delivered += output.data.0.len();
                    } else if output.session == "quiet" {
                        for &id in output.data.0.as_chunks::<8>().0 {
                            let id = u64::from_be_bytes(id);
                            assert_eq!(id, next_quiet, "quiet output was reordered");
                            next_quiet += 20;
                            echoes.push(now - sent.remove(&id).unwrap());
                        }
                    }
                }
                receiver.handled();
            }
            while let Some(credit) = receiver.next_frame().unwrap() {
                credits.push_back((now + Duration::from_millis(80), credit));
            }
        }
        if step < 900 {
            if stream_queue(&adapter, "flood")
                .lock()
                .unwrap()
                .frames
                .is_empty()
            {
                assert!(push_output(
                    &adapter,
                    "flood",
                    &vec![b'f'; TERMINAL_CHUNK_SIZE]
                ));
                produced += TERMINAL_CHUNK_SIZE;
            }
            if (200..800).contains(&step) && step % 20 == 0 {
                sent.insert(step, now);
                assert!(push_output(&adapter, "quiet", &step.to_be_bytes()));
            }
        }
        for _ in 0..64 {
            let paused = sender.output_paced(now.into_std());
            pauses += usize::from(paused);
            if !sender.sending() {
                if let Some(message) = adapter
                    .next_paced(sender.send_credit() > 0, paused, sender.in_flight_cost())
                    .await
                    .unwrap()
                {
                    sender.queue(message).unwrap();
                }
            }
            let Some(frame) = sender.next_frame_at(now.into_std()).unwrap() else {
                break;
            };
            if step < 200 {
                max_in_flight_lone_visible =
                    max_in_flight_lone_visible.max(sender.in_flight_cost());
            }
            tail =
                tail.max(now) + Duration::from_nanos(frame.len() as u64 * 1_000_000_000 / 250_000);
            forward.push_back((tail + Duration::from_millis(80), frame));
        }
        tokio::time::advance(Duration::from_millis(10)).await;
    }

    assert!(sent.is_empty(), "a quiet echo was lost");
    assert_eq!(echoes.len(), 30);
    assert_eq!(
        delivered, produced,
        "visible flood must keep making progress"
    );
    assert_eq!(
        pauses, 0,
        "soft pre-send gate must stop lone visible flood below PACING_WINDOW"
    );
    assert!(
        max_in_flight_lone_visible > runner_core::companion::channel::CREDIT_THRESHOLD,
        "soft pre-send gate must allow two 32 KiB chunks past CREDIT_THRESHOLD so credit returns, got {max_in_flight_lone_visible}"
    );
    assert!(
        max_in_flight_lone_visible < runner_core::companion::channel::PACING_WINDOW,
        "lone visible flood must stay below PACING_WINDOW, got {max_in_flight_lone_visible}"
    );
    echoes.sort();
    let median = echoes[echoes.len() / 2];
    assert!(
        median < Duration::from_millis(450),
        "focused echo median under lone visible flood was {median:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn real_records_4_to_1_weighted_scheduling_honors_owed_fifth_turn_above_soft_cap() {
    let (mut sender, mut receiver) = paired_records();
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["focused", "visible"]).await;
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 1,
            focused: vec!["focused".into()],
            visible: vec!["focused".into(), "visible".into()],
        }))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "result");

    let chunk = vec![b'z'; TERMINAL_CHUNK_SIZE];
    let mut sequence = Vec::new();
    let mut visible_above_soft_cap = 0usize;

    let mut pending_credits = VecDeque::<Vec<u8>>::new();
    // Continuously flood both tiers while delaying credit grants so in_flight_cost stays >= 64 KiB
    // on every owed 5th turn (and never stalls send_credit or trips 500 ms output_paced).
    for _ in 0..20 {
        if stream_queue(&adapter, "focused")
            .lock()
            .unwrap()
            .frames
            .is_empty()
        {
            assert!(push_output(&adapter, "focused", &chunk));
        }
        if stream_queue(&adapter, "visible")
            .lock()
            .unwrap()
            .frames
            .is_empty()
        {
            assert!(push_output(&adapter, "visible", &chunk));
        }
        let now = Instant::now();
        let in_flight_before = sender.in_flight_cost();
        let paused = sender.output_paced(now.into_std());
        assert!(!paused);
        let bytes = adapter
            .next_paced(sender.send_credit() > 0, paused, in_flight_before)
            .await
            .unwrap()
            .expect("both tiers are continuously ready");
        let HostMessage::Output(output) = serde_json::from_slice(&bytes).unwrap() else {
            panic!("expected output");
        };
        if output.session == "visible" && in_flight_before >= BACKGROUND_IN_FLIGHT_CAP {
            visible_above_soft_cap += 1;
        }
        sequence.push(output.session);

        sender.queue(bytes).unwrap();
        while let Some(frame) = sender.next_frame_at(now.into_std()).unwrap() {
            let received = receiver.receive(&frame).unwrap();
            if received.is_some() {
                receiver.handled();
            }
            while let Some(credit) = receiver.next_frame().unwrap() {
                pending_credits.push_back(credit);
            }
        }
        // Release one delayed credit grant once >= 4 chunks (~176 KiB) are in flight so the newest
        // ~2 chunks (~88 KiB >= 64 KiB) remain continuously in flight across every owed 5th turn.
        if sender.in_flight_cost() >= 170 * 1024 {
            if let Some(credit) = pending_credits.pop_front() {
                sender.receive(&credit).unwrap();
            }
        }
        tokio::time::advance(Duration::from_millis(5)).await;
    }

    assert_eq!(
        sequence,
        [
            "focused", "focused", "focused", "focused", "visible", "focused", "focused", "focused",
            "focused", "visible", "focused", "focused", "focused", "focused", "visible", "focused",
            "focused", "focused", "focused", "visible",
        ]
    );
    assert_eq!(
        visible_above_soft_cap, 4,
        "every owed 5th Visible turn must bypass the 64 KiB soft cap while both tiers flood"
    );
}

#[tokio::test(start_paused = true)]
async fn feed_turn_stays_outside_tier_counter_and_remains_eligible_while_paced() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["focused", "visible"]).await;
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 1,
            focused: vec!["focused".into()],
            visible: vec!["focused".into(), "visible".into()],
        }))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "result");

    let chunk = vec![b'q'; TERMINAL_CHUNK_SIZE];
    for _ in 0..6 {
        assert!(push_output(&adapter, "focused", &chunk));
        assert!(push_output(&adapter, "visible", &chunk));
    }

    let mut terminal_order = Vec::new();
    let mut feeds = 0usize;
    for _ in 0..10 {
        adapter.feed_ready = Some((
            "mission".into(),
            serde_json::to_vec(&HostMessage::FeedAppended(FeedAppended {
                mission: "mission".into(),
                entries: vec![],
            }))
            .unwrap(),
        ));
        let bytes = adapter
            .next_paced(true, false, BACKGROUND_IN_FLIGHT_CAP)
            .await
            .unwrap()
            .unwrap();
        match serde_json::from_slice::<HostMessage>(&bytes).unwrap() {
            HostMessage::FeedAppended(_) => feeds += 1,
            HostMessage::Output(output) => terminal_order.push(output.session),
            other => panic!("unexpected message: {other:?}"),
        }
    }
    assert_eq!(feeds, 5, "feed must alternate 1:1 with terminal turns");
    assert_eq!(
        terminal_order,
        ["focused", "focused", "focused", "focused", "visible"],
        "interleaved feed turns must not perturb the 4:1 stream tier counter"
    );

    // Feed stays eligible while channel-wide pacing is active.
    adapter.feed_ready = Some((
        "mission".into(),
        serde_json::to_vec(&HostMessage::FeedAppended(FeedAppended {
            mission: "mission".into(),
            entries: vec![],
        }))
        .unwrap(),
    ));
    adapter.feed_turn = false;
    let paced_feed = adapter
        .next_paced(true, true, 200 * 1024)
        .await
        .unwrap()
        .expect("feed must remain eligible while paced");
    assert!(matches!(
        serde_json::from_slice::<HostMessage>(&paced_feed).unwrap(),
        HostMessage::FeedAppended(_)
    ));
}

#[tokio::test(start_paused = true)]
async fn credit_and_soft_gate_blocked_50ms_streams_do_not_spin_and_promotion_wakes_immediately() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["bg"]).await;
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 1,
            focused: vec![],
            visible: vec!["bg".into()],
        }))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "result");

    // Emit initial small chunk to arm last_output.
    assert!(push_output(&adapter, "bg", b"first"));
    let first: HostMessage =
        serde_json::from_slice(&adapter.next_paced(true, false, 0).await.unwrap().unwrap())
            .unwrap();
    assert!(matches!(first, HostMessage::Output(_)));

    // Second small chunk is held by BACKGROUND_OUTPUT_WINDOW (50 ms).
    assert!(push_output(&adapter, "bg", b"second"));
    assert!(adapter.next_paced(true, false, 0).await.unwrap().is_none());
    let due = adapter
        .output_due_deadline()
        .expect("50 ms coalescing timer should be scheduled when eligible");
    assert!(due > Instant::now() + OUTPUT_WINDOW);
    assert!(due <= Instant::now() + BACKGROUND_OUTPUT_WINDOW);

    // Advance past 50 ms, consume the one-shot wake, and verify !credit, paced, and the 64 KiB
    // soft gate never re-arm output_due or busy-spin Adapter::changed().
    tokio::time::advance(BACKGROUND_OUTPUT_WINDOW + Duration::from_millis(5)).await;
    tokio::time::timeout(Duration::from_secs(1), adapter.changed())
        .await
        .expect("scheduled 50 ms wake fires once")
        .unwrap();
    assert!(adapter.next_paced(false, false, 0).await.unwrap().is_none());
    assert_eq!(adapter.output_due_deadline(), None);
    assert!(adapter.next_paced(true, true, 0).await.unwrap().is_none());
    assert_eq!(adapter.output_due_deadline(), None);
    assert!(adapter
        .next_paced(true, false, BACKGROUND_IN_FLIGHT_CAP)
        .await
        .unwrap()
        .is_none());
    assert_eq!(adapter.output_due_deadline(), None);
    assert!(
        tokio::time::timeout(BACKGROUND_OUTPUT_WINDOW * 2, adapter.changed())
            .await
            .is_err(),
        "blocked expired 50 ms stream must not spin Adapter::changed()"
    );

    // Once credit drops below 64 KiB, the expired 50 ms output flushes immediately.
    let second: HostMessage =
        serde_json::from_slice(&adapter.next_paced(true, false, 0).await.unwrap().unwrap())
            .unwrap();
    let HostMessage::Output(output) = second else {
        panic!("expected flushed background output");
    };
    assert_eq!(output.data.0, b"second");

    // can_hold_output() bypasses remain active in 50 ms tier (full 32 KiB merge emits immediately).
    assert!(push_output(
        &adapter,
        "bg",
        &vec![b'm'; TERMINAL_CHUNK_SIZE]
    ));
    let full = adapter
        .next_paced(true, false, 0)
        .await
        .unwrap()
        .expect("full 32 KiB merge must bypass 50 ms hold");
    assert!(matches!(
        serde_json::from_slice::<HostMessage>(&full).unwrap(),
        HostMessage::Output(_)
    ));

    // Promoting a held Visible stream to Focused recomputes its deadline against 5 ms and wakes immediately.
    assert!(push_output(&adapter, "bg", b"promoted"));
    assert!(adapter.next_paced(true, false, 0).await.unwrap().is_none());
    assert!(adapter.output_due_deadline().is_some());
    tokio::time::advance(Duration::from_millis(10)).await;
    assert!(
        adapter.next_paced(true, false, 0).await.unwrap().is_none(),
        "still held at 10 ms while Visible"
    );
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 2,
            focused: vec!["bg".into()],
            visible: vec!["bg".into()],
        }))
        .await
        .unwrap();
    assert_eq!(adapter.output_due_deadline(), None);
    assert_eq!(next(&mut adapter).await["type"], "result");
    let promoted: HostMessage =
        serde_json::from_slice(&adapter.next_paced(true, false, 0).await.unwrap().unwrap())
            .unwrap();
    let HostMessage::Output(output) = promoted else {
        panic!("expected promoted output immediately against 5 ms window");
    };
    assert_eq!(output.data.0, b"promoted");
}

#[tokio::test(start_paused = true)]
async fn escaped_clipboard_chunks_stay_bounded_within_serialized_limit() {
    let fake = Arc::new(Fake::default());
    let mut adapter = streaming(&fake, &["clip"]).await;

    // 40 KiB of ESC control chars (each expands 6x as \u001b in JSON) plus quotes, backslashes, CJK, and emoji.
    let mut original = "\x1b".repeat(40 * 1024);
    original.push_str(&"\"\\\n\t中文🎉".repeat(1024));

    adapter.clipboard(&serde_json::json!({
        "session_id": "clip",
        "target": "clipboard",
        "text": original,
    }));

    let mut reassembled = String::new();
    let mut chunks = 0usize;
    while let Some(bytes) = adapter.next_paced(true, false, 0).await.unwrap() {
        assert!(
            bytes.len() <= TERMINAL_CHUNK_SIZE,
            "serialized ClipboardPush chunk {} exceeded {} bytes",
            bytes.len(),
            TERMINAL_CHUNK_SIZE
        );
        let HostMessage::Clipboard(push) = serde_json::from_slice(&bytes).unwrap() else {
            panic!("expected ClipboardPush");
        };
        assert_eq!(push.session, "clip");
        assert_eq!(push.target, "clipboard");
        assert_eq!(push.offset, reassembled.len() as u64);
        reassembled.push_str(&push.text);
        chunks += 1;
        if !push.more {
            break;
        }
    }
    assert!(
        chunks >= 8,
        "escaped 40 KiB ESC payload must split into bounded chunks, got {chunks}"
    );
    assert_eq!(reassembled, original);
}

#[tokio::test(start_paused = true)]
async fn legacy_round_robin_advances_cursor_past_skipped_idle_streams_and_opt_in_tiers_rotate_independently(
) {
    // 1. Legacy mode: [A idle, B ready, C ready] -> B sends, then if A becomes ready, C still goes before A.
    let fake = Arc::new(Fake::default());
    let mut legacy = streaming(&fake, &["a", "b", "c"]).await;
    let full = vec![b'x'; TERMINAL_CHUNK_SIZE];
    assert!(push_output(&legacy, "b", &full));
    assert!(push_output(&legacy, "c", &full));
    let first: HostMessage =
        serde_json::from_slice(&legacy.next_paced(true, false, 0).await.unwrap().unwrap()).unwrap();
    let HostMessage::Output(out1) = first else {
        panic!("expected b output");
    };
    assert_eq!(out1.session, "b");

    // Now A becomes ready before the next turn; legacy round-robin must serve C before A.
    assert!(push_output(&legacy, "a", &full));
    let second: HostMessage =
        serde_json::from_slice(&legacy.next_paced(true, false, 0).await.unwrap().unwrap()).unwrap();
    let HostMessage::Output(out2) = second else {
        panic!("expected c output");
    };
    assert_eq!(out2.session, "c");
    let third: HostMessage =
        serde_json::from_slice(&legacy.next_paced(true, false, 0).await.unwrap().unwrap()).unwrap();
    let HostMessage::Output(out3) = third else {
        panic!("expected a output");
    };
    assert_eq!(out3.session, "a");

    // 2. Opt-in mode: [f1, v1, f2, v2] -> serving Focused turns must not disturb Visible order (v1 before v2).
    let fake2 = Arc::new(Fake::default());
    let mut opt_in = streaming(&fake2, &["f1", "v1", "f2", "v2"]).await;
    opt_in
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 50,
            focused: vec!["f1".into(), "f2".into()],
            visible: vec!["f1".into(), "f2".into(), "v1".into(), "v2".into()],
        }))
        .await
        .unwrap();
    let (active, focused_set, visible_set) = opt_in.priority_sets();
    assert!(active);
    assert!(focused_set.contains("f1") && focused_set.contains("f2"));
    assert!(visible_set.contains("v1") && visible_set.contains("v2"));
    assert_eq!(next(&mut opt_in).await["type"], "result");

    for _ in 0..4 {
        assert!(push_output(&opt_in, "f1", &full));
        assert!(push_output(&opt_in, "f2", &full));
    }
    assert!(push_output(&opt_in, "v1", &full));
    assert!(push_output(&opt_in, "v2", &full));

    let mut order = Vec::new();
    for _ in 0..10 {
        let msg: HostMessage =
            serde_json::from_slice(&opt_in.next_paced(true, false, 0).await.unwrap().unwrap())
                .unwrap();
        let HostMessage::Output(out) = msg else {
            panic!("expected output");
        };
        order.push(out.session);
    }
    // 4 focused turns alternating f1/f2, then v1 (not v2!), then 4 focused turns, then v2.
    assert_eq!(
        order,
        vec!["f1", "f2", "f1", "f2", "v1", "f1", "f2", "f1", "f2", "v2"]
    );
}

#[tokio::test]
async fn dropping_next_paced_during_resync_await_still_parks_unrelated_streams_in_linger() {
    async fn attach_and_drain(adapter: &mut Adapter, id: u64, session: &str) {
        adapter
            .request(request(serde_json::json!({
                "type": "attach", "id": id, "session": session, "cols": 80, "rows": 24,
                "control": "ifFree", "history": null
            })))
            .await
            .unwrap();
        assert_eq!(recv_message(adapter).await["type"], "result");
        assert_eq!(recv_message(adapter).await["type"], "snapshot");
        assert_eq!(recv_message(adapter).await["type"], "resized");
    }

    // 1. Legacy mode: quiet resumable A skipped before B enters a gated resync. Dropping the
    //    in-flight next_paced future and Adapter must still park A in LingerStore.
    let fake = Arc::new(Fake::default());
    let linger = LingerStore::new();
    let mut legacy = Adapter::with_linger(
        fake.clone(),
        1,
        "Client A".into(),
        linger.clone(),
        "fp-a".into(),
        linger.token("fp-a"),
    )
    .unwrap();
    attach_and_drain(&mut legacy, 1, "a").await;
    attach_and_drain(&mut legacy, 2, "b").await;

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));
    let stream_b = legacy
        .streams
        .iter_mut()
        .find(|s| s.session == "b")
        .unwrap();
    let orig_resync = stream_b.resync.clone();
    stream_b.resync = Arc::new(move |channel| {
        if let Some(tx) = entered_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        let _ = release_rx.lock().unwrap().recv();
        orig_resync(channel)
    });
    stream_b.queue.lock().unwrap().subscription_lost = true;

    {
        let mut fut = Box::pin(legacy.next_paced(true, false, 0));
        tokio::select! {
            _ = &mut fut => panic!("gated resync must not complete before release"),
            res = entered_rx => res.expect("b entered gated resync"),
        }
        // Drop pending next_paced future while B's blocking worker is still pending.
    }
    drop(legacy);
    assert!(
        linger.contains("fp-a", "a"),
        "dropping next_paced mid-resync must keep quiet stream A in self.streams for LingerStore"
    );
    let _ = release_tx.send(());

    // 2. Opt-in StreamPriority mode: both skipped same-tier F1 and other-tier V1 stay in
    //    self.streams while F2 awaits resync, so dropping next_paced parks both in LingerStore.
    let fake2 = Arc::new(Fake::default());
    let linger2 = LingerStore::new();
    let mut opt_in = Adapter::with_linger(
        fake2.clone(),
        2,
        "Client B".into(),
        linger2.clone(),
        "fp-b".into(),
        linger2.token("fp-b"),
    )
    .unwrap();
    attach_and_drain(&mut opt_in, 10, "v1").await;
    attach_and_drain(&mut opt_in, 11, "f1").await;
    attach_and_drain(&mut opt_in, 12, "f2").await;
    opt_in
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 13,
            focused: vec!["f1".into(), "f2".into()],
            visible: vec!["f1".into(), "f2".into(), "v1".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut opt_in).await["type"], "result");

    let (entered_tx2, entered_rx2) = tokio::sync::oneshot::channel();
    let (release_tx2, release_rx2) = std::sync::mpsc::channel::<()>();
    let entered_tx2 = Arc::new(Mutex::new(Some(entered_tx2)));
    let release_rx2 = Arc::new(Mutex::new(release_rx2));
    let stream_f2 = opt_in
        .streams
        .iter_mut()
        .find(|s| s.session == "f2")
        .unwrap();
    let orig_resync2 = stream_f2.resync.clone();
    stream_f2.resync = Arc::new(move |channel| {
        if let Some(tx) = entered_tx2.lock().unwrap().take() {
            let _ = tx.send(());
        }
        let _ = release_rx2.lock().unwrap().recv();
        orig_resync2(channel)
    });
    stream_f2.queue.lock().unwrap().subscription_lost = true;

    {
        let mut fut = Box::pin(opt_in.next_paced(true, false, 0));
        tokio::select! {
            _ = &mut fut => panic!("gated resync must not complete before release"),
            res = entered_rx2 => res.expect("f2 entered gated resync"),
        }
    }
    drop(opt_in);
    assert!(
        linger2.contains("fp-b", "f1"),
        "skipped same-tier F1 must be parked in LingerStore on mid-resync cancel"
    );
    assert!(
        linger2.contains("fp-b", "v1"),
        "other-tier V1 must be parked in LingerStore on mid-resync cancel"
    );
    let _ = release_tx2.send(());
}

async fn wait_for_stream_queue(
    adapter: &Adapter,
    session: &str,
    mut condition: impl FnMut(&Queue) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if condition(&stream_queue(adapter, session).lock().unwrap()) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn hidden_streams_finish_initial_mid_snapshot_and_retry_snapshots_before_pausing() {
    // 1. StreamPriority arrives BEFORE Attach marking "h1" Hidden with a multi-chunk snapshot:
    //    all Snapshot chunks + closing Resized must complete before paused Hidden delivery engages.
    let fake = Arc::new(Fake::default());
    *fake.bytes.lock().unwrap() = vec![b's'; TERMINAL_CHUNK_SIZE * 2 + 17];
    let mut adapter = Adapter::new(fake.clone(), 1, "Mac".into()).unwrap();
    adapter.initialize().await.unwrap();
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 1,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "result");

    attach(&mut adapter, "h1").await;
    assert_eq!(adapter.stream_tier("h1"), StreamTier::Hidden);
    assert!(stream_queue(&adapter, "h1").lock().unwrap().hidden);
    let mut snap_chunks = 0usize;
    loop {
        let msg = next(&mut adapter).await;
        assert_eq!(msg["type"], "snapshot");
        snap_chunks += 1;
        if msg["more"] == false {
            break;
        }
    }
    assert_eq!(snap_chunks, 3);
    assert_eq!(next(&mut adapter).await["type"], "resized");

    // Once closing Resized leaves, output is paused.
    assert!(push_output(&adapter, "h1", b"paused-after-initial"));
    assert!(adapter.next_paced(true, false, 0).await.unwrap().is_none());
    assert_eq!(adapter.output_due_deadline(), None);

    // 2. Demotion to Hidden mid-snapshot still finishes remaining chunks + closing Resized.
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 2,
            focused: vec!["h2".into()],
            visible: vec!["h2".into()],
        }))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "result");
    attach(&mut adapter, "h2").await;
    let first = next(&mut adapter).await;
    assert_eq!(first["type"], "snapshot");
    assert_eq!(first["more"], true);

    // Demote h2 to Hidden mid-snapshot.
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 3,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(next(&mut adapter).await["type"], "result");
    assert_eq!(adapter.stream_tier("h2"), StreamTier::Hidden);
    let second = next(&mut adapter).await;
    assert_eq!(second["type"], "snapshot");
    assert_eq!(second["more"], true);
    let third = next(&mut adapter).await;
    assert_eq!(third["type"], "snapshot");
    assert_eq!(third["more"], false);
    assert_eq!(next(&mut adapter).await["type"], "resized");
    assert!(push_output(&adapter, "h2", b"paused-after-mid-demote"));
    assert!(adapter.next_paced(true, false, 0).await.unwrap().is_none());

    // 3. awaiting_snapshot retries complete even while Hidden before entering paused delivery.
    struct UnavailableOnceCore {
        inner: Arc<Fake>,
        first_unavailable: AtomicBool,
    }
    impl Core for UnavailableOnceCore {
        fn statuses(&self) -> core::Result<BTreeMap<String, SessionStatus>> {
            self.inner.statuses()
        }
        fn overview(&self) -> core::Result<Overview> {
            self.inner.overview()
        }
        fn subscribe(&self) -> core::Result<broadcast::Receiver<AppEvent>> {
            self.inner.subscribe()
        }
        fn attach(
            self: Arc<Self>,
            session: &str,
            history: usize,
            channel: u64,
        ) -> core::Result<core::Attachment> {
            let mut attachment = self.inner.clone().attach(session, history, channel)?;
            if self.first_unavailable.swap(false, Ordering::SeqCst) {
                attachment.terminal.snapshot.unavailable = true;
            }
            let this = self.clone();
            let session = session.to_owned();
            attachment.resync = Arc::new(move |ch| {
                this.clone()
                    .attach(&session, history, ch)
                    .map(|a| a.terminal)
            });
            Ok(attachment)
        }
        fn resize(
            &self,
            s: &str,
            c: u64,
            n: &str,
            sz: (u16, u16),
            csz: (u16, u16),
            ctrl: Control,
        ) -> core::Result<()> {
            self.inner.resize(s, c, n, sz, csz, ctrl)
        }
        fn input(&self, s: &str, c: u64, b: &[u8]) -> core::Result<()> {
            self.inner.input(s, c, b)
        }
        fn detach(&self, s: &str, sub: u64, c: u64, r: bool) {
            self.inner.detach(s, sub, c, r)
        }
        fn closed_reason(&self, s: &str) -> ClosedReason {
            self.inner.closed_reason(s)
        }
        fn release_channel(&self, c: u64) {
            self.inner.release_channel(c)
        }
    }

    let retry_fake = Arc::new(Fake::default());
    *retry_fake.bytes.lock().unwrap() = b"recovered-hidden".to_vec();
    let retry_core = Arc::new(UnavailableOnceCore {
        inner: retry_fake.clone(),
        first_unavailable: AtomicBool::new(true),
    });
    let mut retry_adapter = Adapter::new(retry_core, 2, "Mac".into()).unwrap();
    retry_adapter.initialize().await.unwrap();
    retry_adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 10,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(next(&mut retry_adapter).await["type"], "result");

    attach(&mut retry_adapter, "h3").await;
    assert!(retry_adapter.streams[0].awaiting_snapshot);
    assert!(retry_adapter
        .next_paced(true, false, 0)
        .await
        .unwrap()
        .is_none());
    let retry_due = retry_adapter
        .output_due_deadline()
        .expect("Hidden awaiting_snapshot must schedule retry_at in output_due");
    tokio::time::advance(retry_due.saturating_duration_since(Instant::now())).await;
    retry_adapter.changed().await.unwrap();
    let snap = next(&mut retry_adapter).await;
    assert_eq!(snap["type"], "snapshot");
    let resized = next(&mut retry_adapter).await;
    assert_eq!(resized["type"], "resized");
    assert!(push_output(&retry_adapter, "h3", b"paused-after-retry"));
    assert!(retry_adapter
        .next_paced(true, false, 0)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn hidden_flood_drops_tail_keeps_reader_alive_drops_clipboard_preserves_lease_and_closes_immediately(
) {
    // 1. Clean tail <= 64 KiB (including partial stream.output remainder on demotion) flushes
    //    without snapshot on promotion; queued clipboard clears on demotion and new clipboard is ignored.
    let fake = Arc::new(Fake::default());
    let queue1 = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue1.clone())));
    let mut adapter = Adapter::new(fake.clone(), 1, "Mac".into()).unwrap();
    adapter.initialize().await.unwrap();
    attach(&mut adapter, "s1").await;
    assert_eq!(recv_message(&mut adapter).await["type"], "snapshot");
    assert_eq!(recv_message(&mut adapter).await["type"], "resized");
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 1);

    // Emit first 32 KiB of a 40 KiB frame so 8 KiB remains in stream.output, plus queue clipboard.
    push_test_frame(
        &queue1,
        TerminalFrame::Output {
            seq: 1,
            bytes: vec![b'p'; TERMINAL_CHUNK_SIZE + 8 * 1024].into(),
        },
    );
    wait_for_stream_queue(&adapter, "s1", |q| {
        q.bytes >= TERMINAL_CHUNK_SIZE + 8 * 1024 + 64
    })
    .await;
    let first_chunk = recv_message(&mut adapter).await;
    assert_eq!(first_chunk["type"], "output");
    assert!(adapter.streams[0].output.is_some());
    adapter.clipboard(&serde_json::json!({
        "session_id": "s1",
        "target": "clipboard",
        "text": "stale-before-hide",
    }));

    // Demote s1 to Hidden: remainder (8 KiB + 64 B) stays <= 64 KiB, clipboard clears.
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 10,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut adapter).await["type"], "result");
    assert!(adapter.streams[0].clipboard.is_empty());
    assert!(adapter.streams[0].output.is_none());
    assert!(
        !stream_queue(&adapter, "s1")
            .lock()
            .unwrap()
            .hidden_tail_dropped
    );

    // Push more output staying <= 64 KiB total (8 KiB + 64 + 16 KiB + 64 <= 64 KiB) and new clipboard.
    push_test_frame(
        &queue1,
        TerminalFrame::Output {
            seq: 2,
            bytes: vec![b'q'; 16 * 1024].into(),
        },
    );
    wait_for_stream_queue(&adapter, "s1", |q| {
        q.frames.len() == 2 && q.bytes == 24 * 1024 + 128
    })
    .await;
    adapter.clipboard(&serde_json::json!({
        "session_id": "s1",
        "target": "clipboard",
        "text": "ignored-while-hidden",
    }));
    assert!(adapter.streams[0].clipboard.is_empty());
    assert!(adapter.next_paced(true, false, 0).await.unwrap().is_none());

    // Promote back to Focused: flushes exact 8 KiB + 16 KiB tail with ZERO snapshot round-trip!
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 11,
            focused: vec!["s1".into()],
            visible: vec!["s1".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut adapter).await["type"], "result");
    let flushed = recv_message(&mut adapter).await;
    assert_eq!(flushed["type"], "output");
    let flushed_bytes = serde_json::from_value::<TerminalBytes>(flushed["data"].clone())
        .unwrap()
        .0;
    let mut expected_tail = vec![b'p'; 8 * 1024];
    expected_tail.extend_from_slice(&vec![b'q'; 16 * 1024]);
    assert_eq!(flushed_bytes, expected_tail);
    assert_eq!(
        fake.snapshots.load(Ordering::Relaxed),
        1,
        "clean <= 64 KiB hidden tail must promote with zero snapshot round-trip"
    );
    assert!(adapter.next_paced(true, false, 0).await.unwrap().is_none());

    // 2. Hidden flood past 64 KiB: zero Output frames, zero resync_fn calls, drops GraphicsSync,
    //    keeps reader alive, preserves Lease, and promotes cleanly via deferred Resync snapshot.
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 12,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut adapter).await["type"], "result");

    for i in 0..8u64 {
        push_test_frame(
            &queue1,
            TerminalFrame::Output {
                seq: 10 + i,
                bytes: vec![b'f'; 16 * 1024].into(),
            },
        );
        push_test_frame(
            &queue1,
            TerminalFrame::GraphicsSync {
                fence_id: i,
                report_cursor: false,
            },
        );
    }
    wait_for_stream_queue(&adapter, "s1", |q| q.hidden_tail_dropped).await;
    {
        let q = stream_queue(&adapter, "s1");
        let q = q.lock().unwrap();
        assert!(q.hidden_tail_dropped);
        assert!(!q.subscription_lost);
        assert!(!q.resumable);
        assert!(q.history.is_empty());
        assert!(q.frames.is_empty());
        assert_eq!(q.bytes, 0);
    }
    assert!(adapter.next_paced(true, false, 0).await.unwrap().is_none());
    assert_eq!(
        fake.snapshots.load(Ordering::Relaxed),
        1,
        "hidden flood must trigger zero resync_fn calls while hidden"
    );
    assert!(
        fake.released.lock().unwrap().is_empty(),
        "Lease must stay preserved while hidden"
    );

    // Reader thread is STILL alive: a Resized frame arrives and emits immediately while hidden.
    push_test_frame(
        &queue1,
        TerminalFrame::Resized {
            seq: 100,
            cols: 110,
            rows: 36,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        },
    );
    let hidden_resize = recv_message(&mut adapter).await;
    assert_eq!(hidden_resize["type"], "resized");
    assert_eq!(hidden_resize["cols"], 110);
    let seq_before_promote = hidden_resize["seq"].as_u64().unwrap();

    // Promote overflowed stream: cancels paused reader without false close, invokes resync,
    // preserves Lease and monotonic seq.
    let queue_after = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue_after.clone())));
    *fake.bytes.lock().unwrap() = b"fresh-after-promote".to_vec();
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 13,
            focused: vec!["s1".into()],
            visible: vec!["s1".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut adapter).await["type"], "result");
    let promoted_snap = recv_message(&mut adapter).await;
    assert_eq!(promoted_snap["type"], "snapshot");
    let promoted_seq = promoted_snap["seq"].as_u64().unwrap();
    assert!(promoted_seq > seq_before_promote);
    let promoted_resized = recv_message(&mut adapter).await;
    assert_eq!(promoted_resized["type"], "resized");
    assert_eq!(promoted_resized["seq"], promoted_seq);
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 2);
    assert!(
        fake.released.lock().unwrap().is_empty(),
        "Lease must stay preserved across promotion resync"
    );

    // 3. Explicit Hidden exit emits Closed immediately across all 3 buffered states:
    //    (a) < 64 KiB tail in q.frames, (b) partial stream.output on demotion, (c) > 64 KiB overflow.
    for case in ["small_tail", "partial_output", "overflow"] {
        let exit_fake = Arc::new(Fake::default());
        let exit_queue = Arc::new(TestQueue::default());
        *exit_fake.frames.lock().unwrap() = Some(Box::new(Frames(exit_queue.clone())));
        let mut exit_adapter = Adapter::new(exit_fake.clone(), 5, "Mac".into()).unwrap();
        exit_adapter.initialize().await.unwrap();
        attach(&mut exit_adapter, case).await;
        assert_eq!(recv_message(&mut exit_adapter).await["type"], "snapshot");
        assert_eq!(recv_message(&mut exit_adapter).await["type"], "resized");

        if case == "partial_output" {
            // Leave an unsent 20 KiB remainder in stream.output BEFORE demotion (<= 64 KiB).
            push_test_frame(
                &exit_queue,
                TerminalFrame::Output {
                    seq: 1,
                    bytes: vec![b'r'; TERMINAL_CHUNK_SIZE + 20 * 1024].into(),
                },
            );
            wait_for_stream_queue(&exit_adapter, case, |q| {
                q.bytes >= TERMINAL_CHUNK_SIZE + 20 * 1024 + 64
            })
            .await;
            assert_eq!(recv_message(&mut exit_adapter).await["type"], "output");
            assert!(exit_adapter.streams[0].output.is_some());
        }

        exit_adapter
            .request(ClientMessage::StreamPriority(StreamPriorityRequest {
                id: 20,
                focused: vec!["other".into()],
                visible: vec!["other".into()],
            }))
            .await
            .unwrap();
        assert_eq!(recv_message(&mut exit_adapter).await["type"], "result");

        match case {
            "small_tail" => {
                push_test_frame(
                    &exit_queue,
                    TerminalFrame::Output {
                        seq: 2,
                        bytes: vec![b't'; 4 * 1024].into(),
                    },
                );
                wait_for_stream_queue(&exit_adapter, case, |q| {
                    q.frames.len() == 1 && q.bytes == 4 * 1024 + 64
                })
                .await;
            }
            "partial_output" => {
                // Also test unsent remainder + queued bytes > 64 KiB boundary in overflow case below;
                // here partial remainder sits in q.frames (< 64 KiB).
                assert!(stream_queue(&exit_adapter, case).lock().unwrap().bytes > 0);
            }
            "overflow" => {
                for i in 0..6u64 {
                    push_test_frame(
                        &exit_queue,
                        TerminalFrame::Output {
                            seq: 2 + i,
                            bytes: vec![b'o'; 16 * 1024].into(),
                        },
                    );
                }
                wait_for_stream_queue(&exit_adapter, case, |q| q.hidden_tail_dropped).await;
            }
            _ => unreachable!(),
        }

        // Close the upstream frame stream -> genuine session exit while hidden!
        {
            let mut state = exit_queue.state.lock().unwrap();
            state.1 = true;
            exit_queue.ready.notify_one();
        }
        let closed = recv_message(&mut exit_adapter).await;
        assert_eq!(
            closed["type"], "closed",
            "hidden exit ({case}) must emit Closed immediately without draining held output"
        );
        assert_eq!(closed["session"], case);
        assert_eq!(closed["reason"], "exited");
        assert!(exit_adapter.streams.is_empty());
    }

    // 4. Verify stream.output remainder + queue.bytes > 64 KiB on demotion triggers hidden_tail_dropped.
    let bound_fake = Arc::new(Fake::default());
    let bound_queue = Arc::new(TestQueue::default());
    *bound_fake.frames.lock().unwrap() = Some(Box::new(Frames(bound_queue.clone())));
    let mut bound_adapter = Adapter::new(bound_fake.clone(), 9, "Mac".into()).unwrap();
    bound_adapter.initialize().await.unwrap();
    attach(&mut bound_adapter, "bound").await;
    assert_eq!(recv_message(&mut bound_adapter).await["type"], "snapshot");
    assert_eq!(recv_message(&mut bound_adapter).await["type"], "resized");
    // Emit first 32 KiB of a 48 KiB frame (leaving 16 KiB remainder in stream.output) and queue 50 KiB.
    push_test_frame(
        &bound_queue,
        TerminalFrame::Output {
            seq: 1,
            bytes: vec![b'a'; TERMINAL_CHUNK_SIZE + 16 * 1024].into(),
        },
    );
    push_test_frame(
        &bound_queue,
        TerminalFrame::Output {
            seq: 2,
            bytes: vec![b'b'; 50 * 1024].into(),
        },
    );
    wait_for_stream_queue(&bound_adapter, "bound", |q| q.frames.len() >= 2).await;
    assert_eq!(recv_message(&mut bound_adapter).await["type"], "output");
    assert!(bound_adapter.streams[0].output.is_some());
    // Demoting combines 16 KiB remainder + 50 KiB queued > 64 KiB -> hidden_tail_dropped!
    bound_adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 30,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut bound_adapter).await["type"], "result");
    let q = stream_queue(&bound_adapter, "bound");
    let q = q.lock().unwrap();
    assert!(q.hidden_tail_dropped);
    assert!(!q.subscription_lost);
    assert!(!q.resumable);
    assert!(q.frames.is_empty());
}

#[tokio::test]
async fn hidden_upstream_resync_and_pre_demotion_overflow_recover_without_false_close_then_repause()
{
    // 1. Upstream FrameQueue TerminalFrame::Resync while Hidden:
    //    reader thread MUST break immediately (never calling recv() again after Resync),
    //    Adapter recovers via stream.resync through closing Resized even while Hidden,
    //    then immediately re-pauses while still surfacing Resized and genuine exit.
    struct OneShotResyncSub {
        gate: std::sync::mpsc::Receiver<()>,
        recv_calls: Arc<AtomicU64>,
    }
    impl TerminalSubscription for OneShotResyncSub {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            let call = self.recv_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == 1 {
                let _ = self.gate.recv();
                return Ok(TerminalFrame::Resync);
            }
            panic!("reader thread must never call recv() again after TerminalFrame::Resync");
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
    }

    let fake = Arc::new(Fake::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let recv_calls = Arc::new(AtomicU64::new(0));
    *fake.frames.lock().unwrap() = Some(Box::new(OneShotResyncSub {
        gate: rx,
        recv_calls: recv_calls.clone(),
    }));
    let mut adapter = Adapter::new(fake.clone(), 1, "Mac".into()).unwrap();
    adapter.initialize().await.unwrap();
    attach(&mut adapter, "hid").await;
    assert_eq!(recv_message(&mut adapter).await["type"], "snapshot");
    assert_eq!(recv_message(&mut adapter).await["type"], "resized");

    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 1,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut adapter).await["type"], "result");

    // Prepare the replacement stream's queue BEFORE releasing upstream Resync.
    let recovered_queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(recovered_queue.clone())));
    *fake.bytes.lock().unwrap() = b"recovered-live".to_vec();
    tx.send(()).unwrap();

    // Must recover via Snapshot + closing Resized even while Hidden (NEVER Closed!).
    let snap = recv_message(&mut adapter).await;
    assert_eq!(snap["type"], "snapshot");
    let resized = recv_message(&mut adapter).await;
    assert_eq!(resized["type"], "resized");
    assert_eq!(recv_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 2);
    assert!(stream_queue(&adapter, "hid").lock().unwrap().hidden);

    // Immediately back in paused Hidden delivery: output is held/dropped with zero Output sent.
    push_test_frame(
        &recovered_queue,
        TerminalFrame::Output {
            seq: 1,
            bytes: b"stays-paused".to_vec().into(),
        },
    );
    wait_for_stream_queue(&adapter, "hid", |q| {
        q.frames.len() == 1 && q.bytes == b"stays-paused".len() + 64
    })
    .await;
    assert!(adapter.next_paced(true, false, 0).await.unwrap().is_none());

    // Subsequent Resized and genuine exit still surface immediately while hidden.
    push_test_frame(
        &recovered_queue,
        TerminalFrame::Resized {
            seq: 2,
            cols: 95,
            rows: 32,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        },
    );
    let ctrl = recv_message(&mut adapter).await;
    assert_eq!(ctrl["type"], "resized");
    assert_eq!(ctrl["cols"], 95);
    {
        let mut state = recovered_queue.state.lock().unwrap();
        state.1 = true;
        recovered_queue.ready.notify_one();
    }
    let closed = recv_message(&mut adapter).await;
    assert_eq!(closed["type"], "closed");
    assert_eq!(closed["reason"], "exited");

    // 2. Pre-demotion visible overflow (> 1 MiB while Visible, then demoted to Hidden before next_paced):
    //    recovers via stream.resync through closing Resized while Hidden, then re-pauses.
    let pre_fake = Arc::new(Fake::default());
    let pre_queue = Arc::new(TestQueue::default());
    *pre_fake.frames.lock().unwrap() = Some(Box::new(Frames(pre_queue.clone())));
    let mut pre_adapter = Adapter::new(pre_fake.clone(), 2, "Mac".into()).unwrap();
    pre_adapter.initialize().await.unwrap();
    attach(&mut pre_adapter, "pre").await;
    assert_eq!(recv_message(&mut pre_adapter).await["type"], "snapshot");
    assert_eq!(recv_message(&mut pre_adapter).await["type"], "resized");

    // Overflow MAX_MESSAGE_SIZE while still visible (priority_active == false).
    push_test_frame(
        &pre_queue,
        TerminalFrame::Output {
            seq: 1,
            bytes: vec![b'x'; MAX_MESSAGE_SIZE + 1].into(),
        },
    );
    wait_for_stream_queue(&pre_adapter, "pre", |q| q.subscription_lost).await;

    // Demote to Hidden BEFORE next_paced runs.
    let post_queue = Arc::new(TestQueue::default());
    *pre_fake.frames.lock().unwrap() = Some(Box::new(Frames(post_queue.clone())));
    pre_adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 2,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut pre_adapter).await["type"], "result");

    let snap2 = recv_message(&mut pre_adapter).await;
    assert_eq!(snap2["type"], "snapshot");
    let resized2 = recv_message(&mut pre_adapter).await;
    assert_eq!(resized2["type"], "resized");
    push_test_frame(
        &post_queue,
        TerminalFrame::Output {
            seq: 2,
            bytes: b"repaused-after-pre-overflow".to_vec().into(),
        },
    );
    wait_for_stream_queue(&pre_adapter, "pre", |q| {
        q.frames.len() == 1 && q.bytes == b"repaused-after-pre-overflow".len() + 64
    })
    .await;
    assert!(pre_adapter
        .next_paced(true, false, 0)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn hidden_resized_preserves_suppress_none_and_sequence_continuity_through_real_client_decoder(
) {
    // 1. Clean hidden Resized (no pending replay, no partial output, no queued output before Resized,
    //    !hidden_tail_dropped) preserves suppress_none_before_seq and keeps resumable clean history.
    let fake_clean = Arc::new(Fake::default());
    let mut clean_adapter = streaming(&fake_clean, &["c"]).await;
    clean_adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 1,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut clean_adapter).await["type"], "result");
    let initial_seq = clean_adapter.streams[0].seq;
    clean_adapter.streams[0].suppress_none_before_seq = Some(50);

    // Push a suppressed None resize behind clean output: suppressed resize must NOT drop clean tail!
    assert!(push_output(&clean_adapter, "c", b"clean-tail"));
    stream_queue(&clean_adapter, "c")
        .lock()
        .unwrap()
        .push(TerminalFrame::Resized {
            seq: 40,
            cols: 80,
            rows: 24,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::None,
        });
    assert!(clean_adapter
        .next_paced(true, false, 0)
        .await
        .unwrap()
        .is_none());
    {
        let q = stream_queue(&clean_adapter, "c");
        let q = q.lock().unwrap();
        assert!(!q.hidden_tail_dropped);
        assert!(q.resumable);
        assert_eq!(q.frames.len(), 1, "suppressed None resize was pruned");
    }

    // Now test two clean hidden geometry changes with NO queued Output:
    // both Resized frames must be emitted in exact order (never coalesced away) with history intact.
    let fake_clean2 = Arc::new(Fake::default());
    let mut clean_adapter2 = streaming(&fake_clean2, &["c2"]).await;
    clean_adapter2
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 1,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut clean_adapter2).await["type"], "result");
    let base_clean_seq = clean_adapter2.streams[0].seq;
    {
        let q = stream_queue(&clean_adapter2, "c2");
        let mut q = q.lock().unwrap();
        q.push(TerminalFrame::Resized {
            seq: 60,
            cols: 60,
            rows: 20,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        });
        q.push(TerminalFrame::Resized {
            seq: 61,
            cols: 100,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        });
    }
    let clean_resized1 = recv_message(&mut clean_adapter2).await;
    assert_eq!(clean_resized1["type"], "resized");
    assert_eq!(clean_resized1["seq"], base_clean_seq + 1);
    assert_eq!(clean_resized1["cols"], 60);
    assert_eq!(clean_resized1["rows"], 20);
    let clean_resized2 = recv_message(&mut clean_adapter2).await;
    assert_eq!(clean_resized2["type"], "resized");
    assert_eq!(clean_resized2["seq"], base_clean_seq + 2);
    assert_eq!(clean_resized2["cols"], 100);
    assert_eq!(clean_resized2["rows"], 30);
    {
        let q = stream_queue(&clean_adapter2, "c2");
        let q = q.lock().unwrap();
        assert!(!q.hidden_tail_dropped);
        assert!(q.resumable);
        assert_eq!(q.history.len(), 2);
    }
    assert_eq!(initial_seq, base_clean_seq);

    // [Resized, Output] (queued Output anywhere in Queue, even after Resized) must invalidate
    // the tail per Phase 2 §4, reject LingerStore, and force a snapshot resync on promotion.
    let fake_ro = Arc::new(Fake::default());
    let linger_ro = LingerStore::new();
    let mut ro_adapter = Adapter::with_linger(
        fake_ro.clone(),
        7,
        "Mac".into(),
        linger_ro.clone(),
        "fp-ro".into(),
        linger_ro.token("fp-ro"),
    )
    .unwrap();
    ro_adapter
        .request(request(serde_json::json!({
            "type": "attach", "id": 1, "session": "ro", "cols": 80, "rows": 24,
            "control": "take", "history": 2
        })))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut ro_adapter).await["type"], "result");
    assert_eq!(recv_message(&mut ro_adapter).await["type"], "snapshot");
    let ro_base_seq = recv_message(&mut ro_adapter).await["seq"].as_u64().unwrap();
    ro_adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 2,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut ro_adapter).await["type"], "result");
    {
        let q = stream_queue(&ro_adapter, "ro");
        let mut q = q.lock().unwrap();
        q.push(TerminalFrame::Resized {
            seq: 70,
            cols: 96,
            rows: 28,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        });
        q.push(TerminalFrame::Output {
            seq: 71,
            bytes: b"after-resize".to_vec().into(),
        });
    }
    let ro_resized = recv_message(&mut ro_adapter).await;
    assert_eq!(ro_resized["type"], "resized");
    assert_eq!(ro_resized["seq"], ro_base_seq + 1);
    assert_eq!(ro_resized["cols"], 96);
    assert_eq!(ro_resized["rows"], 28);
    {
        let q = stream_queue(&ro_adapter, "ro");
        let q = q.lock().unwrap();
        assert!(q.hidden_tail_dropped);
        assert!(!q.resumable);
        assert!(q.history.is_empty());
        assert!(q.frames.is_empty());
    }
    // Verify promotion triggers deferred Snapshot resync rather than clean-tail flush.
    ro_adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 3,
            focused: vec!["ro".into()],
            visible: vec!["ro".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut ro_adapter).await["type"], "result");
    assert_eq!(recv_message(&mut ro_adapter).await["type"], "snapshot");
    assert_eq!(recv_message(&mut ro_adapter).await["type"], "resized");
    assert_eq!(fake_ro.snapshots.load(Ordering::Relaxed), 2);
    // Also verify [Resized, Output] while hidden cannot park in LingerStore.
    ro_adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 4,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut ro_adapter).await["type"], "result");
    {
        let q = stream_queue(&ro_adapter, "ro");
        let mut q = q.lock().unwrap();
        q.push(TerminalFrame::Resized {
            seq: 72,
            cols: 100,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        });
        q.push(TerminalFrame::Output {
            seq: 73,
            bytes: b"after-resize-2".to_vec().into(),
        });
    }
    assert_eq!(recv_message(&mut ro_adapter).await["type"], "resized");
    drop(ro_adapter);
    assert!(
        !linger_ro.contains("fp-ro", "ro"),
        "[Resized, Output] while hidden must invalidate tail and refuse LingerStore parking"
    );

    // 2. Real client decoder sequence continuity:
    //    resume behind head (seq = 12, replay_next_seq = 11) -> rapid hidden Resized frames
    //    coalesce and emit seq = 11 (invalidating old history, ZERO client route disconnect) ->
    //    promotion recovers cleanly via deferred Snapshot + closing Resized!
    let fake = Arc::new(Fake::default());
    let queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
    let linger = LingerStore::new();
    let mut decoder = crate::remote::TestClientDecoder::new().await;

    let mut ch1 = Adapter::with_linger(
        fake.clone(),
        1,
        "Mac".into(),
        linger.clone(),
        "fp-seq".into(),
        linger.token("fp-seq"),
    )
    .unwrap();
    let (attach_msg, attach_rx) = decoder.attach("a");
    ch1.request(attach_msg).await.unwrap();
    let res1: HostMessage = serde_json::from_value(recv_message(&mut ch1).await).unwrap();
    decoder.receive(res1).unwrap();
    let snap1: HostMessage = serde_json::from_value(recv_message(&mut ch1).await).unwrap();
    decoder.receive(snap1).unwrap();
    let resized1: HostMessage = serde_json::from_value(recv_message(&mut ch1).await).unwrap();
    let HostMessage::Resized(ref r1) = resized1 else {
        panic!("expected initial resized");
    };
    assert_eq!(r1.seq, 10);
    decoder.receive(resized1).unwrap();
    let mut client_attachment = attach_rx.await.unwrap().unwrap();

    // Host emits Output(11) and Output(12) on ch1, but client never receives them (lost in flight).
    for (frame_seq, payload) in [(1u64, b"msg-11".as_slice()), (2, b"msg-12")] {
        push_test_frame(
            &queue,
            TerminalFrame::Output {
                seq: frame_seq,
                bytes: payload.to_vec().into(),
            },
        );
        wait_for_stream_queue(&ch1, "a", |q| q.bytes >= payload.len() + 64).await;
        ch1.streams[0].last_output = None;
        let out = recv_message(&mut ch1).await;
        assert_eq!(out["type"], "output");
        assert_eq!(out["seq"], 10 + frame_seq);
    }
    assert_eq!(ch1.streams[0].seq, 12);

    // Drop ch1 -> parks in LingerStore with seq = 12 while client is still at seq = 10.
    drop(ch1);
    assert!(linger.contains("fp-seq", "a"));

    // Channel 2 marks "a" Hidden and sends real client reattach (carrying resume: 10).
    let mut ch2 = Adapter::with_linger(
        fake.clone(),
        2,
        "Mac".into(),
        linger.clone(),
        "fp-seq".into(),
        linger.token("fp-seq"),
    )
    .unwrap();
    ch2.request(ClientMessage::StreamPriority(StreamPriorityRequest {
        id: 1,
        focused: vec!["other".into()],
        visible: vec!["other".into()],
    }))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch2).await["type"], "result");

    let reattach_msg = decoder.disconnect_and_reattach().await;
    ch2.request(reattach_msg).await.unwrap();
    let resume_res: HostMessage = serde_json::from_value(recv_message(&mut ch2).await).unwrap();
    assert_eq!(
        serde_json::to_value(&resume_res).unwrap()["result"],
        serde_json::json!({"resumed": true})
    );
    decoder.receive(resume_res).unwrap();
    assert_eq!(ch2.streams[0].seq, 12);
    assert_eq!(ch2.streams[0].replay_next_seq, 11);
    assert!(ch2.next_paced(true, false, 0).await.unwrap().is_none());

    // Push two rapid hidden Resized frames while behind head (seq = 12, replay_next_seq = 11).
    push_test_frame(
        &queue,
        TerminalFrame::Resized {
            seq: 20,
            cols: 90,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        },
    );
    push_test_frame(
        &queue,
        TerminalFrame::Resized {
            seq: 21,
            cols: 120,
            rows: 40,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Browser {
                channel: 99,
                name: "iPhone".into(),
            },
        },
    );
    wait_for_stream_queue(&ch2, "a", |q| q.frames.len() >= 2).await;

    let hidden_r: HostMessage = serde_json::from_value(recv_message(&mut ch2).await).unwrap();
    let HostMessage::Resized(ref hr) = hidden_r else {
        panic!("expected coalesced hidden Resized, got {hidden_r:?}");
    };
    assert_eq!(
        hr.seq, 11,
        "abandoned replay must assign next_seq = replay_next_seq (11), not 13"
    );
    assert_eq!((hr.cols, hr.rows), (120, 40));
    assert_eq!(
        hr.controller,
        Controller::Browser {
            name: "iPhone".into()
        }
    );
    assert_eq!(ch2.streams[0].seq, 11);
    assert_eq!(ch2.streams[0].replay_next_seq, 12);
    {
        let q = stream_queue(&ch2, "a");
        let q = q.lock().unwrap();
        assert!(q.hidden_tail_dropped);
        assert!(!q.resumable);
        assert!(q.history.is_empty());
    }

    // Real client decoder MUST accept seq = 11 with zero route disconnect!
    decoder
        .receive(hidden_r)
        .expect("real client decoder must accept coalesced hidden Resized at seq = 11");
    let client_frame = client_attachment.frames.recv().unwrap();
    assert!(matches!(
        client_frame,
        TerminalFrame::Resized {
            seq: 11,
            cols: 120,
            rows: 40,
            ..
        }
    ));

    // A second hidden Resized increments cleanly to seq = 12 and is accepted by real decoder.
    push_test_frame(
        &queue,
        TerminalFrame::Resized {
            seq: 22,
            cols: 120,
            rows: 40,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        },
    );
    let hidden_r2: HostMessage = serde_json::from_value(recv_message(&mut ch2).await).unwrap();
    let HostMessage::Resized(ref hr2) = hidden_r2 else {
        panic!("expected second hidden Resized");
    };
    assert_eq!(hr2.seq, 12);
    decoder
        .receive(hidden_r2)
        .expect("real client decoder must accept second hidden Resized at seq = 12");
    assert!(matches!(
        client_attachment.frames.recv().unwrap(),
        TerminalFrame::Resized { seq: 12, .. }
    ));

    // Promote "a" to Focused: deferred Snapshot + closing Resized resets client cleanly!
    let promoted_queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(promoted_queue.clone())));
    *fake.bytes.lock().unwrap() = b"promoted-screen".to_vec();
    ch2.request(ClientMessage::StreamPriority(StreamPriorityRequest {
        id: 2,
        focused: vec!["a".into()],
        visible: vec!["a".into()],
    }))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch2).await["type"], "result");

    let snap2: HostMessage = serde_json::from_value(recv_message(&mut ch2).await).unwrap();
    let HostMessage::Snapshot(ref s2) = snap2 else {
        panic!("expected promotion Snapshot, got {snap2:?}");
    };
    assert!(s2.seq > 12);
    let snap2_seq = s2.seq;
    decoder
        .receive(snap2)
        .expect("real client decoder accepts promotion Snapshot");
    let closing2: HostMessage = serde_json::from_value(recv_message(&mut ch2).await).unwrap();
    let HostMessage::Resized(ref c2) = closing2 else {
        panic!("expected promotion closing Resized");
    };
    assert_eq!(c2.seq, snap2_seq);
    decoder
        .receive(closing2)
        .expect("real client decoder accepts promotion closing Resized");
    assert!(matches!(
        client_attachment.frames.recv().unwrap(),
        TerminalFrame::Resync
    ));

    // Subsequent live output continues monotonically at snap2_seq + 1.
    push_test_frame(
        &promoted_queue,
        TerminalFrame::Output {
            seq: 30,
            bytes: b"live-again".to_vec().into(),
        },
    );
    let live: HostMessage = serde_json::from_value(recv_message(&mut ch2).await).unwrap();
    let HostMessage::Output(ref out) = live else {
        panic!("expected live Output after promotion");
    };
    assert_eq!(out.seq, snap2_seq + 1);
    decoder
        .receive(live)
        .expect("real client decoder accepts post-promotion Output");
}

#[tokio::test]
async fn hidden_linger_store_resumes_clean_tail_and_falls_back_to_snapshot_after_overflow_or_subscription_lost(
) {
    // 1. Clean-tail Hidden stream (<= 64 KiB, !hidden_tail_dropped && !subscription_lost) parks
    //    in LingerStore and resumes cleanly with zero snapshot.
    let fake = Arc::new(Fake::default());
    let queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
    let linger = LingerStore::new();

    let mut ch1 = Adapter::with_linger(
        fake.clone(),
        1,
        "Mac".into(),
        linger.clone(),
        "fp-clean".into(),
        linger.token("fp-clean"),
    )
    .unwrap();
    ch1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "h-clean", "cols": 80, "rows": 24,
        "control": "take", "history": 2
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch1).await["type"], "result");
    assert_eq!(recv_message(&mut ch1).await["type"], "snapshot");
    let base_seq = recv_message(&mut ch1).await["seq"].as_u64().unwrap();

    ch1.request(ClientMessage::StreamPriority(StreamPriorityRequest {
        id: 2,
        focused: vec!["other".into()],
        visible: vec!["other".into()],
    }))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch1).await["type"], "result");

    push_test_frame(
        &queue,
        TerminalFrame::Output {
            seq: 1,
            bytes: b"hidden-clean-tail".to_vec().into(),
        },
    );
    wait_for_stream_queue(&ch1, "h-clean", |q| {
        q.frames.len() == 1 && q.bytes == b"hidden-clean-tail".len() + 64
    })
    .await;
    assert!(ch1.next_paced(true, false, 0).await.unwrap().is_none());

    drop(ch1);
    assert!(
        linger.contains("fp-clean", "h-clean"),
        "clean-tail hidden stream must park in LingerStore"
    );

    let mut ch2 = Adapter::with_linger(
        fake.clone(),
        2,
        "Mac".into(),
        linger.clone(),
        "fp-clean".into(),
        linger.token("fp-clean"),
    )
    .unwrap();
    ch2.request(request(serde_json::json!({
        "type": "attach", "id": 3, "session": "h-clean", "cols": 80, "rows": 24,
        "control": "ifFree", "history": 2, "resume": base_seq
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":3,"result":{"resumed":true}})
    );
    let tail = recv_message(&mut ch2).await;
    assert_eq!(tail["type"], "output");
    assert_eq!(
        serde_json::from_value::<TerminalBytes>(tail["data"].clone())
            .unwrap()
            .0,
        b"hidden-clean-tail"
    );
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 1);

    // 2. Overflowed (hidden_tail_dropped == true) and subscription_lost Hidden streams return
    //    None from enter_linger and fall back cleanly to a fresh attach snapshot on reconnect.
    for reason in ["hidden_tail_dropped", "subscription_lost"] {
        let fake_fb = Arc::new(Fake::default());
        let queue_fb = Arc::new(TestQueue::default());
        *fake_fb.frames.lock().unwrap() = Some(Box::new(Frames(queue_fb.clone())));
        let linger_fb = LingerStore::new();

        let mut c1 = Adapter::with_linger(
            fake_fb.clone(),
            10,
            "Mac".into(),
            linger_fb.clone(),
            "fp-fb".into(),
            linger_fb.token("fp-fb"),
        )
        .unwrap();
        c1.request(request(serde_json::json!({
            "type": "attach", "id": 1, "session": reason, "cols": 80, "rows": 24,
            "control": "take", "history": 2
        })))
        .await
        .unwrap();
        assert_eq!(recv_message(&mut c1).await["type"], "result");
        assert_eq!(recv_message(&mut c1).await["type"], "snapshot");
        let seq1 = recv_message(&mut c1).await["seq"].as_u64().unwrap();

        c1.request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 2,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
        assert_eq!(recv_message(&mut c1).await["type"], "result");

        if reason == "hidden_tail_dropped" {
            for i in 0..6u64 {
                push_test_frame(
                    &queue_fb,
                    TerminalFrame::Output {
                        seq: 1 + i,
                        bytes: vec![b'z'; 16 * 1024].into(),
                    },
                );
            }
            wait_for_stream_queue(&c1, reason, |q| q.hidden_tail_dropped).await;
        } else {
            push_test_frame(&queue_fb, TerminalFrame::Resync);
            wait_for_stream_queue(&c1, reason, |q| q.subscription_lost).await;
        }

        drop(c1);
        assert!(
            !linger_fb.contains("fp-fb", reason),
            "{reason} hidden stream must return None from enter_linger"
        );

        let mut c2 = Adapter::with_linger(
            fake_fb.clone(),
            11,
            "Mac".into(),
            linger_fb.clone(),
            "fp-fb".into(),
            linger_fb.token("fp-fb"),
        )
        .unwrap();
        c2.request(request(serde_json::json!({
            "type": "attach", "id": 3, "session": reason, "cols": 80, "rows": 24,
            "control": "ifFree", "history": 2, "resume": seq1
        })))
        .await
        .unwrap();
        assert_eq!(
            recv_message(&mut c2).await,
            serde_json::json!({"type":"result","id":3,"result":null})
        );
        assert_eq!(recv_message(&mut c2).await["type"], "snapshot");
        assert_eq!(recv_message(&mut c2).await["type"], "resized");
        assert_eq!(fake_fb.snapshots.load(Ordering::Relaxed), 2);
    }
}

#[tokio::test]
async fn attachment_fetch_worker_is_isolated_from_actions_and_terminals() {
    let fake = Arc::new(Fake::default());
    fake.requests_enabled.store(true, Ordering::Relaxed);
    let mut adapter = Adapter::new(fake.clone(), 42, "mac".into()).unwrap();
    attach(&mut adapter, "s1").await;
    // Drain snapshot + closing resized from attach.
    assert_eq!(next_non_overview(&mut adapter).await["type"], "snapshot");
    assert_eq!(next_non_overview(&mut adapter).await["type"], "resized");

    // 1. Block ActionRequest on the action worker; attachmentFetch must still reply immediately.
    let (action_tx, action_rx) = std::sync::mpsc::channel();
    let (action_started_tx, action_started_rx) = tokio::sync::oneshot::channel();
    *fake.request_gate.lock().unwrap() = Some(action_rx);
    *fake.request_started.lock().unwrap() = Some(action_started_tx);

    adapter
        .request(request(serde_json::json!({"type":"catalog","id":100})))
        .await
        .unwrap();
    action_started_rx.await.unwrap();

    adapter
        .request(request(serde_json::json!({
            "type": "attachmentFetch",
            "id": 101,
            "mission": "m1",
            "eventId": "e1",
            "index": 0,
            "variant": "thumbnail",
            "offset": 0
        })))
        .await
        .unwrap();
    let fetch_reply = next_non_overview(&mut adapter).await;
    assert_eq!(fetch_reply["type"], "result");
    assert_eq!(fetch_reply["id"], 101);
    assert_eq!(fetch_reply["result"]["totalBytes"], 4);

    action_tx.send(()).unwrap();
    let action_reply = next_non_overview(&mut adapter).await;
    assert_eq!(action_reply["type"], "result");
    assert_eq!(action_reply["id"], 100);

    // 2. Block attachmentFetch on its worker; Ping, ActionRequest, and terminal Input must reply immediately.
    let (fetch_tx, fetch_rx) = std::sync::mpsc::channel();
    let (fetch_started_tx, fetch_started_rx) = tokio::sync::oneshot::channel();
    *fake.attachment_fetch_gate.lock().unwrap() = Some(fetch_rx);
    *fake.attachment_fetch_started.lock().unwrap() = Some(fetch_started_tx);

    adapter
        .request(request(serde_json::json!({
            "type": "attachmentFetch",
            "id": 200,
            "mission": "m1",
            "eventId": "e1",
            "index": 0,
            "variant": "original",
            "offset": 0
        })))
        .await
        .unwrap();
    fetch_started_rx.await.unwrap();

    adapter
        .request(request(serde_json::json!({"type":"ping","id":201})))
        .await
        .unwrap();
    let pong = next_non_overview(&mut adapter).await;
    assert_eq!(pong["type"], "pong");
    assert_eq!(pong["id"], 201);

    adapter
        .request(request(serde_json::json!({"type":"catalog","id":202})))
        .await
        .unwrap();
    let cat = next_non_overview(&mut adapter).await;
    assert_eq!(cat["type"], "result");
    assert_eq!(cat["id"], 202);

    adapter
        .request(request(serde_json::json!({
            "type": "input",
            "id": 203,
            "session": "s1",
            "data": base64::engine::general_purpose::STANDARD.encode(b"hi")
        })))
        .await
        .unwrap();
    let input_reply = next_non_overview(&mut adapter).await;
    assert_eq!(input_reply["type"], "result");
    assert_eq!(input_reply["id"], 203);

    fetch_tx.send(()).unwrap();
    let unblocked = next_non_overview(&mut adapter).await;
    assert_eq!(unblocked["type"], "result");
    assert_eq!(unblocked["id"], 200);
}

#[tokio::test]
async fn attachment_fetch_host_limit_is_shared_across_channels_without_blocking_actions() {
    let fake = Arc::new(Fake::default());
    fake.requests_enabled.store(true, Ordering::Relaxed);
    let mut a1 = Adapter::new(fake.clone(), 42, "mac".into()).unwrap();
    let mut a2 = Adapter::new(fake.clone(), 43, "mac".into()).unwrap();

    // Fill all 3 host-wide attachmentFetch slots via channel 42.
    let mut started_rxs = Vec::new();
    let mut release_txs = Vec::new();
    for _ in 0..MAX_ATTACHMENT_FETCH_WORKERS {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        fake.attachment_fetch_gates
            .lock()
            .unwrap()
            .push_back((started_tx, release_rx));
        started_rxs.push(started_rx);
        release_txs.push(release_tx);
    }
    for i in 0..MAX_ATTACHMENT_FETCH_WORKERS {
        a1.request(request(serde_json::json!({
            "type": "attachmentFetch",
            "id": 100 + i as u64,
            "mission": "m1",
            "eventId": "e1",
            "index": i as u32,
            "variant": "original",
            "offset": 0
        })))
        .await
        .unwrap();
    }
    for rx in started_rxs {
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("slot must enter attachment_fetch")
            .unwrap();
    }
    assert_eq!(
        fake.attachment_fetch_calls.load(Ordering::SeqCst),
        MAX_ATTACHMENT_FETCH_WORKERS as u64
    );

    // A 4th attachmentFetch on a second channel must queue on the shared host semaphore
    // without consuming a worker or blocking Ping / ActionRequest on channel 43.
    a2.request(request(serde_json::json!({
        "type": "attachmentFetch",
        "id": 200,
        "mission": "m1",
        "eventId": "e1",
        "index": 3,
        "variant": "original",
        "offset": 0
    })))
    .await
    .unwrap();
    a2.request(request(serde_json::json!({"type":"ping","id":201})))
        .await
        .unwrap();
    a2.request(request(serde_json::json!({"type":"catalog","id":202})))
        .await
        .unwrap();

    let mut seen_a2 = Vec::new();
    for _ in 0..2 {
        let msg = next_non_overview(&mut a2).await;
        seen_a2.push((
            msg["type"].as_str().unwrap().to_owned(),
            msg["id"].as_u64().unwrap(),
        ));
    }
    assert!(seen_a2.contains(&("pong".into(), 201)));
    assert!(seen_a2.contains(&("result".into(), 202)));
    assert_eq!(
        fake.attachment_fetch_calls.load(Ordering::SeqCst),
        MAX_ATTACHMENT_FETCH_WORKERS as u64,
        "second channel must wait while all host-wide attachmentFetch slots are occupied"
    );

    // Releasing one slot on channel 42 wakes channel 43's queued fetch immediately.
    release_txs.remove(0).send(()).unwrap();
    let a1_done = next_non_overview(&mut a1).await;
    assert_eq!(a1_done["type"], "result");
    let a2_done = next_non_overview(&mut a2).await;
    assert_eq!(a2_done["type"], "result");
    assert_eq!(a2_done["id"], 200);
    assert_eq!(
        fake.attachment_fetch_calls.load(Ordering::SeqCst),
        MAX_ATTACHMENT_FETCH_WORKERS as u64 + 1
    );

    for tx in release_txs {
        tx.send(()).unwrap();
        let done = next_non_overview(&mut a1).await;
        assert_eq!(done["type"], "result");
    }
}

fn make_test_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let mut state = u64::from(seed)
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..(width * height) {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        pixels.push((state >> 24) as u8);
        pixels.push((state >> 32) as u8);
        pixels.push((state >> 40) as u8);
        pixels.push(255);
    }
    let frame = runner_terminal::kitty::validate_and_encode_static_graphics(
        runner_core::protocol::terminal::RawStaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: runner_core::protocol::terminal::RawStaticGraphicsOp::Image {
                image_id: 1,
                image_number: 0,
                format: runner_core::protocol::terminal::RawStaticImageFormat::Rgba,
                width,
                height,
                compression: runner_core::protocol::terminal::RawStaticCompression::None,
                data: pixels.into(),
                placement: None,
            },
        },
    )
    .expect("valid test png");
    let StaticGraphicsOp::PutImage { png, .. } = frame.op else {
        unreachable!();
    };
    png.to_vec()
}

#[tokio::test]
async fn companion_terminal_graphics_negotiation_chunking_validation_and_opt_out() {
    use runner_core::protocol::terminal::{
        RawStaticCompression, RawStaticGraphicsFrame, RawStaticGraphicsOp, RawStaticImageFormat,
    };

    assert!(FEATURES.contains(&TERMINAL_GRAPHICS_FEATURE));

    // 1. Declining ("none") and omitting `graphics` both produce `snapshot.graphics == false`
    //    and drop any graphics frames cleanly while preserving text.
    for attach_json in [
        serde_json::json!({
            "type": "attach", "id": 1, "session": "s1", "cols": 80, "rows": 24,
            "control": "take", "history": 2
        }),
        serde_json::json!({
            "type": "attach", "id": 1, "session": "s1", "cols": 80, "rows": 24,
            "control": "take", "history": 2, "graphics": "none"
        }),
    ] {
        let fake = Arc::new(Fake::default());
        let queue = Arc::new(TestQueue::default());
        *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
        let mut adapter = Adapter::new(fake, 1, "Mac".into()).unwrap();
        adapter.request(request(attach_json)).await.unwrap();
        assert_eq!(recv_message(&mut adapter).await["type"], "result");
        let snap = recv_message(&mut adapter).await;
        assert_eq!(snap["type"], "snapshot");
        assert!(snap.get("graphics").is_none());
        assert_eq!(recv_message(&mut adapter).await["type"], "resized");

        let small_png = make_test_png(2, 2, 1);
        push_test_frame(
            &queue,
            TerminalFrame::RawStaticGraphics {
                seq: 1,
                raw: RawStaticGraphicsFrame {
                    screen: TerminalScreen::Primary,
                    op: RawStaticGraphicsOp::Image {
                        image_id: 10,
                        image_number: 0,
                        format: RawStaticImageFormat::Png,
                        width: 0,
                        height: 0,
                        compression: RawStaticCompression::None,
                        data: small_png.into(),
                        placement: None,
                    },
                },
            },
        );
        push_test_frame(
            &queue,
            TerminalFrame::Output {
                seq: 2,
                bytes: b"plain-text".to_vec().into(),
            },
        );
        let msg = recv_message(&mut adapter).await;
        assert_eq!(msg["type"], "output");
        assert_eq!(
            serde_json::from_value::<TerminalBytes>(msg["data"].clone())
                .unwrap()
                .0,
            b"plain-text"
        );
    }

    // 2. Opting in (`graphics: "static"`) confirms `snapshot.graphics == true`, splits >32 KiB
    //    PNG across chunked `HostMessage::Graphics` messages with placement only on the final
    //    chunk, drops corrupt PNG off-PTY without disrupting text, and forwards Place + Delete.
    let fake = Arc::new(Fake::default());
    let queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
    let mut adapter = Adapter::new(fake, 1, "Mac".into()).unwrap();
    adapter
        .request(request(serde_json::json!({
            "type": "attach", "id": 1, "session": "s2", "cols": 80, "rows": 24,
            "control": "take", "history": 2, "graphics": "static"
        })))
        .await
        .unwrap();
    assert_eq!(recv_message(&mut adapter).await["type"], "result");
    let snap = recv_message(&mut adapter).await;
    assert_eq!(snap["type"], "snapshot");
    assert_eq!(snap["graphics"], true);
    let base_seq = recv_message(&mut adapter).await["seq"].as_u64().unwrap();

    // Uncompressed 100x100 RGBA PNG is ~40 KiB -> forces 2 chunks (> TERMINAL_CHUNK_SIZE = 32 KiB).
    let large_png = make_test_png(100, 100, 7);
    assert!(large_png.len() > TERMINAL_CHUNK_SIZE);

    push_test_frame(
        &queue,
        TerminalFrame::RawStaticGraphics {
            seq: 1,
            raw: RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Image {
                    image_id: 99,
                    image_number: 0,
                    format: RawStaticImageFormat::Png,
                    width: 0,
                    height: 0,
                    compression: RawStaticCompression::None,
                    data: b"not-a-valid-png".to_vec().into(),
                    placement: None,
                },
            },
        },
    );
    push_test_frame(
        &queue,
        TerminalFrame::RawStaticGraphics {
            seq: 2,
            raw: RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Image {
                    image_id: 49408,
                    image_number: 0,
                    format: RawStaticImageFormat::Png,
                    width: 0,
                    height: 0,
                    compression: RawStaticCompression::None,
                    data: large_png.clone().into(),
                    placement: Some(TerminalImagePlacement {
                        columns: 6,
                        rows: 3,
                        ..Default::default()
                    }),
                },
            },
        },
    );
    push_test_frame(
        &queue,
        TerminalFrame::RawStaticGraphics {
            seq: 3,
            raw: RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::ById {
                        image_id: 49408,
                        placement_id: 0,
                    },
                    free_data: false,
                },
            },
        },
    );
    push_test_frame(
        &queue,
        TerminalFrame::RawStaticGraphics {
            seq: 4,
            raw: RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Place {
                    image_id: 49408,
                    image_number: 0,
                    placement: TerminalImagePlacement {
                        columns: 6,
                        rows: 3,
                        ..Default::default()
                    },
                },
            },
        },
    );
    push_test_frame(
        &queue,
        TerminalFrame::Output {
            seq: 5,
            bytes: b"[Image #1]".to_vec().into(),
        },
    );

    // Corrupt PNG for explicit image_id 99 must emit an invalidation Delete so any prior
    // remote image 99 is cleared instead of staying stale.
    let inv_99: HostMessage = serde_json::from_value(recv_message(&mut adapter).await).unwrap();
    let mut seq = base_seq + 1;
    assert!(matches!(
        inv_99,
        HostMessage::Graphics(TerminalGraphics {
            seq: s,
            screen: TerminalScreen::Primary,
            op: TerminalGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::ById {
                    image_id: 99,
                    placement_id: 0,
                },
                free_data: true,
            },
            ..
        }) if s == seq
    ));

    let mut reassembled = Vec::new();
    let mut transfer_id = None;
    loop {
        let msg: HostMessage = serde_json::from_value(recv_message(&mut adapter).await).unwrap();
        let HostMessage::Graphics(gfx) = msg else {
            panic!("expected chunked Graphics message, got {msg:?}");
        };
        seq += 1;
        assert_eq!(gfx.seq, seq);
        let TerminalGraphicsOp::Image {
            transfer_id: tid,
            image_id,
            width,
            height,
            offset,
            total_bytes,
            more,
            data,
            placement,
            ..
        } = gfx.op
        else {
            panic!("expected Image op");
        };
        assert_eq!((image_id, width, height), (49408, 100, 100));
        assert_eq!(total_bytes as usize, large_png.len());
        assert_eq!(offset as usize, reassembled.len());
        assert!(data.0.len() <= TERMINAL_CHUNK_SIZE);
        match transfer_id {
            None => transfer_id = Some(tid),
            Some(prev) => assert_eq!(prev, tid),
        }
        reassembled.extend_from_slice(&data.0);
        if more {
            assert!(
                placement.is_none(),
                "placement must appear only on final chunk"
            );
        } else {
            assert_eq!(placement.map(|p| (p.columns, p.rows)), Some((6, 3)));
            break;
        }
    }
    assert_eq!(reassembled, large_png);

    let del: HostMessage = serde_json::from_value(recv_message(&mut adapter).await).unwrap();
    seq += 1;
    assert!(matches!(
        del,
        HostMessage::Graphics(TerminalGraphics {
            seq: s,
            op: TerminalGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::ById { image_id: 49408, placement_id: 0 },
                free_data: false,
            },
            ..
        }) if s == seq
    ));
    let place: HostMessage = serde_json::from_value(recv_message(&mut adapter).await).unwrap();
    seq += 1;
    assert!(matches!(
        place,
        HostMessage::Graphics(TerminalGraphics {
            seq: s,
            op: TerminalGraphicsOp::Place { image_id: 49408, .. },
            ..
        }) if s == seq
    ));
    let out: HostMessage = serde_json::from_value(recv_message(&mut adapter).await).unwrap();
    seq += 1;
    assert!(matches!(
        out,
        HostMessage::Output(Output { seq: s, ref data, .. }) if s == seq && data.0 == b"[Image #1]"
    ));
}

#[tokio::test]
async fn companion_terminal_graphics_coalesces_drops_under_pressure_and_handles_resume_boundaries()
{
    use runner_core::protocol::terminal::{StaticGraphicsFrame, StaticGraphicsOp};

    // 1. Coalescing + queue/rate pressure: repeated PutImage for the same ID coalesces; once
    //    rate/queue limits are exceeded, PutImage is dropped (with invalidation Delete and
    //    subsequent Place skipped) while Output text continues with no subscription_lost/Resync.
    let mut q = Queue {
        graphics: true,
        ..Queue::default()
    };
    let t0 = Instant::now();
    let img_a = make_test_png(32, 32, 1);
    let img_b = make_test_png(32, 32, 2);
    assert!(
        q.push_frame_at(
            TerminalFrame::Graphics {
                seq: 1,
                graphics: StaticGraphicsFrame {
                    screen: TerminalScreen::Primary,
                    op: StaticGraphicsOp::PutImage {
                        image_id: 42,
                        image_number: 0,
                        width: 32,
                        height: 32,
                        png: img_a.into(),
                        placement: None,
                    },
                },
            },
            t0,
        )
        .keep_reading
    );
    assert!(
        q.push_frame_at(
            TerminalFrame::Graphics {
                seq: 2,
                graphics: StaticGraphicsFrame {
                    screen: TerminalScreen::Primary,
                    op: StaticGraphicsOp::PutImage {
                        image_id: 42,
                        image_number: 0,
                        width: 32,
                        height: 32,
                        png: img_b.clone().into(),
                        placement: None,
                    },
                },
            },
            t0,
        )
        .keep_reading
    );
    assert_eq!(
        q.frames.len(),
        1,
        "superseded queued PutImage must coalesce"
    );

    // Exhaust the 2 MiB burst token bucket with large images at the same instant `t0`.
    let big_png = vec![0u8; 900 * 1024];
    for id in 100..105u32 {
        assert!(
            q.push_frame_at(
                TerminalFrame::Graphics {
                    seq: u64::from(id),
                    graphics: StaticGraphicsFrame {
                        screen: TerminalScreen::Primary,
                        op: StaticGraphicsOp::PutImage {
                            image_id: id,
                            image_number: 0,
                            width: 16,
                            height: 16,
                            png: big_png.clone().into(),
                            placement: None,
                        },
                    },
                },
                t0,
            )
            .keep_reading
        );
    }
    assert!(
        !q.subscription_lost,
        "graphics pressure must never trigger Resync"
    );
    assert!(
        q.graphics_bytes <= REMOTE_GRAPHICS_QUEUE_MAX_BYTES + 256,
        "queued graphics bytes must stay bounded"
    );
    assert!(
        q.dropped_image_ids
            .contains(&(TerminalScreen::Primary, 104)),
        "rate-limited image must be recorded as dropped"
    );
    let len_before_place = q.frames.len();
    q.push_frame_at(
        TerminalFrame::Graphics {
            seq: 200,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Place {
                    image_id: 104,
                    image_number: 0,
                    placement: Default::default(),
                },
            },
        },
        t0,
    );
    assert_eq!(
        q.frames.len(),
        len_before_place,
        "Place for a dropped image must be skipped"
    );
    assert!(
        q.push_frame_at(
            TerminalFrame::Output {
                seq: 201,
                bytes: b"still-alive".to_vec().into(),
            },
            t0,
        )
        .keep_reading
    );
    assert!(!q.subscription_lost);

    // Flood 300 Place/Delete control ops at the same instant `t0`: control ops must be
    // bounded by the rate/frame budget and collapse to a single ordered full-screen clear
    // instead of bypassing rate limits or silently losing delete state.
    for i in 0..300u64 {
        let op = if i % 2 == 0 {
            StaticGraphicsOp::Place {
                image_id: 42,
                image_number: 0,
                placement: Default::default(),
            }
        } else {
            StaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::AtCursor,
                free_data: false,
            }
        };
        assert!(
            q.push_frame_at(
                TerminalFrame::Graphics {
                    seq: 300 + i,
                    graphics: StaticGraphicsFrame {
                        screen: TerminalScreen::Primary,
                        op,
                    },
                },
                t0,
            )
            .keep_reading
        );
    }
    assert!(!q.subscription_lost);
    assert_eq!(
        q.graphics_frames, 1,
        "control-op saturation must collapse Primary graphics to one full-screen clear"
    );
    assert!(
        q.frames.iter().any(|f| matches!(
            f,
            TerminalFrame::Graphics {
                graphics: StaticGraphicsFrame {
                    screen: TerminalScreen::Primary,
                    op: StaticGraphicsOp::Delete {
                        selector: TerminalGraphicsDelete::IdRange {
                            first: 1,
                            last: u32::MAX,
                        },
                        free_data: true,
                    },
                },
                ..
            }
        )),
        "saturation must retain an ordered full-screen graphics clear"
    );
    assert!(
        q.frames.iter().any(|f| matches!(
            f,
            TerminalFrame::Output { bytes, .. } if bytes.as_slice() == b"still-alive"
        )),
        "queued text must survive graphics control saturation"
    );

    // Exact 2 MiB encoded PNG payload must fit a full 2 MiB burst bucket (payload bytes
    // charged separately from queue entry overhead).
    let mut exact_q = Queue {
        graphics: true,
        ..Queue::default()
    };
    assert!(
        exact_q
            .push_frame_at(
                TerminalFrame::Graphics {
                    seq: 1,
                    graphics: StaticGraphicsFrame {
                        screen: TerminalScreen::Primary,
                        op: StaticGraphicsOp::PutImage {
                            image_id: 500,
                            image_number: 0,
                            width: 16,
                            height: 16,
                            png: vec![0u8; REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES].into(),
                            placement: None,
                        },
                    },
                },
                t0,
            )
            .keep_reading
    );
    assert_eq!(exact_q.graphics_frames, 1);
    assert!(
        matches!(
            exact_q.frames.front(),
            Some(TerminalFrame::Graphics {
                graphics: StaticGraphicsFrame {
                    op: StaticGraphicsOp::PutImage { image_id: 500, .. },
                    ..
                },
                ..
            })
        ),
        "exact 2 MiB PNG payload must pass on a full rate bucket"
    );

    // Hidden and lingering queues must enforce the same graphics frame/rate admission
    // while keeping their smaller byte limits and recovery behavior.
    let mut hidden_q = Queue {
        graphics: true,
        hidden: true,
        ..Queue::default()
    };
    for i in 0..300u64 {
        let out = hidden_q.push_frame_at(
            TerminalFrame::Graphics {
                seq: i + 1,
                graphics: StaticGraphicsFrame {
                    screen: TerminalScreen::Primary,
                    op: StaticGraphicsOp::Place {
                        image_id: 42,
                        image_number: 0,
                        placement: Default::default(),
                    },
                },
            },
            t0,
        );
        assert!(out.keep_reading && !out.notify_ready);
    }
    assert!(!hidden_q.hidden_tail_dropped);
    assert_eq!(
        hidden_q.graphics_frames, 1,
        "hidden queue must cap graphics ops instead of buffering up to HIDDEN_BUFFER_LIMIT/64"
    );
    let over_hidden = hidden_q.push_frame_at(
        TerminalFrame::Graphics {
            seq: 400,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 43,
                    image_number: 0,
                    width: 8,
                    height: 8,
                    png: vec![0u8; HIDDEN_BUFFER_LIMIT + 1024].into(),
                    placement: None,
                },
            },
        },
        t0,
    );
    assert!(over_hidden.keep_reading && !over_hidden.notify_ready);
    assert!(
        hidden_q.hidden_tail_dropped,
        "hidden graphics exceeding HIDDEN_BUFFER_LIMIT must still drop hidden tail"
    );

    let mut linger_q = Queue {
        graphics: true,
        lingering: true,
        resumable: true,
        ..Queue::default()
    };
    for i in 0..300u64 {
        assert!(
            linger_q
                .push_frame_at(
                    TerminalFrame::Graphics {
                        seq: i + 1,
                        graphics: StaticGraphicsFrame {
                            screen: TerminalScreen::Primary,
                            op: StaticGraphicsOp::Place {
                                image_id: 42,
                                image_number: 0,
                                placement: Default::default(),
                            },
                        },
                    },
                    t0,
                )
                .keep_reading
        );
    }
    assert!(!linger_q.subscription_lost && linger_q.resumable);
    assert_eq!(
        linger_q.graphics_frames, 1,
        "lingering queue must cap graphics ops instead of buffering up to RESUME_BUFFER_SIZE/64"
    );
    let over_linger = linger_q.push_frame_at(
        TerminalFrame::Graphics {
            seq: 400,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 44,
                    image_number: 0,
                    width: 8,
                    height: 8,
                    png: vec![0u8; RESUME_BUFFER_SIZE + 1024].into(),
                    placement: None,
                },
            },
        },
        t0,
    );
    assert!(!over_linger.keep_reading);
    assert!(
        linger_q.subscription_lost && !linger_q.resumable,
        "lingering graphics exceeding RESUME_BUFFER_SIZE must still force fresh snapshot"
    );

    // 2. Linger resume: matching `graphics: "static"` resumes in-place and replays buffered
    //    Graphics; mismatched `graphics` (none vs static) or disconnecting mid-chunked-image
    //    falls back cleanly to a fresh snapshot.
    let fake = Arc::new(Fake::default());
    let queue = Arc::new(TestQueue::default());
    *fake.frames.lock().unwrap() = Some(Box::new(Frames(queue.clone())));
    let linger = LingerStore::new();

    let mut ch1 = Adapter::with_linger(
        fake.clone(),
        1,
        "Mac".into(),
        linger.clone(),
        "fp-gfx".into(),
        linger.token("fp-gfx"),
    )
    .unwrap();
    ch1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "s-gfx", "cols": 80, "rows": 24,
        "control": "take", "history": 2, "graphics": "static"
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut ch1).await["type"], "result");
    assert_eq!(recv_message(&mut ch1).await["graphics"], true);
    let base_seq = recv_message(&mut ch1).await["seq"].as_u64().unwrap();

    let small_png = make_test_png(2, 2, 3);
    push_test_frame(
        &queue,
        TerminalFrame::Graphics {
            seq: 1,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 7,
                    image_number: 0,
                    width: 2,
                    height: 2,
                    png: small_png.clone().into(),
                    placement: None,
                },
            },
        },
    );
    let sent_gfx = recv_message(&mut ch1).await;
    assert_eq!(sent_gfx["type"], "graphics");
    let gfx_seq = sent_gfx["seq"].as_u64().unwrap();
    assert_eq!(gfx_seq, base_seq + 1);

    // Disconnect cleanly after complete image and reconnect with matching `graphics: "static"`
    // from `base_seq`: replays the complete Graphics message in place without a new snapshot.
    drop(ch1);
    assert!(linger.contains("fp-gfx", "s-gfx"));
    let mut ch2 = Adapter::with_linger(
        fake.clone(),
        2,
        "Mac".into(),
        linger.clone(),
        "fp-gfx".into(),
        linger.token("fp-gfx"),
    )
    .unwrap();
    ch2.request(request(serde_json::json!({
        "type": "attach", "id": 2, "session": "s-gfx", "cols": 80, "rows": 24,
        "control": "ifFree", "history": 2, "resume": base_seq, "graphics": "static"
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch2).await,
        serde_json::json!({"type":"result","id":2,"result":{"resumed":true}})
    );
    let replayed = recv_message(&mut ch2).await;
    assert_eq!(replayed["type"], "graphics");
    assert_eq!(replayed["seq"], gfx_seq);
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 1);

    // Disconnect again, reconnect with `graphics: "none"` -> mode mismatch forces fresh snapshot!
    drop(ch2);
    let mut ch3 = Adapter::with_linger(
        fake.clone(),
        3,
        "Mac".into(),
        linger.clone(),
        "fp-gfx".into(),
        linger.token("fp-gfx"),
    )
    .unwrap();
    ch3.request(request(serde_json::json!({
        "type": "attach", "id": 3, "session": "s-gfx", "cols": 80, "rows": 24,
        "control": "ifFree", "history": 2, "resume": gfx_seq, "graphics": "none"
    })))
    .await
    .unwrap();
    assert_eq!(
        recv_message(&mut ch3).await,
        serde_json::json!({"type":"result","id":3,"result":null})
    );
    let fresh_snap = recv_message(&mut ch3).await;
    assert_eq!(fresh_snap["type"], "snapshot");
    assert!(fresh_snap.get("graphics").is_none());
    assert_eq!(fake.snapshots.load(Ordering::Relaxed), 2);
    drop(ch3);

    // 3. Disconnecting mid-chunked-image (`graphics_upload.is_some()`) refuses linger so
    //    reconnect gets a fresh snapshot instead of resuming mid-upload.
    let fake_mid = Arc::new(Fake::default());
    let queue_mid = Arc::new(TestQueue::default());
    *fake_mid.frames.lock().unwrap() = Some(Box::new(Frames(queue_mid.clone())));
    let linger_mid = LingerStore::new();
    let mut cm1 = Adapter::with_linger(
        fake_mid.clone(),
        10,
        "Mac".into(),
        linger_mid.clone(),
        "fp-mid".into(),
        linger_mid.token("fp-mid"),
    )
    .unwrap();
    cm1.request(request(serde_json::json!({
        "type": "attach", "id": 1, "session": "s-mid", "cols": 80, "rows": 24,
        "control": "take", "history": 2, "graphics": "static"
    })))
    .await
    .unwrap();
    assert_eq!(recv_message(&mut cm1).await["type"], "result");
    assert_eq!(recv_message(&mut cm1).await["type"], "snapshot");
    assert_eq!(recv_message(&mut cm1).await["type"], "resized");

    let large_png = make_test_png(100, 100, 9);
    assert!(large_png.len() > TERMINAL_CHUNK_SIZE);
    push_test_frame(
        &queue_mid,
        TerminalFrame::Graphics {
            seq: 1,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 55,
                    image_number: 0,
                    width: 100,
                    height: 100,
                    png: large_png.into(),
                    placement: None,
                },
            },
        },
    );
    let chunk1 = recv_message(&mut cm1).await;
    assert_eq!(chunk1["type"], "graphics");
    assert_eq!(chunk1["more"], true);
    drop(cm1);
    assert!(
        !linger_mid.contains("fp-mid", "s-mid"),
        "disconnecting mid-chunked-image must refuse linger"
    );
}

#[test]
fn companion_terminal_graphics_preserves_kitty_unplaced_delete_all_and_image_number_semantics() {
    use runner_core::protocol::terminal::{
        FrameSink, SnapshotFormat, StaticGraphicsFrame, StaticGraphicsOp, TerminalAttachment,
        TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{
        ClientError, DaemonClient, EventError, EventSubscription, Request, Response, Transport,
    };
    use std::sync::Mutex as StdMutex;

    struct ClosedEvents;
    impl EventSubscription for ClosedEvents {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = std::result::Result<
                            runner_core::protocol::ClientEvent,
                            EventError,
                        >,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(EventError::Closed) })
        }
    }
    type SharedSink = Arc<StdMutex<Option<FrameSink>>>;
    struct PushSub(SharedSink);
    impl TerminalSubscription for PushSub {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("push only"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, sink: FrameSink) -> bool {
            *self.0.lock().unwrap() = Some(sink);
            true
        }
    }
    struct SingleRemoteTransport {
        snapshot: StdMutex<Option<TerminalSnapshot>>,
        sink: SharedSink,
    }
    impl Transport for SingleRemoteTransport {
        fn call(&self, _request: Request) -> std::result::Result<Response, ClientError> {
            Err(ClientError::msg("unused"))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(ClosedEvents)
        }
        fn attach(&self, _id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: self.snapshot.lock().unwrap().take().unwrap(),
                frames: Box::new(PushSub(Arc::clone(&self.sink))),
            })
        }
    }

    let make_mirror = || {
        let sink: SharedSink = Arc::default();
        let transport = Arc::new(SingleRemoteTransport {
            snapshot: StdMutex::new(Some(TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: true,
                seq: 1,
                format: SnapshotFormat::Vt,
                unavailable: false,
                cols: 40,
                rows: 10,
                cell_width: 10,
                cell_height: 20,
                bytes: Vec::new(),
                title_stack: Vec::new(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
                activity: None,
                controller: Default::default(),
            })),
            sink: Arc::clone(&sink),
        });
        let mirror = runner_terminal::terminal::TerminalMirror::attach_remote(
            DaemonClient::new(transport),
            "kitty-semantics".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        (mirror, sink)
    };
    let send_all =
        |mirror: &runner_terminal::terminal::TerminalMirror, sink: &SharedSink, q: &mut Queue| {
            let mut last_seq = 1u64;
            while let Some(frame) = q.pop() {
                if let TerminalFrame::Graphics { seq, .. } = &frame {
                    last_seq = *seq;
                }
                let guard = sink.lock().unwrap();
                assert!(guard.as_ref().unwrap()(Some(frame)));
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            while mirror.output_activity().last_seq < last_seq {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for seq {last_seq}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };

    // 1. Transmit-only `a=t,i=10` -> `d=A` (`Delete::All, free_data: true`) -> `a=p,i=10`:
    //    `d=A` only acts on visible placements in Ghostty, so `PutImage(i=10, placement: None)`
    //    must NOT be coalesced away and the follow-up `a=p,i=10` must still render.
    let mut q1 = Queue {
        graphics: true,
        ..Queue::default()
    };
    let t0 = Instant::now();
    let png_a = make_test_png(2, 2, 11);
    q1.push_frame_at(
        TerminalFrame::Graphics {
            seq: 2,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 10,
                    image_number: 0,
                    width: 2,
                    height: 2,
                    png: png_a.into(),
                    placement: None,
                },
            },
        },
        t0,
    );
    q1.push_frame_at(
        TerminalFrame::Graphics {
            seq: 3,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::All,
                    free_data: true,
                },
            },
        },
        t0,
    );
    q1.push_frame_at(
        TerminalFrame::Graphics {
            seq: 4,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Place {
                    image_id: 10,
                    image_number: 0,
                    placement: TerminalImagePlacement {
                        columns: 2,
                        rows: 1,
                        ..Default::default()
                    },
                },
            },
        },
        t0,
    );
    assert_eq!(
        q1.frames.len(),
        3,
        "d=A must not coalesce an unplaced transmit-only image"
    );

    let (mirror1, sink1) = make_mirror();
    let _v1 = mirror1.view();
    send_all(&mirror1, &sink1, &mut q1);
    assert_eq!(
        mirror1.viewport_snapshot().image_placements().len(),
        1,
        "transmit-only image followed by d=A and a=p must still render"
    );
    assert_eq!(
        mirror1.viewport_snapshot().image_placements()[0].image_id,
        10
    );

    // 2. Two images sharing the same `I=5` (`image_number: 5`, `image_id: 0`), followed by
    //    `d=N,I=5` (`Delete::ByNumber, free_data: true`): Ghostty allocates distinct IDs for
    //    repeated `I=` and `d=N` deletes only the newest, so coalescing must keep both images
    //    ordered and the first `I=5` placement must survive `d=N,I=5`.
    let mut q2 = Queue {
        graphics: true,
        ..Queue::default()
    };
    let png_first = make_test_png(2, 2, 21);
    let png_second = make_test_png(2, 2, 22);
    q2.push_frame_at(
        TerminalFrame::Graphics {
            seq: 2,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 0,
                    image_number: 5,
                    width: 2,
                    height: 2,
                    png: png_first.into(),
                    placement: Some(TerminalImagePlacement {
                        columns: 2,
                        rows: 1,
                        ..Default::default()
                    }),
                },
            },
        },
        t0,
    );
    q2.push_frame_at(
        TerminalFrame::Graphics {
            seq: 3,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 0,
                    image_number: 5,
                    width: 2,
                    height: 2,
                    png: png_second.into(),
                    placement: Some(TerminalImagePlacement {
                        columns: 3,
                        rows: 2,
                        ..Default::default()
                    }),
                },
            },
        },
        t0,
    );
    q2.push_frame_at(
        TerminalFrame::Graphics {
            seq: 4,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::ByNumber {
                        image_number: 5,
                        placement_id: 0,
                    },
                    free_data: true,
                },
            },
        },
        t0,
    );
    assert_eq!(
        q2.frames.len(),
        3,
        "repeated image_number (I=) and d=N must remain ordered without coalescing"
    );

    let (mirror2, sink2) = make_mirror();
    let _v2 = mirror2.view();
    send_all(&mirror2, &sink2, &mut q2);
    let surviving = mirror2.viewport_snapshot();
    assert_eq!(
        surviving.image_placements().len(),
        1,
        "deleting newest I=5 must leave the earlier distinct I=5 image rendered"
    );
    assert_eq!(
        (
            surviving.image_placements()[0].grid_cols,
            surviving.image_placements()[0].grid_rows,
        ),
        (2, 1),
        "surviving placement must be the first 2x1 I=5 image, not the deleted 3x2 newest"
    );

    // 3. Lowercase `d=i,i=7` across an intervening `d=A`:
    //    `a=t,i=7` -> `a=p,i=7` -> `d=A` -> `d=i,i=7` -> `a=p,i=7`.
    //    `d=i` must stay ordered (never coalescing away the first `a=p`), so `d=A` frees
    //    visible `i=7` and the final `a=p,i=7` cannot revive the deleted photo.
    let mut q3 = Queue {
        graphics: true,
        ..Queue::default()
    };
    let png_7 = make_test_png(2, 2, 31);
    q3.push_frame_at(
        TerminalFrame::Graphics {
            seq: 2,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 7,
                    image_number: 0,
                    width: 2,
                    height: 2,
                    png: png_7.into(),
                    placement: None,
                },
            },
        },
        t0,
    );
    q3.push_frame_at(
        TerminalFrame::Graphics {
            seq: 3,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Place {
                    image_id: 7,
                    image_number: 0,
                    placement: TerminalImagePlacement {
                        columns: 2,
                        rows: 1,
                        ..Default::default()
                    },
                },
            },
        },
        t0,
    );
    q3.push_frame_at(
        TerminalFrame::Graphics {
            seq: 4,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::All,
                    free_data: true,
                },
            },
        },
        t0,
    );
    q3.push_frame_at(
        TerminalFrame::Graphics {
            seq: 5,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::ById {
                        image_id: 7,
                        placement_id: 0,
                    },
                    free_data: false,
                },
            },
        },
        t0,
    );
    q3.push_frame_at(
        TerminalFrame::Graphics {
            seq: 6,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Place {
                    image_id: 7,
                    image_number: 0,
                    placement: TerminalImagePlacement {
                        columns: 2,
                        rows: 1,
                        ..Default::default()
                    },
                },
            },
        },
        t0,
    );
    assert_eq!(
        q3.frames.len(),
        5,
        "lowercase d=i must remain ordered and never coalesce an earlier Place across d=A"
    );
    let (mirror3, sink3) = make_mirror();
    let _v3 = mirror3.view();
    send_all(&mirror3, &sink3, &mut q3);
    assert!(
        mirror3.viewport_snapshot().image_placements().is_empty(),
        "d=A must have freed i=7 while visible so final a=p,i=7 stays empty"
    );

    // 4. `d=R,y=7` (zero/omitted lower bound) deletes unplaced IDs 1..=7 while preserving ID 8.
    let mut q4 = Queue {
        graphics: true,
        ..Queue::default()
    };
    let png_r = make_test_png(2, 2, 41);
    for (seq, id) in [(2u64, 1u32), (3, 7), (4, 8)] {
        q4.push_frame_at(
            TerminalFrame::Graphics {
                seq,
                graphics: StaticGraphicsFrame {
                    screen: TerminalScreen::Primary,
                    op: StaticGraphicsOp::PutImage {
                        image_id: id,
                        image_number: 0,
                        width: 2,
                        height: 2,
                        png: png_r.clone().into(),
                        placement: None,
                    },
                },
            },
            t0,
        );
    }
    q4.push_frame_at(
        TerminalFrame::Graphics {
            seq: 5,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::IdRange { first: 0, last: 7 },
                    free_data: true,
                },
            },
        },
        t0,
    );
    for (seq, id) in [(6u64, 1u32), (7, 7), (8, 8)] {
        q4.push_frame_at(
            TerminalFrame::Graphics {
                seq,
                graphics: StaticGraphicsFrame {
                    screen: TerminalScreen::Primary,
                    op: StaticGraphicsOp::Place {
                        image_id: id,
                        image_number: 0,
                        placement: TerminalImagePlacement {
                            columns: 2,
                            rows: 1,
                            ..Default::default()
                        },
                    },
                },
            },
            t0,
        );
    }
    let (mirror4, sink4) = make_mirror();
    let _v4 = mirror4.view();
    send_all(&mirror4, &sink4, &mut q4);
    let snap4 = mirror4.viewport_snapshot();
    assert_eq!(snap4.image_placements().len(), 1);
    assert_eq!(
        snap4.image_placements()[0].image_id,
        8,
        "d=R,y=7 (first=0,last=7) must free unplaced IDs 1..=7 and keep ID 8"
    );
}
