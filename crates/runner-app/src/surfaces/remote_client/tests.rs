use super::workspace::Item;
use super::*;
use crate::toast::ToastTone;
use gpui::{EntityInputHandler, TestAppContext, VisualTestContext};
use runner_app::i18n::{testing::with_locale, Locale};
use runner_core::{
    companion::{Overview, Status},
    protocol::{
        terminal::{
            TerminalAttachment, TerminalController, TerminalFrame, TerminalSnapshot,
            TerminalSubscription,
        },
        ClientError, ClientEvent, EventError, EventSubscription, Request, Response, Transport,
    },
    remote::{
        DeviceKind, PairedDevice, RemoteAccount, RemoteState, RemoteStatus, RemoteTerminal,
        StopReason,
    },
};
use std::{
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Mutex,
    },
};

struct Events(futures::channel::mpsc::UnboundedReceiver<ClientEvent>);
impl EventSubscription for Events {
    fn recv(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Result<ClientEvent, EventError>> + Send + '_>> {
        Box::pin(async { self.0.next().await.ok_or(EventError::Closed) })
    }
}
struct Frames {
    rx: mpsc::Receiver<Result<TerminalFrame, ClientError>>,
    tx: mpsc::Sender<Result<TerminalFrame, ClientError>>,
    cancels: Arc<AtomicUsize>,
    entered: mpsc::Sender<()>,
}
impl TerminalSubscription for Frames {
    fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
        let _ = self.entered.send(());
        self.rx
            .recv()
            .unwrap_or_else(|_| Err(ClientError::msg("closed")))
    }
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        let tx = self.tx.clone();
        let cancels = self.cancels.clone();
        Arc::new(move || {
            cancels.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(Err(ClientError::msg("cancelled")));
        })
    }
}
type MarkViewedHook = Box<dyn FnMut(&Fake, &str) + Send>;
type ClaimHook = Box<dyn FnMut(&Fake) + Send>;

type InputSentSender = mpsc::Sender<(String, Vec<u8>)>;

pub(crate) struct Fake {
    base: runner_daemon::daemon::InProcessTransport,
    status: Mutex<RemoteStatus>,
    directory_calls: AtomicUsize,
    enrolls: AtomicUsize,
    pub(crate) computers: Mutex<Vec<Computer>>,
    overview: Mutex<Overview>,
    overviews: Mutex<HashMap<String, Overview>>,
    local_usage: Mutex<runner_core::protocol::usage::UsageSnapshot>,
    overview_calls: AtomicUsize,
    follow_push: AtomicBool,
    events: Mutex<Vec<futures::channel::mpsc::UnboundedSender<ClientEvent>>>,
    follows: Mutex<Vec<(String, bool)>>,
    pairs: AtomicUsize,
    pair_links: Mutex<Vec<runner_core::remote::Secret>>,
    pair_ops: Mutex<Vec<&'static str>>,
    refusal: Mutex<Option<String>>,
    attaches: Mutex<Vec<RemoteTerminal>>,
    pub(crate) input: Mutex<Vec<(String, Vec<u8>)>>,
    input_sent: Mutex<Option<InputSentSender>>,
    sizes: Mutex<Vec<(String, u16, u16)>>,
    takes: Mutex<Vec<(String, String, u16, u16)>>,
    window_takes: Mutex<Vec<String>>,
    claims: Mutex<Vec<(String, String, u16, u16)>>,
    frame_seq: AtomicUsize,
    on_claim: Mutex<Option<ClaimHook>>,
    controller: Mutex<TerminalController>,
    frame_senders: Mutex<Vec<mpsc::Sender<Result<TerminalFrame, ClientError>>>>,
    frame_entries: Mutex<Vec<mpsc::Receiver<()>>>,
    snapshot: Mutex<Vec<u8>>,
    fail_attach: AtomicBool,
    fail_input: AtomicBool,
    fail_take: AtomicBool,
    fail_claim: AtomicBool,
    fail_directory: AtomicBool,
    fail_follow_error: Mutex<Option<String>>,
    fail_overview_error: Mutex<Option<String>>,
    fail_overview_computers: Mutex<HashSet<String>>,
    overview_gates: Mutex<HashMap<String, mpsc::Receiver<()>>>,
    overview_started: Mutex<Option<mpsc::Sender<String>>>,
    directory_gate: Mutex<Option<mpsc::Receiver<()>>>,
    directory_started: Mutex<Option<mpsc::Sender<()>>>,
    action_gates: Mutex<HashMap<String, mpsc::Receiver<()>>>,
    action_started: Mutex<Option<mpsc::Sender<String>>>,
    cancels: Arc<AtomicUsize>,
    features: Mutex<Vec<String>>,
    action_requests: Mutex<Vec<(String, serde_json::Value)>>,
    local_requests: Mutex<Vec<std::mem::Discriminant<Request>>>,
    local_auth_calls: Mutex<Vec<&'static str>>,
    action_results:
        Mutex<HashMap<String, std::collections::VecDeque<Result<serde_json::Value, ClientError>>>>,
    on_mark_viewed: Mutex<Option<MarkViewedHook>>,
    model_session_removal: AtomicBool,
    upload_calls: Mutex<Vec<RecordedUploadCall>>,
    upload_gates: Mutex<std::collections::VecDeque<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    upload_results: Mutex<std::collections::VecDeque<Result<u32, ClientError>>>,
    mission_upload_calls: Mutex<Vec<RecordedMissionUploadCall>>,
    mission_upload_gates: Mutex<std::collections::VecDeque<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    mission_upload_results: Mutex<std::collections::VecDeque<Result<(), ClientError>>>,
    mission_upload_cancels: Mutex<Vec<String>>,
    attachment_fetch_calls: Mutex<Vec<RecordedAttachmentFetchCall>>,
    attachment_fetch_gates: Mutex<AttachmentFetchGateMap>,
    attachment_fetch_results: Mutex<AttachmentFetchResultMap>,
    attachment_save_calls: Mutex<Vec<RecordedAttachmentSaveCall>>,
    attachment_save_gates:
        Mutex<std::collections::VecDeque<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    attachment_save_results: Mutex<std::collections::VecDeque<Result<u64, ClientError>>>,
    attachment_cancels: Mutex<Vec<String>>,
    visibility_reports: Mutex<Vec<RecordedVisibilityReport>>,
}
type AttachmentFetchKey = (u32, runner_core::remote::RemoteAttachmentVariant);
type AttachmentFetchGateMap =
    HashMap<AttachmentFetchKey, std::collections::VecDeque<(mpsc::Sender<()>, mpsc::Receiver<()>)>>;
type AttachmentFetchResultMap = HashMap<
    AttachmentFetchKey,
    std::collections::VecDeque<Result<runner_core::remote::RemoteAttachmentFile, ClientError>>,
>;
type RecordedUploadCall = (String, String, Vec<(String, std::path::PathBuf, bool)>);
#[derive(Clone, Debug)]
pub(crate) struct RecordedMissionUploadCall {
    pub(crate) computer: String,
    pub(crate) mission: String,
    pub(crate) to: Vec<String>,
    pub(crate) text: String,
    pub(crate) files: Vec<(String, std::path::PathBuf, bool)>,
    pub(crate) op_id: String,
}
#[derive(Clone, Debug)]
pub(crate) struct RecordedAttachmentFetchCall {
    pub(crate) computer: String,
    pub(crate) mission: String,
    pub(crate) event_id: String,
    pub(crate) index: u32,
    pub(crate) variant: runner_core::remote::RemoteAttachmentVariant,
    pub(crate) op_id: String,
}
#[derive(Clone, Debug)]
pub(crate) struct RecordedAttachmentSaveCall {
    pub(crate) computer: String,
    pub(crate) mission: String,
    pub(crate) event_id: String,
    pub(crate) index: u32,
    pub(crate) dest_path: std::path::PathBuf,
    pub(crate) op_id: String,
}
type RecordedVisibilityReport = (String, Option<String>, Option<String>, Vec<String>);

impl Fake {
    fn model_action(
        &self,
        value: &serde_json::Value,
    ) -> Option<Result<serde_json::Value, ClientError>> {
        if !self.model_session_removal.load(Ordering::SeqCst) {
            return None;
        }
        use runner_core::companion::Pane;
        fn remove(pane: &mut Pane, id: &str) -> (bool, bool) {
            match pane {
                Pane::Leaf { session } => {
                    let changed = session.as_deref() == Some(id);
                    if changed {
                        *session = None;
                    }
                    (changed, session.is_some())
                }
                Pane::Split { a, b, .. } => {
                    let (changed_a, populated_a) = remove(a, id);
                    let (changed_b, populated_b) = remove(b, id);
                    (changed_a || changed_b, populated_a || populated_b)
                }
                Pane::Unknown(_) => panic!("session-removal fixture has an unknown pane"),
            }
        }
        let kind = value["type"].as_str()?;
        let mut overview = self.overview.lock().unwrap();
        match kind {
            "close" | "archive" if kind == "close" || value["target"]["kind"] == "session" => {
                let id = if kind == "close" {
                    value["session"].as_str().unwrap()
                } else {
                    value["target"]["id"].as_str().unwrap()
                };
                overview.sessions.remove(id);
                overview.tabs.retain_mut(|tab| {
                    let before = tab.shells.len();
                    tab.shells.retain(|shell| shell != id);
                    let (changed, populated) = remove(&mut tab.panes, id);
                    (!changed && before == tab.shells.len()) || populated || !tab.shells.is_empty()
                });
                Some(Ok(serde_json::Value::Null))
            }
            "archive" if value["target"]["kind"] == "tab" => {
                let id = value["target"]["id"].as_str().unwrap();
                if !overview.tabs.iter().any(|tab| tab.id == id) {
                    return Some(Err(ClientError::msg("No sidebar item has that id.")));
                }
                overview.tabs.retain(|tab| tab.id != id);
                Some(Ok(serde_json::Value::Null))
            }
            "archive" if value["target"]["kind"] == "mission" => {
                let id = value["target"]["id"].as_str().unwrap();
                overview.missions.retain(|mission| mission.id != id);
                Some(Ok(serde_json::Value::Null))
            }
            "layout" => {
                let id = value["target"]["id"].as_str().unwrap();
                let Some(tab) = overview.tabs.iter_mut().find(|tab| tab.id == id) else {
                    return Some(Err(ClientError::msg("No sidebar item has that id.")));
                };
                tab.panes = serde_json::from_value(value["panes"].clone()).unwrap();
                tab.shells = serde_json::from_value(value["shells"].clone()).unwrap();
                Some(Ok(serde_json::json!({"target":value["target"]})))
            }
            _ => None,
        }
    }
    pub(crate) fn set_features(&self, features: &[&str]) {
        *self.features.lock().unwrap() = features
            .iter()
            .map(|feature| (*feature).to_owned())
            .collect();
    }
    pub(crate) fn without_features(&self, omit: &[&str]) {
        self.features
            .lock()
            .unwrap()
            .retain(|feature| !omit.contains(&feature.as_str()));
    }
    pub(crate) fn set_fail_overview(&self, error: Option<&str>) {
        *self.fail_overview_error.lock().unwrap() = error.map(str::to_owned);
    }

    pub(crate) fn set_computer_offline(&self, computer: &str) {
        self.fail_overview_computers
            .lock()
            .unwrap()
            .insert(computer.to_owned());
    }

    pub(crate) fn queue_result(&self, kind: &str, result: Result<serde_json::Value, ClientError>) {
        self.action_results
            .lock()
            .unwrap()
            .entry(kind.into())
            .or_default()
            .push_back(result);
    }
    pub(crate) fn queue_mission_upload_result(&self, result: Result<(), ClientError>) {
        self.mission_upload_results
            .lock()
            .unwrap()
            .push_back(result);
    }
    pub(crate) fn gate_mission_upload(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        self.mission_upload_gates
            .lock()
            .unwrap()
            .push_back((entered_tx, release_rx));
        (entered_rx, release_tx)
    }
    pub(crate) fn mission_upload_calls(&self) -> Vec<RecordedMissionUploadCall> {
        self.mission_upload_calls.lock().unwrap().clone()
    }
    pub(crate) fn mission_upload_cancels(&self) -> Vec<String> {
        self.mission_upload_cancels.lock().unwrap().clone()
    }
    pub(crate) fn queue_attachment_fetch_result(
        &self,
        index: u32,
        variant: runner_core::remote::RemoteAttachmentVariant,
        result: Result<runner_core::remote::RemoteAttachmentFile, ClientError>,
    ) {
        self.attachment_fetch_results
            .lock()
            .unwrap()
            .entry((index, variant))
            .or_default()
            .push_back(result);
    }
    pub(crate) fn gate_attachment_fetch(
        &self,
        index: u32,
        variant: runner_core::remote::RemoteAttachmentVariant,
    ) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        self.attachment_fetch_gates
            .lock()
            .unwrap()
            .entry((index, variant))
            .or_default()
            .push_back((entered_tx, release_rx));
        (entered_rx, release_tx)
    }
    pub(crate) fn attachment_fetch_calls(&self) -> Vec<RecordedAttachmentFetchCall> {
        self.attachment_fetch_calls.lock().unwrap().clone()
    }
    pub(crate) fn queue_attachment_save_result(&self, result: Result<u64, ClientError>) {
        self.attachment_save_results
            .lock()
            .unwrap()
            .push_back(result);
    }
    pub(crate) fn gate_attachment_save(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        self.attachment_save_gates
            .lock()
            .unwrap()
            .push_back((entered_tx, release_rx));
        (entered_rx, release_tx)
    }
    pub(crate) fn attachment_save_calls(&self) -> Vec<RecordedAttachmentSaveCall> {
        self.attachment_save_calls.lock().unwrap().clone()
    }
    pub(crate) fn attachment_cancels(&self) -> Vec<String> {
        self.attachment_cancels.lock().unwrap().clone()
    }
    pub(crate) fn request_count(&self, kind: &str) -> usize {
        action_trace(self, kind).len()
    }
    pub(crate) fn overview_call_count(&self) -> usize {
        self.overview_calls.load(Ordering::SeqCst)
    }
    pub(crate) fn local_call_count(&self) -> usize {
        self.local_requests.lock().unwrap().len()
    }

    pub(crate) fn next_seq(&self) -> u64 {
        self.frame_seq.fetch_add(1, Ordering::SeqCst) as u64
    }

    pub(crate) fn attach_count(&self) -> usize {
        self.attaches.lock().unwrap().len()
    }

    pub(crate) fn set_overview(&self, data: Overview) {
        self.set_computer_overview("host", data);
    }

    pub(crate) fn set_computer_overview(&self, computer: &str, data: Overview) {
        *self.overview.lock().unwrap() = data.clone();
        self.emit(
            "remote/overview",
            serde_json::json!({"computer":computer, "overview":data}),
        );
    }

    pub(crate) fn set_per_computer_overview(&self, computer: &str, data: Overview) {
        self.overviews
            .lock()
            .unwrap()
            .insert(computer.to_owned(), data.clone());
        self.emit(
            "remote/overview",
            serde_json::json!({"computer":computer, "overview":data}),
        );
    }

    pub(crate) fn follows(&self) -> Vec<(String, bool)> {
        self.follows.lock().unwrap().clone()
    }

    pub(crate) fn clear_follows(&self) {
        self.follows.lock().unwrap().clear();
    }

    pub(crate) fn clear_action_requests(&self) {
        self.action_requests.lock().unwrap().clear();
    }

    pub(crate) fn action_requests_for(&self, computer: &str) -> Vec<serde_json::Value> {
        self.action_requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(host, _)| host == computer)
            .map(|(_, req)| req.clone())
            .collect()
    }

    pub(crate) fn gate_action(&self, kind: &str) -> (mpsc::Sender<()>, mpsc::Receiver<String>) {
        let (release_tx, release_rx) = mpsc::channel();
        let (started_tx, started_rx) = mpsc::channel();
        self.action_gates
            .lock()
            .unwrap()
            .insert(kind.to_owned(), release_rx);
        *self.action_started.lock().unwrap() = Some(started_tx);
        (release_tx, started_rx)
    }

    pub(crate) fn set_computers(&self, computers: Vec<Computer>) {
        *self.computers.lock().unwrap() = computers;
    }

    pub(crate) fn set_controller(&self, controller: TerminalController) {
        *self.controller.lock().unwrap() = controller;
    }

    fn overview_for(&self, computer: &str) -> Overview {
        self.overviews
            .lock()
            .unwrap()
            .get(computer)
            .cloned()
            .unwrap_or_else(|| self.overview.lock().unwrap().clone())
    }

    pub(crate) fn add_computer(&self, computer: Computer) {
        self.computers.lock().unwrap().push(computer);
    }
    fn client(self: &Arc<Self>) -> DaemonClient {
        DaemonClient::new(self.clone())
    }
    pub(crate) fn emit(&self, name: &str, payload: serde_json::Value) {
        let event = ClientEvent {
            name: name.into(),
            payload,
        };
        self.events
            .lock()
            .unwrap()
            .retain(|tx| tx.unbounded_send(event.clone()).is_ok());
    }
}
impl Transport for Fake {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        Ok(match request {
            Request::usage_snapshot {} => {
                Response::usage_snapshot(Ok(self.local_usage.lock().unwrap().clone()))
            }
            Request::remote_status {} => {
                Response::remote_status(Ok(self.status.lock().unwrap().clone()))
            }
            Request::remote_logout {} => {
                self.local_auth_calls.lock().unwrap().push("logout");
                *self.status.lock().unwrap() = RemoteStatus {
                    state: RemoteState::Off,
                    ..Default::default()
                };
                Response::remote_logout(Ok(runner_core::remote::RemoteLogout::Removed))
            }
            Request::remote_reset_identity {} => {
                self.local_auth_calls.lock().unwrap().push("reset");
                *self.status.lock().unwrap() = RemoteStatus {
                    state: RemoteState::Off,
                    ..Default::default()
                };
                Response::remote_reset_identity(Ok(runner_core::remote::RemoteTrust::default()))
            }
            Request::remote_enroll_start { .. } => {
                self.enrolls.fetch_add(1, Ordering::SeqCst);
                Response::remote_enroll_start(Err(ClientError::msg("test enrollment refused")))
            }
            Request::remote_computers {} => {
                self.directory_calls.fetch_add(1, Ordering::SeqCst);
                let gate = self.directory_gate.lock().unwrap().take();
                if let Some(gate) = gate {
                    if let Some(started) = self.directory_started.lock().unwrap().as_ref() {
                        started.send(()).unwrap();
                    }
                    gate.recv().unwrap();
                }
                Response::remote_computers(if self.fail_directory.load(Ordering::SeqCst) {
                    Err(ClientError::msg("test directory unavailable"))
                } else {
                    Ok(self.computers.lock().unwrap().clone())
                })
            }
            Request::remote_follow { computer, follow } => {
                self.follows
                    .lock()
                    .unwrap()
                    .push((computer.clone(), follow));
                if follow {
                    if let Some(err) = self.fail_follow_error.lock().unwrap().clone() {
                        return Ok(Response::remote_follow(Err(ClientError::msg(err))));
                    }
                    if self.follow_push.load(Ordering::SeqCst) {
                        self.emit("remote/overview", serde_json::json!({"computer":computer,"overview":self.overview_for(&computer)}));
                    }
                }
                Response::remote_follow(Ok(()))
            }
            Request::remote_overview { computer } => {
                self.overview_calls.fetch_add(1, Ordering::SeqCst);
                if let Some(err) = self.fail_overview_error.lock().unwrap().clone() {
                    return Ok(Response::remote_overview(Err(ClientError::msg(err))));
                }
                if self
                    .fail_overview_computers
                    .lock()
                    .unwrap()
                    .contains(&computer)
                {
                    return Ok(Response::remote_overview(Err(ClientError::msg(
                        "computer is offline",
                    ))));
                }
                let overview = self.overview_for(&computer);
                let gate = self.overview_gates.lock().unwrap().remove(&computer);
                if let Some(gate) = gate {
                    if let Some(started) = self.overview_started.lock().unwrap().as_ref() {
                        started.send(computer).unwrap();
                    }
                    gate.recv().unwrap();
                }
                Response::remote_overview(Ok(runner_core::remote::RemoteOverview(overview)))
            }
            Request::remote_request { computer, request } => {
                let value = serde_json::to_value(request).unwrap();
                let kind = value["type"].as_str().unwrap().to_owned();
                self.action_requests
                    .lock()
                    .unwrap()
                    .push((computer, value.clone()));
                let gate = self.action_gates.lock().unwrap().remove(&kind);
                if let Some(gate) = gate {
                    if let Some(started) = self.action_started.lock().unwrap().as_ref() {
                        let _ = started.send(kind.clone());
                    }
                    let _ = gate.recv();
                }
                let result = self.action_results.lock().unwrap().get_mut(&kind).and_then(|results| results.pop_front()).unwrap_or_else(|| {
                    if let Some(result) = self.model_action(&value) { return result; }
                    Ok(match kind.as_str() {
                    "catalog" => serde_json::json!({"roles":[{"id":"host-role","name":"Host coder","handle":"host-coder","runtime":"codex","model":null,"effort":null,"speed":null}],"runtimes":[{"name":"codex","label":"Host Codex","available":true,"nativeFork":true,"defaultModel":null,"defaultEffort":null,"models":[],"efforts":[],"speeds":["standard","fast"]}],"accounts":[{"id":"host-account","name":"Host account"}],"activeAccount":"host-account","crews":[],"projects":[{"id":"host-project","name":"Host project","path":"C:\\work"}],"recentFolders":["C:\\work","\\\\nas\\share"]}),
                    "usage" => host_usage(),
                    "folders" => serde_json::json!({"path":value["path"].as_str().unwrap_or("C:\\Users\\Jason"),"parent":null,"folders":[]}),
                    "startChat" | "startShell" | "fork" => serde_json::json!({"session":"started-session"}),
                    "resume" | "restart" => serde_json::json!({"session":value["session"]}),
                    "feed" => serde_json::json!({"entries":[],"before":null}),
                    "startMission" => serde_json::json!({"mission":"created-mission"}),
                    "resumeMission" => serde_json::json!({"mission":value["mission"],"sessions":["member"]}),
                    "addMissionRole" => serde_json::json!({"mission":value["mission"],"handle":value["handle"].as_str().unwrap_or("host-coder"),"session":"added-member"}),
                    "removeMissionRole" => serde_json::json!({"mission":value["mission"],"handle":value["handle"],"session":"member"}),
                    "layout" => serde_json::json!({"target":value["target"]}),
                    "createProject" => serde_json::json!({"project":"new-project"}),
                    "updateProject" => serde_json::json!({"project":value["project"]}),
                    "deleteProject" => serde_json::json!({"archivedMissions":[],"archivedSessions":[]}),
                    _ => serde_json::Value::Null,
                }) });
                if result.is_ok() && kind == "markViewed" {
                    if let Some(session) = value["session"].as_str() {
                        let hook = self.on_mark_viewed.lock().unwrap().take();
                        if let Some(mut hook) = hook {
                            hook(self, session);
                            let mut slot = self.on_mark_viewed.lock().unwrap();
                            if slot.is_none() {
                                *slot = Some(hook);
                            }
                        }
                    }
                }
                Response::remote_request(result.map(|result| runner_core::remote::RemoteResult {
                    result,
                    features: self.features.lock().unwrap().clone(),
                    supports_remote_session_launch: true,
                    supports_remote_mission_extensions: true,
                }))
            }
            Request::remote_pair { computer, pin } => {
                self.pair_ops.lock().unwrap().push("pair_pin");
                assert_eq!(pin.0.len(), 6);
                self.pairs.fetch_add(1, Ordering::SeqCst);
                let result = self
                    .refusal
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|reason| Err(ClientError::msg(format!("Remote channel: {reason}."))))
                    .unwrap_or_else(|| {
                        if let Some(row) = self
                            .computers
                            .lock()
                            .unwrap()
                            .iter_mut()
                            .find(|row| row.id == computer)
                        {
                            row.paired = true;
                        }
                        Ok(())
                    });
                Response::remote_pair(result)
            }
            Request::remote_pair_link { link } => {
                self.pair_ops.lock().unwrap().push("pair");
                let parsed = runner_core::remote::PairingLink::parse(&link.0)
                    .expect("client must submit valid pairing links");
                self.pair_links.lock().unwrap().push(link);
                self.pairs.fetch_add(1, Ordering::SeqCst);
                let result = self
                    .refusal
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|reason| Err(ClientError::msg(format!("Remote channel: {reason}."))))
                    .unwrap_or_else(|| {
                        let mut computers = self.computers.lock().unwrap();
                        if let Some(row) = computers
                            .iter_mut()
                            .find(|row| row.fingerprint == parsed.fingerprint)
                        {
                            row.paired = true;
                            Ok(row.clone())
                        } else {
                            let computer = Computer {
                                id: parsed.fingerprint.clone(),
                                fingerprint: parsed.fingerprint,
                                relay_host_id: parsed.relay_host_id,
                                name: parsed.name.unwrap_or_else(|| "Studio".into()),
                                online: true,
                                paired: true,
                                ..Default::default()
                            };
                            computers.push(computer.clone());
                            Ok(computer)
                        }
                    });
                Response::remote_pair_link(result)
            }
            Request::remote_forget { computer } => {
                self.pair_ops.lock().unwrap().push("forget");
                let mut computers = self.computers.lock().unwrap();
                let remove_local_only = computers
                    .iter()
                    .find(|row| row.id == computer)
                    .is_some_and(|row| row.relay_host_id.is_none() && row.lan_endpoint.is_some());
                if remove_local_only {
                    computers.retain(|row| row.id != computer);
                } else if let Some(row) = computers.iter_mut().find(|row| row.id == computer) {
                    row.paired = false;
                }
                Response::remote_forget(Ok(()))
            }
            Request::remote_take_control {
                computer,
                session,
                cols,
                rows,
                ..
            } => {
                self.takes
                    .lock()
                    .unwrap()
                    .push((computer, session, cols, rows));
                Response::remote_take_control(if self.fail_take.load(Ordering::SeqCst) {
                    Err(ClientError::msg("test take control refused"))
                } else {
                    Ok(())
                })
            }
            Request::remote_claim_control {
                computer,
                session,
                cols,
                rows,
                ..
            } => {
                self.claims
                    .lock()
                    .unwrap()
                    .push((computer, session.clone(), cols, rows));
                let hook = self.on_claim.lock().unwrap().take();
                if let Some(mut hook) = hook {
                    hook(self);
                }
                if self.fail_claim.load(Ordering::SeqCst) {
                    return Ok(Response::remote_claim_control(Err(ClientError::msg(
                        "test claim control refused",
                    ))));
                }
                let controller = {
                    let mut current = self.controller.lock().unwrap();
                    if *current == TerminalController::None {
                        *current = TerminalController::Desktop;
                    }
                    current.clone()
                };
                let seq = self.next_seq();
                let target_sender = {
                    let attaches = self.attaches.lock().unwrap();
                    let senders = self.frame_senders.lock().unwrap();
                    attaches
                        .iter()
                        .rposition(|item| item.session == session)
                        .and_then(|idx| senders.get(idx))
                        .or_else(|| senders.last())
                        .cloned()
                };
                if let Some(tx) = target_sender {
                    let _ = tx.send(Ok(TerminalFrame::Resized {
                        seq,
                        cols,
                        rows,
                        cell_width: 0,
                        cell_height: 0,
                        controller,
                    }));
                }
                Response::remote_claim_control(Ok(()))
            }
            Request::remote_terminal_paste_files {
                computer,
                session,
                files,
            } => {
                let recorded: Vec<_> = files
                    .iter()
                    .map(|f| (f.name.clone(), f.path.clone(), f.path.exists()))
                    .collect();
                self.upload_calls
                    .lock()
                    .unwrap()
                    .push((computer, session, recorded));
                let gate = self.upload_gates.lock().unwrap().pop_front();
                let result = self
                    .upload_results
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(Ok(files.len() as u32));
                if let Some((entered, release)) = gate {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
                Response::remote_terminal_paste_files(result)
            }
            Request::remote_mission_post_attachments {
                computer,
                mission,
                to,
                text,
                files,
                op_id,
            } => {
                let recorded: Vec<_> = files
                    .iter()
                    .map(|f| (f.name.clone(), f.path.clone(), f.path.exists()))
                    .collect();
                self.mission_upload_calls
                    .lock()
                    .unwrap()
                    .push(RecordedMissionUploadCall {
                        computer,
                        mission,
                        to,
                        text,
                        files: recorded,
                        op_id,
                    });
                let gate = self.mission_upload_gates.lock().unwrap().pop_front();
                let result = self
                    .mission_upload_results
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(Ok(()));
                if let Some((entered, release)) = gate {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
                Response::remote_mission_post_attachments(result)
            }
            Request::remote_mission_post_cancel { op_id } => {
                self.mission_upload_cancels.lock().unwrap().push(op_id);
                Response::remote_mission_post_cancel(Ok(true))
            }
            Request::remote_mission_attachment_fetch {
                computer,
                mission,
                event_id,
                index,
                variant,
                op_id,
            } => {
                self.attachment_fetch_calls
                    .lock()
                    .unwrap()
                    .push(RecordedAttachmentFetchCall {
                        computer,
                        mission,
                        event_id,
                        index,
                        variant,
                        op_id,
                    });
                let gate = self
                    .attachment_fetch_gates
                    .lock()
                    .unwrap()
                    .get_mut(&(index, variant))
                    .and_then(|q| q.pop_front());
                let result = self
                    .attachment_fetch_results
                    .lock()
                    .unwrap()
                    .get_mut(&(index, variant))
                    .and_then(|q| q.pop_front())
                    .unwrap_or_else(|| Err(ClientError::msg("No fake attachment queued.")));
                if let Some((entered, release)) = gate {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
                Response::remote_mission_attachment_fetch(result)
            }
            Request::remote_mission_attachment_save {
                computer,
                mission,
                event_id,
                index,
                dest_path,
                op_id,
            } => {
                self.attachment_save_calls
                    .lock()
                    .unwrap()
                    .push(RecordedAttachmentSaveCall {
                        computer,
                        mission,
                        event_id,
                        index,
                        dest_path,
                        op_id,
                    });
                let gate = self.attachment_save_gates.lock().unwrap().pop_front();
                let result = self
                    .attachment_save_results
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(Ok(0));
                if let Some((entered, release)) = gate {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
                Response::remote_mission_attachment_save(result)
            }
            Request::remote_mission_attachment_cancel { op_id } => {
                self.attachment_cancels.lock().unwrap().push(op_id);
                Response::remote_mission_attachment_cancel(Ok(true))
            }
            Request::remote_report_visibility {
                label,
                computer,
                focused,
                visible,
            } => {
                self.visibility_reports
                    .lock()
                    .unwrap()
                    .push((label, computer, focused, visible));
                Response::remote_report_visibility(Ok(()))
            }
            request @ (Request::window_register { .. }
            | Request::window_snapshot {}
            | Request::report_subjects { .. }
            | Request::mark_focused { .. }
            | Request::mark_blurred { .. }
            | Request::unregister { .. }
            | Request::window_set_mission { .. }
            | Request::window_take_control { .. }) => {
                if let Request::window_take_control { ref label, .. } = request {
                    self.window_takes.lock().unwrap().push(label.clone());
                }
                let broadcasts = !matches!(
                    request,
                    Request::window_register { .. } | Request::window_snapshot {}
                );
                let response = self.base.call(request);
                if broadcasts && response.is_ok() {
                    self.emit("window_focus_map", serde_json::Value::Null);
                }
                return response;
            }
            request => {
                self.local_requests
                    .lock()
                    .unwrap()
                    .push(std::mem::discriminant(&request));
                return self.base.call(request);
            }
        })
    }
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        let (tx, rx) = futures::channel::mpsc::unbounded();
        self.events.lock().unwrap().push(tx);
        Box::new(Events(rx))
    }
    fn attach_remote(&self, config: RemoteTerminal) -> Result<TerminalAttachment, ClientError> {
        let (cols, rows) = (config.cols, config.rows);
        self.attaches.lock().unwrap().push(config);
        if self.fail_attach.load(Ordering::SeqCst) {
            return Err(ClientError::msg("test attach failed"));
        }
        let (tx, rx) = mpsc::channel();
        let (entered, entries) = mpsc::channel();
        self.frame_senders.lock().unwrap().push(tx.clone());
        self.frame_entries.lock().unwrap().push(entries);
        Ok(TerminalAttachment {
            subscriber_id: 17,
            snapshot: TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: false,
                seq: 1,
                activity: None,
                format: Default::default(),
                unavailable: false,
                cols,
                rows,
                cell_width: 0,
                cell_height: 0,
                title_stack: Vec::new(),
                controller: self.controller.lock().unwrap().clone(),
                bytes: self.snapshot.lock().unwrap().clone(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
            },
            frames: Box::new(Frames {
                rx,
                tx,
                cancels: self.cancels.clone(),
                entered,
            }),
        })
    }
    fn input(&self, address: &str, bytes: &[u8]) -> Result<(), ClientError> {
        self.input
            .lock()
            .unwrap()
            .push((address.into(), bytes.into()));
        if let Some(sent) = self.input_sent.lock().unwrap().as_ref() {
            let _ = sent.send((address.into(), bytes.into()));
        }
        if self.fail_input.load(Ordering::SeqCst) {
            Err(ClientError::msg("input was discarded"))
        } else {
            Ok(())
        }
    }
    fn resize(&self, address: &str, _: u64, cols: u16, rows: u16, _: u16, _: u16) {
        self.sizes
            .lock()
            .unwrap()
            .push((address.into(), cols, rows));
    }
}
pub(crate) fn choose_host(
    root: &mut NativeRoot,
    window: &mut Window,
    cx: &mut Context<NativeRoot>,
) {
    root.choose_computer(computers()[1].clone(), false, window, cx);
}
pub(crate) fn choose_computer_for_test(
    computer: Computer,
    root: &mut NativeRoot,
    window: &mut Window,
    cx: &mut Context<NativeRoot>,
) {
    root.choose_computer(computer, false, window, cx);
}
pub(crate) fn choose_unpaired_host(
    fake: &Fake,
    clients: &Entity<model::ClientState>,
    root: &mut NativeRoot,
    window: &mut Window,
    cx: &mut Context<NativeRoot>,
) {
    let mut computer = computers()[1].clone();
    computer.paired = false;
    fake.computers.lock().unwrap()[1].paired = false;
    clients.update(cx, |state, _| {
        if let Some(row) = state.computers.iter_mut().find(|row| row.id == computer.id) {
            row.paired = false;
        }
    });
    root.choose_computer(computer, false, window, cx);
}
const SAMPLE_PAIR_LINK: &str =
    "runner://pair?v=1&fp=630dcd2966c433669112&k=secret-canary-0123456789&n=Studio&r=42";
const SAMPLE_LAN_ONLY_LINK: &str =
    "runner://pair?v=1&fp=630dcd2966c433669112&k=secret-canary-0123456789&n=Studio&lan=192.168.1.42";
const SAMPLE_TAILSCALE_ONLY_LINK: &str =
    "runner://pair?v=1&fp=630dcd2966c433669112&k=secret-canary-0123456789&n=Studio&ts=mac-studio.tail1a2b.ts.net";

pub(crate) fn computers() -> Vec<Computer> {
    vec![
        Computer {
            id: "self".into(),
            name: "Laptop".into(),
            is_self: true,
            online: true,
            fingerprint: "local-key".into(),
            ..Default::default()
        },
        Computer {
            id: "host".into(),
            name: "Studio".into(),
            online: true,
            paired: true,
            fingerprint: "630d cd29 66c4 3366 9112".into(),
            relay_host_id: Some("42".into()),
            ..Default::default()
        },
    ]
}
pub(crate) fn overview() -> Overview {
    serde_json::from_value(serde_json::json!({"projects":[{"id":"p", "name":"Remote project"}], "tabs":[{"id":"remote-tab","project":"p","name":"Remote tab","pinned":true,"panes":{"session":"s"},"shells":[]}],"missions":[{"id":"remote-mission","title":"Remote mission","project":null,"crew":"Duo","state":"running","pinned":false,"members":[],"asks":[],"shells":[]}],"sessions":{"s":{"kind":"chat","title":"Remote session","runtime":"codex","status":"needsYou","reason":"approval","unread":true}}})).unwrap()
}

#[test]
fn synthesized_computer_preserves_identity_and_only_shows_the_host_name_when_requested() {
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let status = RemoteStatus {
                host_id: Some("1".into()),
                fingerprint: Some("300c 9c96 03b9 2a4b 39ed".into()),
                host_name: Some("Local host".into()),
                ..Default::default()
            };
            let named = model::this_computer(&status, true);
            assert_eq!(named.id, "300c 9c96 03b9 2a4b 39ed");
            assert_eq!(named.id, named.fingerprint);
            assert_eq!(named.relay_host_id, status.host_id);
            assert_eq!(named.name, "Local host");
            assert!(named.is_self);
            let generic = model::this_computer(&status, false);
            assert_eq!(generic.id, named.id);
            assert_eq!(generic.name, crate::i18n::text("client.this_computer"));
            assert!(generic.is_self);
            let missing = model::this_computer(&RemoteStatus::default(), true);
            assert!(missing.id.is_empty());
            assert_eq!(missing.name, generic.name);
            assert!(missing.is_self);
        });
    }
}
fn sidebar_overview() -> Overview {
    let mut data = overview();
    let mut project_tab = data.tabs[0].clone();
    project_tab.id = "project-tab".into();
    project_tab.name = "Project tab".into();
    project_tab.pinned = false;
    data.tabs.push(project_tab);
    let mut recent_tab = data.tabs[1].clone();
    recent_tab.id = "recent-tab".into();
    recent_tab.name = "Recent tab".into();
    recent_tab.project = None;
    data.tabs.push(recent_tab);
    let mut pinned_mission = data.missions[0].clone();
    pinned_mission.id = "pinned-mission".into();
    pinned_mission.title = "Pinned mission".into();
    pinned_mission.project = Some("p".into());
    pinned_mission.pinned = true;
    data.missions.push(pinned_mission);
    let mut project_mission = data.missions[0].clone();
    project_mission.id = "project-mission".into();
    project_mission.title = "Project mission".into();
    project_mission.project = Some("p".into());
    data.missions.push(project_mission);
    data
}
pub(crate) fn fixture(
    cx: &mut TestAppContext,
    path: &std::path::Path,
) -> (Entity<AppStore>, Arc<Fake>, Entity<model::ClientState>) {
    let store = crate::app_store::test_lifecycle_store(cx, path);
    cx.update(|cx| {
        cx.set_global(GlobalNativePaths(NativePaths::new(
            path.into(),
            path.join("logs"),
        )))
    });
    let fake = Arc::new(Fake {
        base: runner_daemon::daemon::InProcessTransport(
            store.read_with(cx, |store, _| store.test_core.clone()),
        ),
        status: Mutex::new(RemoteStatus {
            state: RemoteState::Paused,
            ..Default::default()
        }),
        directory_calls: AtomicUsize::new(0),
        enrolls: AtomicUsize::new(0),
        computers: Mutex::new(computers()),
        overview: Mutex::new(overview()),
        overviews: Mutex::default(),
        overview_calls: AtomicUsize::new(0),
        follow_push: AtomicBool::new(false),
        events: Mutex::default(),
        follows: Mutex::default(),
        pairs: AtomicUsize::new(0),
        pair_links: Mutex::default(),
        pair_ops: Mutex::default(),
        refusal: Mutex::default(),
        attaches: Mutex::default(),
        input: Mutex::default(),
        input_sent: Mutex::default(),
        sizes: Mutex::default(),
        takes: Mutex::default(),
        window_takes: Mutex::default(),
        claims: Mutex::default(),
        frame_seq: AtomicUsize::new(2),
        on_claim: Mutex::default(),
        controller: Mutex::new(TerminalController::Desktop),
        frame_senders: Mutex::default(),
        frame_entries: Mutex::default(),
        snapshot: Mutex::new(b"remote output".to_vec()),
        fail_attach: AtomicBool::new(false),
        fail_input: AtomicBool::new(false),
        fail_take: AtomicBool::new(false),
        fail_claim: AtomicBool::new(false),
        fail_directory: AtomicBool::new(false),
        fail_follow_error: Mutex::default(),
        fail_overview_error: Mutex::default(),
        fail_overview_computers: Mutex::default(),
        overview_gates: Mutex::default(),
        overview_started: Mutex::default(),
        directory_gate: Mutex::default(),
        directory_started: Mutex::default(),
        action_gates: Mutex::default(),
        action_started: Mutex::default(),
        cancels: Arc::new(AtomicUsize::new(0)),
        local_usage: Mutex::new(Default::default()),
        features: Mutex::new(Vec::new()),
        action_requests: Mutex::new(Vec::new()),
        local_requests: Mutex::new(Vec::new()),
        local_auth_calls: Mutex::new(Vec::new()),
        action_results: Mutex::new(HashMap::new()),
        on_mark_viewed: Mutex::new(None),
        model_session_removal: AtomicBool::new(false),
        upload_calls: Mutex::new(Vec::new()),
        upload_gates: Mutex::new(std::collections::VecDeque::new()),
        upload_results: Mutex::new(std::collections::VecDeque::new()),
        mission_upload_calls: Mutex::new(Vec::new()),
        mission_upload_gates: Mutex::new(std::collections::VecDeque::new()),
        mission_upload_results: Mutex::new(std::collections::VecDeque::new()),
        mission_upload_cancels: Mutex::new(Vec::new()),
        attachment_fetch_calls: Mutex::new(Vec::new()),
        attachment_fetch_gates: Mutex::new(HashMap::new()),
        attachment_fetch_results: Mutex::new(HashMap::new()),
        attachment_save_calls: Mutex::new(Vec::new()),
        attachment_save_gates: Mutex::new(std::collections::VecDeque::new()),
        attachment_save_results: Mutex::new(std::collections::VecDeque::new()),
        attachment_cancels: Mutex::new(Vec::new()),
        visibility_reports: Mutex::new(Vec::new()),
    });
    let clients = cx.new(|cx| model::ClientState::new(fake.client(), store.downgrade(), cx));
    store.update(cx, |store, _| {
        store.client = fake.client();
        store.remote_clients = clients.clone();
    });
    clients.update(cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    store.update(cx, |store, _| {
        store.remote_status = Some(fake.status.lock().unwrap().clone());
    });
    (store, fake, clients)
}

#[test]
fn remote_layout_round_trips_through_the_host_desktop_model() {
    use runner_daemon::companion::core::{Core, DaemonCore};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _, _) = fixture(&mut cx, temp.path());
    let core = Arc::new(store.read_with(&cx, |store, _| store.test_core.clone()));
    let host = DaemonCore::new(Arc::downgrade(&core));
    for sizes in [[0.4, 0.6], [40., 60.], [4., 6.]] {
        let request = serde_json::from_value(serde_json::json!({
            "type":"layout", "id":1,
            "target":{"kind":"tab","id":"01ARZ3NDEKTSV4RRFFQ69G5FAV"},
            "name":"Split", "shells":[],
            "panes":{"id":"s1","split":"row","sizes":sizes,
                "a":{"id":"p1","session":null},
                "b":{"id":"s2","split":"column","sizes":[0.25,0.75],
                    "a":{"id":"p2","session":null},
                    "b":{"id":"p3","session":null}}}
        }))
        .unwrap();
        host.action(request).unwrap();
        let rows = runner_daemon::ops::node::node_list(&core).unwrap();
        let row = rows
            .iter()
            .find(|row| row.id == "01ARZ3NDEKTSV4RRFFQ69G5FAV")
            .unwrap();
        let layout = PaneLayout::from_node_row(row).unwrap();
        let runner_app::pane_layout::PaneNode::Split(split) = layout.root else {
            panic!("split")
        };
        assert_eq!(split.sizes, [40., 60.]);
        let runner_app::pane_layout::PaneNode::Split(nested) = *split.b else {
            panic!("nested split")
        };
        assert_eq!(nested.sizes, [25., 75.]);
    }
}
pub(crate) fn add_window(
    cx: &mut TestAppContext,
    store: &Entity<AppStore>,
    path: &std::path::Path,
    name: &str,
) -> gpui::WindowHandle<NativeRoot> {
    let window = cx.add_window(|window, cx| {
        NativeRoot::new(
            name.into(),
            path.join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    cx.simulate_window_resize(window.into(), size(px(1440.), px(900.)));
    window
}
fn device(name: &str, fingerprint: &str) -> PairedDevice {
    PairedDevice {
        name: name.into(),
        fingerprint: fingerprint.into(),
        public_key: String::new(),
        paired_at: chrono::Utc::now(),
        last_seen_at: chrono::Utc::now(),
        connected: true,
        kind: Default::default(),
        connected_route: None,
    }
}

#[test]
fn account_rows_keep_self_all_access_directions_and_unmatched_devices() {
    let mut computers = computers();
    computers.push(Computer {
        id: "other".into(),
        name: "Other".into(),
        ..Default::default()
    });
    let trust = RemoteTrust {
        devices: vec![
            device("Studio", "per-host-key"),
            device("Other", "other-client"),
            device("Outside account", "unmatched"),
        ],
        ..Default::default()
    };
    let matches = HashMap::from([
        (computers[1].id.clone(), "per-host-key".to_owned()),
        // An unpaired account computer ("Other") must stay Unpaired even if present in a map.
        (computers[2].id.clone(), "other-client".to_owned()),
    ]);
    let rows = model::computer_rows(&computers, &trust, &matches);
    assert!(rows[0].access == Access::This);
    assert!(rows[1].access == Access::Both);
    assert!(rows[2].access == Access::Unpaired);
    assert!(rows[3].computer.is_none());
    assert_eq!(rows[3].devices[0].fingerprint, "other-client");
    assert!(rows[4].computer.is_none());
    assert_eq!(rows[4].devices[0].fingerprint, "unmatched");
    // Without verified matches, identical names stay separate.
    let empty_matches = HashMap::new();
    let rows = model::computer_rows(&computers, &trust, &empty_matches);
    assert!(rows[1].access == Access::Outgoing);
    assert!(rows[2].access == Access::Unpaired);
    assert_eq!(rows.len(), 6);
    let trust = RemoteTrust::default();
    let rows = model::computer_rows(&computers, &trust, &empty_matches);
    assert!(rows[1].access == Access::Outgoing);
    assert!(rows[2].access == Access::Unpaired);
    let long = "名".repeat(30);
    assert_eq!(model::device_name(&long).len(), 63);
    let long_computer = Computer {
        name: long.clone(),
        ..Default::default()
    };
    let trust = RemoteTrust {
        devices: vec![device(model::device_name(&long), "long")],
        ..Default::default()
    };
    assert!(
        model::computer_rows(&[long_computer], &trust, &empty_matches)[0].access
            == Access::Unpaired
    );
}

#[test]
fn a_phone_never_matches_an_account_computer_by_name() {
    let computers = computers();
    let phone = PairedDevice {
        kind: DeviceKind::Phone,
        ..device("Studio", "phone-key")
    };
    let trust = RemoteTrust {
        devices: vec![phone.clone()],
        ..Default::default()
    };
    let empty = HashMap::new();
    let rows = model::computer_rows(&computers, &trust, &empty);
    assert!(rows[1].access == Access::Outgoing);
    assert!(rows[1].devices.is_empty());
    assert!(rows[2].computer.is_none());
    assert_eq!(rows[2].devices[0].fingerprint, "phone-key");
    assert!(model::incoming_devices(&computers[1], &computers, &trust, &empty).is_empty());

    let trust = RemoteTrust {
        devices: vec![phone, device("Studio", "host-client")],
        ..Default::default()
    };
    let matches = HashMap::from([(computers[1].id.clone(), "host-client".to_owned())]);
    let rows = model::computer_rows(&computers, &trust, &matches);
    assert!(rows[1].access == Access::Both);
    assert_eq!(rows[1].devices[0].fingerprint, "host-client");
    assert_eq!(rows[2].devices[0].fingerprint, "phone-key");
}

#[test]
fn a_device_outside_the_account_shows_its_pairing_name_a_kind_icon_and_a_relative_status() {
    let phone = PairedDevice {
        kind: DeviceKind::Phone,
        connected: false,
        last_seen_at: chrono::Utc::now() - chrono::Duration::days(5),
        ..device("Jason's iPhone", "9134 2aa5 19ea 589a 15fc")
    };
    for (locale, seen) in [
        (Locale::English, "Offline · seen 5 days ago"),
        (Locale::SimplifiedChinese, "离线 · 最后在线 5 天前"),
    ] {
        with_locale(locale, || {
            assert_eq!(device_status(&phone, false), seen);
            assert_eq!(
                device_status(&phone, true),
                crate::i18n::text("client.connected_here")
            );
        });
    }
    assert_eq!(model::device_title(&phone), "Jason's iPhone");
    assert_eq!(model::device_icon(&phone), "smartphone.svg");
    for kind in [DeviceKind::Unknown, DeviceKind::Computer] {
        assert_eq!(
            model::device_icon(&PairedDevice {
                kind,
                ..phone.clone()
            }),
            "monitor.svg"
        );
    }
    let unnamed = device("", "630d cd29 66c4 3366 9112");
    assert_eq!(model::device_title(&unnamed), "630d cd29 66c4 3366 9112");
}

#[test]
fn cached_row_menus_follow_a_language_change() {
    use crate::surfaces::settings::page::SettingsPane;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _, clients) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "menu-locale");
    window
        .update(&mut cx, |root, _, cx| {
            root.route = crate::AppRoute::Settings;
            root.settings_page.pane = SettingsPane::Remote;
            cx.notify();
        })
        .unwrap();
    let now = chrono::Utc::now();
    store.update(&mut cx, |store, cx| {
        store.remote_status = Some(RemoteStatus {
            state: RemoteState::Connected { since: now },
            account: Some(RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            }),
            host_name: Some("Laptop".into()),
            ..Default::default()
        });
        store.remote_trust = Some(RemoteTrust {
            devices: vec![PairedDevice {
                kind: DeviceKind::Phone,
                ..device("Jason's iPhone", "9134 2aa5 19ea 589a 15fc")
            }],
            ..Default::default()
        });
        cx.notify();
    });
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    // Paired computers open their settings page; incoming-only phones keep a cached pencil menu.
    let render = |cx: &mut TestAppContext, locale| {
        with_locale(locale, || {
            window.update(cx, |_, _, cx| cx.notify()).unwrap();
            cx.run_until_parked();
            let menus: Vec<_> = window
                .read_with(cx, |root, _| {
                    root.remote_client
                        .ui
                        .menus
                        .borrow()
                        .values()
                        .map(|entry| entry.menu.clone())
                        .collect()
                })
                .unwrap();
            let mut labels: Vec<_> = menus
                .iter()
                .map(|menu| menu.read_with(cx, |menu, _| menu.labels()))
                .collect();
            labels.sort();
            (menus, labels)
        })
    };
    let (english_menus, english) = render(&mut cx, Locale::English);
    assert_eq!(
        english,
        [vec!["Incoming fingerprint", "Revoke incoming access"]]
    );
    let (chinese_menus, chinese) = render(&mut cx, Locale::SimplifiedChinese);
    assert_eq!(chinese, [vec!["入站指纹", "撤销访问权限"]]);
    let mut kept: Vec<_> = english_menus.iter().map(|menu| menu.entity_id()).collect();
    let mut again: Vec<_> = chinese_menus.iter().map(|menu| menu.entity_id()).collect();
    kept.sort();
    again.sort();
    assert_eq!(
        kept, again,
        "the language change must reuse the cached menus"
    );
}

#[test]
fn remote_terminal_uses_remote_address_discards_disconnected_input_and_cancels_on_leave() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_, fake, _) = fixture(&mut cx, temp.path());
    let config = RemoteTerminal {
        computer: "host".into(),
        session: "s".into(),
        cols: 90,
        rows: 30,
        cell_width: 0,
        cell_height: 0,
        take_control: true,
        passive: false,
    };
    let address = config.address();
    let connected = Arc::new(AtomicBool::new(true));
    let (client, lifetime) = transport::RemoteTransport::client(
        fake.client(),
        config,
        "Remote".into(),
        connected.clone(),
    );
    let first = client.attach(&address).unwrap();
    assert_eq!(first.snapshot.bytes, b"remote output");
    client.input(&address, b"before").unwrap();
    connected.store(false, Ordering::SeqCst);
    client.input(&address, b"dropped").unwrap();
    client.resize(&address, 17, 50, 20, 0, 0);
    connected.store(true, Ordering::SeqCst);
    client.input(&address, b"after").unwrap();
    client.resize(&address, 17, 2, 2, 0, 0);
    let second = client.attach(&address).unwrap();
    client.terminal_take_back(&address, 100, 40, 0, 0).unwrap();
    assert_eq!(
        *fake.input.lock().unwrap(),
        vec![
            (address.clone(), b"before".to_vec()),
            (address.clone(), b"after".to_vec())
        ]
    );
    assert_eq!(*fake.sizes.lock().unwrap(), vec![(address.clone(), 20, 8)]);
    assert_eq!(
        *fake.takes.lock().unwrap(),
        vec![("host".into(), "s".into(), 100, 40)]
    );
    assert!(fake.attaches.lock().unwrap()[0].take_control);
    assert!(!fake.attaches.lock().unwrap()[1].take_control);
    assert_eq!(fake.attaches.lock().unwrap()[1].cols, 20);
    assert!(client.input("s", b"local").is_err());
    drop(lifetime);
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 1);
    drop((first, second));
}

#[test]
fn follow_leases_share_subscription_and_pushes_stay_in_the_remote_model() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let one = clients.read_with(&cx, |clients, _| clients.follow("host".into()));
    let two = clients.read_with(&cx, |clients, _| clients.follow("host".into()));
    cx.run_until_parked();
    assert_eq!(*fake.follows.lock().unwrap(), vec![("host".into(), true)]);
    let local_sessions = store.read_with(&cx, |store, _| store.sessions.len());
    fake.emit("remote/session-status", serde_json::json!({"computer":"host","status":{"session":"s","status":"working","unread":false}}));
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"reconnecting"}),
    );
    cx.run_until_parked();
    assert!(
        clients.read_with(&cx, |clients, _| clients.connection("host")) == Connection::Reconnecting
    );
    assert!(
        clients.read_with(&cx, |clients, _| clients.overviews["host"].sessions["s"]
            .status
            .status
            .clone())
            == Status::Working
    );
    assert_eq!(
        store.read_with(&cx, |store, _| store.sessions.len()),
        local_sessions
    );
    drop(one);
    cx.run_until_parked();
    assert_eq!(fake.follows.lock().unwrap().len(), 1);
    drop(two);
    cx.run_until_parked();
    assert_eq!(*fake.follows.lock().unwrap(), vec![("host".into(), true)]);
    fake.emit("remote/connection", serde_json::json!({"computer":"host","state":"reconnecting","error":"Remote channel: unknownDevice."}));
    cx.run_until_parked();
    assert!(clients.read_with(&cx, |clients, _| clients.connection("host")) == Connection::Revoked);
    assert_eq!(
        *fake.follows.lock().unwrap(),
        vec![("host".into(), true), ("host".into(), false)]
    );
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"disconnected"}),
    );
    cx.run_until_parked();
    assert!(clients.read_with(&cx, |clients, _| clients.connection("host")) == Connection::Revoked);
    assert!(
        !clients
            .read_with(&cx, |clients, _| clients.computers.clone())
            .iter()
            .find(|c| c.id == "host")
            .unwrap()
            .paired
    );
    fake.emit(
        "remote/status",
        serde_json::to_value(RemoteStatus::default()).unwrap(),
    );
    cx.run_until_parked();
    assert!(
        clients.read_with(&cx, |clients, _| clients.computers.is_empty()
            && clients.overviews.is_empty())
    );
}

#[test]
fn one_link_request_per_submit_and_every_refusal_is_rendered_without_exposing_secret() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            let window = add_window(&mut cx, &store, temp.path(), "pair-link");

            // Standalone Add computer modal previews parsed link and blocks invalid/LAN-only links.
            window
                .update(&mut cx, |root, window, cx| {
                    root.remote_client
                        .open_add_computer(pairing::Purpose::PairOnly, window, cx);
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |field, cx| field.set_text("not-a-link", cx));
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_PREVIEW").is_none());
            assert!(visual.debug_bounds("COMPUTER_PAIR_ERROR").is_some());

            window
                .update(&mut cx, |root, _, cx| {
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |field, cx| field.set_text(SAMPLE_LAN_ONLY_LINK, cx));
                })
                .unwrap();
            cx.run_until_parked();
            assert!(visual.debug_bounds("COMPUTER_PAIR_PREVIEW").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_ROUTE_LAN").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_ERROR").is_none());

            window
                .update(&mut cx, |root, _, cx| {
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |field, cx| {
                        field.set_text(SAMPLE_TAILSCALE_ONLY_LINK, cx)
                    });
                })
                .unwrap();
            cx.run_until_parked();
            assert!(visual.debug_bounds("COMPUTER_PAIR_PREVIEW").is_some());
            assert!(visual
                .debug_bounds("COMPUTER_PAIR_ROUTE_TAILSCALE")
                .is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_ERROR").is_none());

            window
                .update(&mut cx, |root, _, cx| {
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
                })
                .unwrap();
            cx.run_until_parked();
            assert!(visual.debug_bounds("COMPUTER_PAIR_PREVIEW").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_ROUTE_RELAY").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_ERROR").is_none());

            for (reason, expected) in [
                ("wrongPin", pairing::PairState::Expired),
                ("pinLocked", pairing::PairState::NotOpen),
                ("noPin", pairing::PairState::NotOpen),
                (
                    "Pairing isn't open on Studio. Choose Show pairing link there.",
                    pairing::PairState::NotOpen,
                ),
                (
                    "Pairing isn't open on Studio. Choose Pair a device there.",
                    pairing::PairState::NotOpen,
                ),
                (
                    "This pairing link has expired or was replaced.",
                    pairing::PairState::Expired,
                ),
                ("busy", pairing::PairState::Failed),
                (
                    "Remote route closed: offline (4409).",
                    pairing::PairState::HostOffline,
                ),
                (
                    "Pairing timed out. Try again.",
                    pairing::PairState::TimedOut,
                ),
                (
                    "Remote service is unavailable",
                    pairing::PairState::Unreachable,
                ),
                (
                    "Remote route refused: unavailable (HTTP 503).",
                    pairing::PairState::Unreachable,
                ),
                (
                    "Remote route closed: notFound (4404).",
                    pairing::PairState::Unreachable,
                ),
                ("Remote route closed", pairing::PairState::Unreachable),
                (
                    "Could not list computers: unavailable",
                    pairing::PairState::Unreachable,
                ),
            ] {
                *fake.refusal.lock().unwrap() = Some(reason.into());
                let before = fake.pairs.load(Ordering::SeqCst);
                window
                    .update(&mut cx, |root, window, cx| {
                        root.remote_client.open_computer_link_pair(
                            computers()[1].clone(),
                            pairing::Purpose::PairOnly,
                            window,
                            cx,
                        );
                        let field = root
                            .remote_client
                            .ui
                            .pair
                            .as_ref()
                            .unwrap()
                            .link_field()
                            .unwrap()
                            .clone();
                        field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
                        root.remote_client.submit_computer_link(window, cx);
                        root.remote_client.submit_computer_link(window, cx);
                        assert!(
                            root.remote_client.ui.pair.as_ref().unwrap().state
                                == pairing::PairState::Checking
                        );
                    })
                    .unwrap();
                cx.run_until_parked();
                assert_eq!(fake.pairs.load(Ordering::SeqCst), before + 1);
                let retained = window
                    .read_with(&cx, |root, cx| {
                        let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                        assert!(dialog.state == expected);
                        let field = dialog.link_field().unwrap().read(cx);
                        assert!(!field.is_disabled());
                        assert_eq!(field.text(), SAMPLE_PAIR_LINK);
                        dialog.link_field().unwrap().clone()
                    })
                    .unwrap();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                assert!(visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_some());
                assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());
                for action in ["enter", "mouse"] {
                    let before = fake.pairs.load(Ordering::SeqCst);
                    if action == "enter" {
                        cx.simulate_keystrokes(window.into(), "enter");
                    } else {
                        let button = visual.debug_bounds("COMPUTER_PAIR_PRIMARY").unwrap();
                        visual.simulate_click(button.center(), Default::default());
                    }
                    cx.run_until_parked();
                    assert_eq!(fake.pairs.load(Ordering::SeqCst), before + 1);
                    assert_eq!(
                        fake.pair_links.lock().unwrap().last().unwrap().0,
                        SAMPLE_PAIR_LINK
                    );
                    window
                        .read_with(&cx, |root, cx| {
                            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                            assert_eq!(dialog.link_field().unwrap(), &retained);
                            assert_eq!(
                                dialog.link_field().unwrap().read(cx).text(),
                                SAMPLE_PAIR_LINK
                            );
                            assert!(dialog.state == expected);
                        })
                        .unwrap();
                }
            }
            *fake.refusal.lock().unwrap() = None;
            let before = fake.pairs.load(Ordering::SeqCst);
            window
                .update(&mut cx, |root, window, cx| {
                    state(&root.app_store, cx).update(cx, |clients, _| {
                        clients.changed_identities.insert("host".into());
                    });
                    root.remote_client.open_computer_link_pair(
                        computers()[1].clone(),
                        pairing::Purpose::Open { new_window: false },
                        window,
                        cx,
                    );
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
                    root.remote_client.submit_computer_link(window, cx);
                    root.remote_client.close_computer_pair(None, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(fake.pairs.load(Ordering::SeqCst), before + 1);
            assert!(fake.pair_ops.lock().unwrap().ends_with(&["forget", "pair"]));
            window
                .read_with(&cx, |root, _| assert!(root.remote_client.is_local()))
                .unwrap();
        });
    }
}

#[test]
fn offline_pairing_gates_every_entry_point_and_refreshes_without_submitting() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for entry in ["picker", "settings", "workspace", "workspace-again"] {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let (store, fake, clients) = fixture(&mut cx, temp.path());
                let window = add_window(&mut cx, &store, temp.path(), "offline-pair");
                if entry.starts_with("workspace") {
                    window.update(&mut cx, choose_host).unwrap();
                    cx.run_until_parked();
                }
                fake.computers.lock().unwrap()[1].online = false;
                fake.computers.lock().unwrap()[1].paired = false;
                clients.update(&mut cx, |clients, cx| {
                    if entry.starts_with("workspace") {
                        clients.connections.insert(
                            "host".into(),
                            if entry == "workspace" {
                                Connection::Forgotten
                            } else {
                                Connection::Revoked
                            },
                        );
                    }
                    clients.refresh(cx);
                });
                cx.run_until_parked();
                if entry == "picker" {
                    let computer = fake.computers.lock().unwrap()[1].clone();
                    window
                        .update(&mut cx, |root, window, cx| {
                            root.choose_computer(computer, false, window, cx)
                        })
                        .unwrap();
                } else {
                    if entry == "settings" {
                        cx.simulate_window_resize(window.into(), size(px(1440.), px(1200.)));
                        window
                            .update(&mut cx, |root, _, cx| {
                                root.route = crate::AppRoute::Settings;
                                root.settings_page.pane =
                                    crate::surfaces::settings::page::SettingsPane::Remote;
                                cx.notify();
                            })
                            .unwrap();
                    }
                    cx.run_until_parked();
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    let button = visual
                        .debug_bounds(if entry == "settings" {
                            "COMPUTER_PAIR_ACTION"
                        } else {
                            "REMOTE_RECONNECT_ACTION"
                        })
                        .unwrap();
                    visual.simulate_click(button.center(), Default::default());
                }
                cx.run_until_parked();
                window
                    .update(&mut cx, |root, window, cx| {
                        let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                        assert!(dialog.state == pairing::PairState::TargetOffline, "{entry}");
                        assert!(!dialog
                            .pin_field()
                            .unwrap()
                            .read(cx)
                            .focus
                            .is_focused(window));
                    })
                    .unwrap();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                assert!(visual.debug_bounds("COMPUTER_PAIR_PIN_INPUT").is_none());
                assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_none());
                let before = fake.directory_calls.load(Ordering::SeqCst);
                cx.simulate_keystrokes(window.into(), "enter");
                cx.run_until_parked();
                assert!(fake.directory_calls.load(Ordering::SeqCst) > before);
                assert_eq!(fake.pairs.load(Ordering::SeqCst), 0);
                fake.computers.lock().unwrap()[1].online = true;
                clients.update(&mut cx, |clients, cx| clients.refresh(cx));
                cx.run_until_parked();
                window
                    .update(&mut cx, |root, window, cx| {
                        let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                        assert!(dialog.state == pairing::PairState::Entry);
                        assert!(dialog
                            .pin_field()
                            .unwrap()
                            .read(cx)
                            .focus
                            .is_focused(window));
                    })
                    .unwrap();
                assert!(visual.debug_bounds("COMPUTER_PAIR_PIN_INPUT").is_some());
                assert_eq!(fake.pairs.load(Ordering::SeqCst), 0);
            }
        });
    }
}

#[test]
fn online_listing_refresh_preserves_submit_time_offline_link_and_never_retries_it() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "kept-offline-link");
    *fake.refusal.lock().unwrap() = Some("Remote route closed: offline (4409).".into());
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.open_computer_link_pair(
                computers()[1].clone(),
                pairing::Purpose::PairOnly,
                window,
                cx,
            );
            root.remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    window
        .read_with(&cx, |root, cx| {
            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
            assert!(dialog.state == pairing::PairState::HostOffline);
            assert_eq!(
                dialog.link_field().unwrap().read(cx).text(),
                SAMPLE_PAIR_LINK
            );
        })
        .unwrap();
    assert_eq!(fake.pairs.load(Ordering::SeqCst), 1);
    *fake.refusal.lock().unwrap() = None;
    cx.simulate_keystrokes(window.into(), "enter");
    cx.run_until_parked();
    assert_eq!(fake.pairs.load(Ordering::SeqCst), 2);
    window
        .read_with(&cx, |root, _| assert!(root.remote_client.ui.pair.is_none()))
        .unwrap();
}

#[test]
fn shared_remote_sidebar_controls_do_not_open_local_creation_or_change_local_state() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "remote-sidebar-actions");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let original = window
        .read_with(&cx, |root, _| {
            (
                root.route.clone(),
                root.tabs
                    .tabs()
                    .iter()
                    .map(|tab| tab.serialize().unwrap())
                    .collect::<Vec<_>>(),
            )
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    for selector in [
        "SIDEBAR_NEW_TAB",
        "SIDEBAR_WORKSPACE_NEW_TAB",
        "SIDEBAR_WORKSPACE:workspace-role",
        "SIDEBAR_WORKSPACE:workspace-crew",
    ] {
        assert!(visual.debug_bounds(selector).is_none());
        window
            .read_with(&visual, |root, cx| {
                assert!(root.remote_client.is_active());
                assert!(root.route == original.0);
                assert!(root.start_chat_modal.is_none());
                assert!(!root.front_page_sidebar().read(cx).has_project_editor());
                assert_eq!(
                    root.tabs
                        .tabs()
                        .iter()
                        .map(|tab| tab.serialize().unwrap())
                        .collect::<Vec<_>>(),
                    original.1
                );
            })
            .unwrap();
    }
}

#[test]
fn remote_chat_info_shows_host_worktree_on_open_and_tracks_connection() {
    use runner_core::companion::{Checkout, CheckoutKind};
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1213-m2-remote-info-")
        .tempdir()
        .unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let mut data = overview();
    let session = data.sessions.get_mut("s").unwrap();
    let host_path = r"C:\remote-host\repo\.worktrees\feat-chat";
    session.cwd = Some(host_path.into());
    session.status.status = Status::Stopped;
    session.checkout = Some(Checkout::Git {
        top: host_path.into(),
        main_checkout: r"C:\remote-host\repo".into(),
        kind: CheckoutKind::Linked,
        managed: true,
        branch: Some("feat/chat".into()),
        commit: Some("abc1234".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
        auto_base: Some("origin/main".into()),
    });
    fake.set_overview(data.clone());
    let window = add_window(&mut cx, &store, temp.path(), "remote-chat-info");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1400.), px(900.)));
    fn wait(
        visual: &mut VisualTestContext,
        what: &str,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            visual.run_until_parked();
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            visual.refresh().unwrap();
            visual.run_until_parked();
            if ready(visual) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
        }
    }
    wait(&mut visual, "remote chat pane header", |v| {
        v.debug_bounds("PANE_HEADER:s").is_some()
    });
    // Remote chat tabs never show the right side panel or its toggle (#1817).
    assert!(!window
        .read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
        .unwrap());
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());

    // Dispatch the real ToggleSessionInfo action (⌘I / Ctrl+Shift+I) on a remote chat while the
    // local background route is Roles: must open the remote chat's S2 Title Info popover (#1403).
    window
        .update(&mut visual, |root, window, cx| {
            root.chat_focus.focus(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleSessionInfo);
    let cwd_selector = format!("CHAT_PANEL_META {host_path}").leak();
    wait(
        &mut visual,
        "host worktree metadata on remote chat S2 Info popover",
        |v| {
            v.debug_bounds("S2_CHAT_INFO_CARD").is_some()
                && v.debug_bounds("CHAT_PANEL_WORKTREE_ROW").is_some()
                && v.debug_bounds("CHAT_PANEL_META feat/chat").is_some()
                && v.debug_bounds("INFO_WORKTREE_MARKER Worktree · from origin/main")
                    .is_some()
        },
    );
    assert!(
        visual.debug_bounds(cwd_selector).is_none(),
        "#1360 omits redundant cwd when equal to worktree root"
    );

    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "reconnecting"}),
    );
    wait(
        &mut visual,
        "offline chat Info drops the host worktree row and shows cwd",
        |v| {
            clients.read_with(v, |state, _| state.connection("host")) == Connection::Reconnecting
                && v.debug_bounds(cwd_selector).is_some()
                && v.debug_bounds("CHAT_PANEL_WORKTREE_ROW").is_none()
        },
    );
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "connected"}),
    );
    wait(&mut visual, "host reconnect applies", |v| {
        clients.read_with(v, |state, _| state.connection("host")) == Connection::Connected
    });
    let Some(Checkout::Git { branch, .. }) = &mut data.sessions.get_mut("s").unwrap().checkout
    else {
        unreachable!();
    };
    *branch = Some("feat/reconnected".into());
    fake.set_overview(data.clone());
    wait(
        &mut visual,
        "reconnected chat Info restores the host branch",
        |v| v.debug_bounds("CHAT_PANEL_META feat/reconnected").is_some(),
    );

    // Close first popover before switching panes.
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_focused_pane_info_popover(window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    let mut other_chat = data.sessions["s"].clone();
    let Some(Checkout::Git { top, branch, .. }) = &mut other_chat.checkout else {
        unreachable!();
    };
    *top = r"C:\remote-host\repo\.worktrees\feat-second".into();
    other_chat.cwd = Some(top.clone());
    *branch = Some("feat/second".into());
    data.sessions.insert("second".into(), other_chat);
    data.sessions.insert(
        "terminal".into(),
        serde_json::from_value(serde_json::json!({
            "kind": "shell", "title": "Host terminal", "runtime": "shell", "status": "stopped",
            "unread": false
        }))
        .unwrap(),
    );
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row", "sizes": [0.5, 0.5], "a": {"session": "s"},
        "b": {
            "split": "column", "sizes": [0.5, 0.5],
            "a": {"session": "second"}, "b": {"session": "terminal"}
        }
    }))
    .unwrap();
    fake.set_overview(data.clone());
    wait(&mut visual, "three remote panes", |v| {
        v.debug_bounds("PANE_HEADER:second").is_some()
            && v.debug_bounds("PANE_HEADER:terminal").is_some()
    });
    let focus = |visual: &mut VisualTestContext, session: &str| {
        window
            .update(visual, |root, _, cx| {
                let pane = root
                    .front_page_layout()
                    .unwrap()
                    .root
                    .leaves()
                    .into_iter()
                    .find(|pane| pane.session_id.as_deref() == Some(session))
                    .unwrap()
                    .id
                    .clone();
                root.focus_pane(&pane, cx);
            })
            .unwrap();
    };
    focus(&mut visual, "second");
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_focused_pane_info_popover(window, cx);
        })
        .unwrap();
    wait(
        &mut visual,
        "second remote chat branch in S2 popover",
        |v| v.debug_bounds("CHAT_PANEL_META feat/second").is_some(),
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_focused_pane_info_popover(window, cx);
        })
        .unwrap();

    focus(&mut visual, "s");
    data.sessions.get_mut("s").unwrap().checkout = None;
    fake.set_overview(data);
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_focused_pane_info_popover(window, cx);
        })
        .unwrap();
    wait(
        &mut visual,
        "older host Info without checkout metadata",
        |v| {
            v.debug_bounds(cwd_selector).is_some()
                && v.debug_bounds("CHAT_PANEL_WORKTREE_ROW").is_none()
        },
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_focused_pane_info_popover(window, cx);
        })
        .unwrap();
    wait(&mut visual, "S2 Info popover closed", |v| {
        v.debug_bounds("S2_CHAT_INFO_CARD").is_none()
    });
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
}

#[test]
fn remote_panel_defaults_closed_isolates_from_open_archive_and_snaps_across_remote_tabs() {
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1420-remote-panel-snap-")
        .tempdir()
        .unwrap();
    let folder = temp.path().join("archived-project");
    std::fs::create_dir_all(&folder).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&folder)
        .status()
        .unwrap()
        .success());
    std::fs::write(folder.join("notes.txt"), "archived\n").unwrap();

    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root, archived_at)
                 VALUES ('arch-local', 'Archived Local', 'stopped', 'codex', 'codex', ?1, ?1, '2026-11-20T00:00:00Z')",
                [folder.to_string_lossy().as_ref()],
            )
            .unwrap();
    });
    enable_front_page(&fake);
    let mut data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Remote project"}],
        "tabs": [
            {"id": "remote-tab-a", "project": "p", "name": "Remote A", "pinned": false, "panes": {"session": "sa"}, "shells": []},
            {"id": "remote-tab-b", "project": "p", "name": "Remote B", "pinned": false, "panes": {"session": "sb"}, "shells": []}
        ],
        "missions": [],
        "sessions": {
            "sa": {"kind": "chat", "title": "Remote A", "runtime": "codex", "status": "stopped", "unread": false},
            "sb": {"kind": "chat", "title": "Remote B", "runtime": "codex", "status": "stopped", "unread": false}
        }
    }))
    .unwrap();
    data.sidebar = None;
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-panel-snap");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1400.), px(900.)));

    fn wait(
        visual: &mut VisualTestContext,
        what: &str,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            visual.run_until_parked();
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            visual.refresh().unwrap();
            visual.run_until_parked();
            if ready(visual) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
        }
    }

    // 1. Open a local archived chat, open its side panel, and switch it to Changes.
    let archived = crate::DirectSessionEntry {
        session_id: "arch-local".into(),
        project_id: None,
        role_id: None,
        handle: None,
        agent_runtime: "codex".into(),
        agent_command: "codex".into(),
        agent_model: None,
        agent_effort: None,
        display_name: "Codex".into(),
        status: runner_core::protocol::model::SessionStatus::Stopped,
        title: Some("Archived Local".into()),
        live_title: None,
        cwd: Some(folder.to_string_lossy().into_owned()),
        execution_target: Default::default(),
        started_at: None,
        stopped_at: None,
        resumable: false,
        native_fork: false,
        forkable: false,
        agent_session_key: None,
        claude_account: None,
        pinned: false,
        archived_at: Some(chrono::Utc::now()),
    };
    window
        .update(&mut visual, |root, win, cx| {
            root.open_archived_chat(archived, win, cx);
        })
        .unwrap();
    visual.refresh().unwrap();
    visual.run_until_parked();
    assert!(!window
        .read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
        .unwrap());
    assert!(visual.debug_bounds("CHAT_PANEL_HEADER").is_none());

    window
        .update(&mut visual, |root, _, cx| {
            root.set_chat_panel_open(true, cx);
        })
        .unwrap();
    wait(&mut visual, "local archived chat panel opens", |v| {
        window
            .read_with(v, |root, cx| {
                root.chat_panel_is_open(cx) && root.side_panel.visibility.started_at.is_none()
            })
            .unwrap()
            && v.debug_bounds("PANEL_ACTIVITY Files active").is_some()
            && v.debug_bounds("PANEL_ACTIVITY Changes").is_some()
    });
    let changes_btn = visual.debug_bounds("PANEL_ACTIVITY Changes").unwrap();
    visual.simulate_click(changes_btn.center(), gpui::Modifiers::default());
    wait(&mut visual, "local archive switches to Changes", |v| {
        v.debug_bounds("PANEL_ACTIVITY Changes active").is_some()
    });

    // 2. Visit another computer in the same window while local route stays ArchivedChat:
    // remote tab A must default closed (snapped immediately to 0) without touching archive state.
    window.update(&mut visual, choose_host).unwrap();
    wait(&mut visual, "remote tab A renders closed", |v| {
        v.debug_bounds("PANE_HEADER:sa").is_some()
    });
    assert_eq!(
        window
            .read_with(&visual, |root, cx| (
                root.route.clone(),
                root.chat_panel_is_open(cx),
                root.side_panel.open,
                root.side_panel.visibility.target,
                root.side_panel.visibility.started_at.is_none(),
            ))
            .unwrap(),
        (crate::AppRoute::ArchivedChat, false, Some(true), 0., true)
    );
    // Remote chat tabs never render CHAT_SIDE_PANEL or CHAT_PANEL_TOGGLE (#1817),
    // and switching across remote tabs leaves the local archived chat's open panel isolated.
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
    let full_pane_width = visual.debug_bounds("PANE_ISLAND:p1").unwrap().size.width;

    // 4. Switch to remote tab B: full pane width, no side panel, no toggle.
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab-b".into()), cx);
        })
        .unwrap();
    visual.refresh().unwrap();
    assert!(
        visual.debug_bounds("PANE_HEADER:sb").is_some(),
        "first frame must show remote tab B"
    );
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
    assert_eq!(
        visual.debug_bounds("PANE_ISLAND:p1").unwrap().size.width,
        full_pane_width,
        "remote tab B must keep full pane width on its first frame"
    );

    // 5. Switch back to remote tab A: still no side panel or toggle, and local archive untouched.
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab-a".into()), cx);
        })
        .unwrap();
    visual.refresh().unwrap();
    assert!(visual.debug_bounds("PANE_HEADER:sa").is_some());
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
    assert_eq!(
        window
            .read_with(&visual, |root, _| root.side_panel.open)
            .unwrap(),
        Some(true),
        "remote tab switches must not overwrite local archived chat panel state"
    );

    // 6. Return to This computer: the local archive still has its panel open on Changes
    // and snaps straight back to open without animating from remote tab A's collapsed state.
    window
        .update(&mut visual, |root, win, cx| {
            root.choose_computer(computers()[0].clone(), false, win, cx);
        })
        .unwrap();
    visual.refresh().unwrap();
    assert_eq!(
        window
            .read_with(&visual, |root, cx| (
                root.remote_client.is_local(),
                root.route.clone(),
                root.chat_panel_is_open(cx),
                root.side_panel.visibility.target,
                root.side_panel.visibility.started_at.is_none(),
            ))
            .unwrap(),
        (true, crate::AppRoute::ArchivedChat, true, 1., true)
    );
    assert!(visual
        .debug_bounds("PANEL_ACTIVITY Changes active")
        .is_some());
    assert!(visual
        .debug_bounds("CHAT_SIDE_PANEL")
        .is_some_and(|b| (f32::from(b.size.width) - 300.).abs() <= 1.));
}

#[test]
fn remote_sidebar_node_metadata_preserves_mixed_order_and_updates_placement() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let mut data = sidebar_overview();
    data.projects.insert(
        0,
        runner_core::companion::Project {
            id: "q".into(),
            name: "Other project".into(),
        },
    );
    data.sidebar = Some(serde_json::from_value(serde_json::json!([
        {"kind":"tab","id":"recent-tab","parent":null,"position":1,"pinnedPosition":null},
        {"kind":"tab","id":"remote-tab","parent":"p","position":0,"pinnedPosition":1},
        {"kind":"project","id":"q","parent":null,"position":1,"pinnedPosition":null},
        {"kind":"mission","id":"project-mission","parent":"p","position":1,"pinnedPosition":null},
        {"kind":"mission","id":"pinned-mission","parent":"p","position":2,"pinnedPosition":0},
        {"kind":"tab","id":"project-tab","parent":"p","position":2,"pinnedPosition":null},
        {"kind":"mission","id":"remote-mission","parent":null,"position":0,"pinnedPosition":null},
        {"kind":"project","id":"p","parent":null,"position":0,"pinnedPosition":null},
        {"kind":"futureKind","id":"future","parent":null,"position":3,"pinnedPosition":null}
    ])).unwrap());
    fake.set_overview(data.clone());
    let window = add_window(&mut cx, &store, temp.path(), "sidebar-node-order");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let project = visual.debug_bounds("SIDEBAR_PROJECT:p").unwrap();
    visual.simulate_click(project.center(), Default::default());
    visual.run_until_parked();
    let before = |visual: &mut VisualTestContext, a, b| {
        assert!(
            visual.debug_bounds(a).unwrap().top() < visual.debug_bounds(b).unwrap().top(),
            "{a} must precede {b}"
        );
    };
    before(
        &mut visual,
        "SIDEBAR_ITEM_TITLE:Pinned mission",
        "SIDEBAR_ITEM_TITLE:Remote tab",
    );
    before(&mut visual, "SIDEBAR_PROJECT:p", "SIDEBAR_PROJECT:q");
    before(
        &mut visual,
        "SIDEBAR_ITEM_TITLE:Project mission",
        "SIDEBAR_ITEM_TITLE:Project tab",
    );
    before(
        &mut visual,
        "SIDEBAR_ITEM_TITLE:Remote mission",
        "SIDEBAR_ITEM_TITLE:Recent tab",
    );
    let moved = data
        .sidebar
        .as_mut()
        .unwrap()
        .iter_mut()
        .find(|node| node.id == "project-tab")
        .unwrap();
    moved.parent = None;
    moved.position = -1;
    data.tabs
        .iter_mut()
        .find(|tab| tab.id == "project-tab")
        .unwrap()
        .project = None;
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer":"host","overview":data}),
    );
    visual.run_until_parked();
    before(
        &mut visual,
        "SIDEBAR_SECTION:RECENTS",
        "SIDEBAR_ITEM_TITLE:Project tab",
    );
    before(
        &mut visual,
        "SIDEBAR_ITEM_TITLE:Project tab",
        "SIDEBAR_ITEM_TITLE:Remote mission",
    );
    data.sidebar = Some(Vec::new());
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer":"host","overview":data}),
    );
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Remote tab")
        .is_none());
    assert!(visual.debug_bounds("SIDEBAR_PROJECT:p").is_none());
}

#[test]
fn remote_status_adapter_keeps_reasons_and_shared_rollup_priority() {
    use runner_app::ui::agent_status::{StatusKind, StatusPresentation, StatusRollup};
    use runner_core::companion::{NeedsYouReason, SessionStatus};
    for (status, reason, kind) in [
        (
            Status::NeedsYou,
            Some(NeedsYouReason::Approval),
            StatusKind::Approval,
        ),
        (
            Status::NeedsYou,
            Some(NeedsYouReason::Answer),
            StatusKind::Answer,
        ),
        (
            Status::NeedsYou,
            Some(NeedsYouReason::Unknown),
            StatusKind::NeedsYou,
        ),
        (Status::NeedsYou, None, StatusKind::NeedsYou),
        (
            Status::NeedsYou,
            Some(NeedsYouReason::Unrecognized("future".into())),
            StatusKind::NeedsYou,
        ),
        (
            Status::Unrecognized("future".into()),
            None,
            StatusKind::Idle,
        ),
        (Status::Working, None, StatusKind::Working),
        (Status::Idle, None, StatusKind::Idle),
        (Status::Starting, None, StatusKind::Starting),
        (Status::Stopped, None, StatusKind::Stopped),
        (Status::Error, None, StatusKind::Error),
    ] {
        for unread in [false, true] {
            let wire = SessionStatus {
                startup_error: None,
                codex_workspace_error: None,
                status: status.clone(),
                reason: reason.clone(),
                unread,
                error_acknowledged: false,
                interrupted_since: None,
            };
            let mapped = model::agent_status(&wire);
            let presentation = StatusPresentation::new(&mapped);
            assert_eq!(presentation.kind, kind);
            assert!(!presentation.estimated);
            let back = SessionStatus::from(&mapped);
            assert_eq!(back.status, wire.status.effective());
            assert_eq!(back.unread, unread);
            assert_eq!(
                back.reason,
                (status == Status::NeedsYou).then_some(
                    reason
                        .clone()
                        .unwrap_or(NeedsYouReason::Unknown)
                        .effective()
                )
            );
        }
    }
    let interrupted = model::agent_status(&SessionStatus {
        startup_error: None,
        codex_workspace_error: None,
        status: Status::Idle,
        reason: None,
        unread: false,
        error_acknowledged: false,
        interrupted_since: Some(5),
    });
    assert_eq!(
        StatusPresentation::new(&interrupted).kind,
        StatusKind::Interrupted
    );
    assert_eq!(SessionStatus::from(&interrupted).interrupted_since, Some(5));
    let mut rollup = StatusRollup {
        entries: [
            ("unread", Status::Idle, None, true),
            ("work", Status::Working, None, false),
            (
                "approval",
                Status::NeedsYou,
                Some(NeedsYouReason::Approval),
                false,
            ),
            (
                "answer",
                Status::NeedsYou,
                Some(NeedsYouReason::Answer),
                false,
            ),
            ("error", Status::Error, None, false),
        ]
        .into_iter()
        .map(|(id, status, reason, unread)| {
            (
                id.into(),
                model::agent_status(&SessionStatus {
                    startup_error: None,
                    codex_workspace_error: None,
                    status,
                    reason,
                    unread,
                    error_acknowledged: false,
                    interrupted_since: None,
                }),
            )
        })
        .collect(),
    };
    assert_eq!(rollup.target(), Some("error"));
    assert_eq!(
        rollup.tooltip(),
        "1 error · 1 approval needed · 1 answer needed · 1 working · 1 unread response"
    );
    rollup.entries.pop();
    assert_eq!(rollup.target(), Some("approval"));
    rollup.entries.drain(2..);
    assert_eq!(rollup.target(), Some("work"));
    rollup.entries.pop();
    assert_eq!(rollup.target(), Some("unread"));
}

#[test]
fn remote_sidebar_reuses_local_status_indicators_and_tracks_pushes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for mission in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        let mut data = overview();
        if mission {
            data.tabs.clear();
            data.missions[0]
                .members
                .push(runner_core::companion::Member {
                    handle: "coder".into(),
                    session: "s".into(),
                    lead: true,
                });
        } else {
            data.missions.clear();
        }
        fake.set_overview(data.clone());
        let window = add_window(&mut cx, &store, temp.path(), "shared-sidebar-status");
        window
            .update(&mut cx, |root, window, cx| {
                root.choose_computer(computers()[1].clone(), false, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        for (status, reason, unread, acknowledged, glyph) in [
            ("needsYou", Some("approval"), true, false, Some("Approval")),
            ("needsYou", Some("answer"), false, false, Some("Answer")),
            ("needsYou", None, false, false, Some("NeedsYou")),
            ("needsYou", Some("future"), false, false, Some("NeedsYou")),
            ("future", None, false, false, None),
            ("working", None, true, false, Some("Working")),
            ("idle", None, true, false, Some("Unread")),
            ("error", None, true, false, Some("Error")),
            ("error", None, false, true, None),
            ("error", None, false, false, Some("Error")),
            ("starting", None, false, false, None),
            ("stopped", None, false, false, None),
            ("idle", None, false, false, None),
        ] {
            data.sessions.get_mut("s").unwrap().status = serde_json::from_value(
                serde_json::json!({"status": status, "reason": reason, "unread": unread, "errorAcknowledged": acknowledged}),
            )
            .unwrap();
            if status == "working" || reason == Some("answer") || acknowledged {
                fake.emit(
                    "remote/session-status",
                    serde_json::json!({"computer":"host","status":{"session":"s","status":status,"reason":reason,"unread":unread,"errorAcknowledged":acknowledged}}),
                );
            } else {
                fake.emit(
                    "remote/overview",
                    serde_json::json!({"computer":"host","overview":data}),
                );
            }
            visual.run_until_parked();
            if mission {
                window
                    .update(&mut visual, |root, _, cx| {
                        root.remote_client.workspace_mut().unwrap().active = None;
                        cx.notify();
                    })
                    .unwrap();
                visual.run_until_parked();
            }
            let row = visual.debug_bounds("REMOTE_SIDEBAR_ROW").unwrap();
            for (candidate, selector) in [
                ("Approval", "STATUS_ROLLUP:Approval"),
                ("Answer", "STATUS_ROLLUP:Answer"),
                ("NeedsYou", "STATUS_ROLLUP:NeedsYou"),
                ("Working", "STATUS_ROLLUP:Working"),
                ("Unread", "STATUS_ROLLUP:Unread"),
                ("Error", "STATUS_ROLLUP:Error"),
            ] {
                let bounds = visual.debug_bounds(selector);
                assert_eq!(bounds.is_some(), glyph == Some(candidate), "{status}");
                if let Some(bounds) = bounds {
                    assert!(bounds.top() >= row.top() && bounds.bottom() <= row.bottom());
                }
            }
            if glyph == Some("Unread") {
                let dot = visual.debug_bounds("STATUS_ROLLUP_UNREAD_DOT").unwrap();
                assert_eq!(dot.size, size(px(6.), px(6.)));
            }
        }
        if mission {
            data.missions[0].asks.push(runner_core::companion::Ask {
                question: "q".into(),
                from: "coder".into(),
                prompt: "Continue?".into(),
                choices: None,
            });
            fake.emit(
                "remote/overview",
                serde_json::json!({"computer":"host","overview":data}),
            );
            visual.run_until_parked();
            assert!(visual.debug_bounds("STATUS_ROLLUP:Answer").is_some());
        }
        assert!(fake.enrolls.load(Ordering::SeqCst) == 0);
        assert!(fake.input.lock().unwrap().is_empty());
        assert!(fake.takes.lock().unwrap().is_empty());
    }
}

#[test]
fn remote_error_acknowledgement_preserves_local_rollup_priority() {
    use runner_app::ui::agent_status::StatusRollup;
    use runner_core::protocol::{AgentStatus, Lifecycle};
    for error_since in [Some(100), None] {
        let local = AgentStatus {
            lifecycle: Lifecycle::Error,
            error_since,
            ..Default::default()
        };
        let wire = runner_core::companion::SessionStatus::from(&local);
        let remote = model::agent_status(&wire);
        assert_eq!(remote.lifecycle, local.lifecycle);
        assert_eq!(
            StatusRollup::priority(&remote),
            StatusRollup::priority(&local)
        );
    }
}

#[test]
fn selecting_a_stopped_remote_chat_acknowledges_only_its_visible_attention() {
    for supported in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        if supported {
            fake.features.lock().unwrap().push("markViewed".into());
        }
        let mut data = overview();
        data.sessions.get_mut("s").unwrap().status.status = Status::Error;
        data.sessions
            .insert("hidden".into(), data.sessions["s"].clone());
        fake.set_overview(data.clone());
        cx.run_until_parked();
        let window = add_window(&mut cx, &store, temp.path(), "acknowledge-remote-error");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        assert_eq!(fake.request_count("markViewed"), 0);
        window
            .update(&mut cx, |root, _, cx| {
                root.select_remote_item(workspace::Item::Tab("remote-tab".into()), cx);
            })
            .unwrap();
        cx.run_until_parked();
        let requests = action_trace(&fake, "markViewed");
        assert_eq!(requests.len(), usize::from(supported));
        if supported {
            assert_eq!(requests[0]["session"], "s");
        }
        assert!(fake.attaches.lock().unwrap().is_empty());
        assert_eq!(fake.request_count("resume"), 0);
        assert_eq!(fake.request_count("restart"), 0);

        data.sessions
            .get_mut("s")
            .unwrap()
            .status
            .error_acknowledged = true;
        data.sessions.get_mut("s").unwrap().status.unread = false;
        fake.set_overview(data);
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, cx| {
                root.select_remote_item(workspace::Item::Tab("remote-tab".into()), cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(fake.request_count("markViewed"), requests.len());
    }
}

#[test]
fn remote_sidebar_groups_pins_projects_and_recents_and_collapses_project_children() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let mut data = sidebar_overview();
    fake.set_overview(data.clone());
    let window = add_window(&mut cx, &store, temp.path(), "sidebar-structure");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let project = visual.debug_bounds("SIDEBAR_PROJECT:p").unwrap();
    visual.simulate_click(project.center(), Default::default());
    visual.run_until_parked();
    let local_settings = store.read_with(&visual, |store, _| {
        (
            store.settings.sidebar_projects_open,
            store.settings.sidebar_chats_open,
            store.settings.sidebar_collapsed_projects.clone(),
        )
    });
    let pinned = visual.debug_bounds("SIDEBAR_SECTION:PINNED").unwrap();
    let projects = visual.debug_bounds("SIDEBAR_SECTION:PROJECTS").unwrap();
    let recents = visual.debug_bounds("SIDEBAR_SECTION:RECENTS").unwrap();
    assert!(pinned.top() < projects.top() && projects.top() < recents.top());
    for selector in [
        "SIDEBAR_ITEM_TITLE:Remote tab",
        "SIDEBAR_ITEM_TITLE:Pinned mission",
    ] {
        let row = visual.debug_bounds(selector).unwrap();
        assert!(row.top() > pinned.bottom() && row.bottom() < projects.top());
    }
    let project = visual.debug_bounds("SIDEBAR_PROJECT:p").unwrap();
    let child = visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Project tab")
        .unwrap();
    let recent = visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Recent tab")
        .unwrap();
    assert!(child.top() > project.bottom() && child.bottom() < recents.top());
    assert!(child.left() > recent.left());
    assert!(recent.top() > recents.bottom());
    assert!(
        visual
            .debug_bounds("SIDEBAR_ITEM_TITLE:Remote mission")
            .unwrap()
            .top()
            > recents.bottom()
    );
    assert!(visual.debug_bounds("SIDEBAR_SECTION:MISSIONS").is_none());
    visual.simulate_click(project.center(), Default::default());
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Project tab")
        .is_none());
    assert!(visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Project mission")
        .is_none());
    assert!(visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Remote tab")
        .is_some());
    visual.simulate_click(project.center(), Default::default());
    visual.run_until_parked();
    let child = visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Project tab")
        .unwrap();
    visual.simulate_click(child.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("PANE_HEADER:s").is_some());
    data.tabs[1].pinned = true;
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer":"host","overview":data}),
    );
    visual.run_until_parked();
    let moved = visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Project tab")
        .unwrap();
    let projects = visual.debug_bounds("SIDEBAR_SECTION:PROJECTS").unwrap();
    assert!(moved.bottom() < projects.top());
    visual.simulate_click(
        point(projects.left() + px(24.), projects.center().y),
        Default::default(),
    );
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_PROJECT:p").is_none());
    assert!(visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Remote tab")
        .is_some());
    visual.simulate_click(
        point(projects.left() + px(24.), projects.center().y),
        Default::default(),
    );
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_PROJECT:p").is_some());
    let recents = visual.debug_bounds("SIDEBAR_SECTION:RECENTS").unwrap();
    visual.simulate_click(
        point(recents.left() + px(24.), recents.center().y),
        Default::default(),
    );
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Recent tab")
        .is_none());
    assert_eq!(
        store.read_with(&visual, |store, _| (
            store.settings.sidebar_projects_open,
            store.settings.sidebar_chats_open,
            store.settings.sidebar_collapsed_projects.clone()
        )),
        local_settings
    );
}

#[test]
fn remote_sidebar_uses_session_titles_for_unnamed_tabs_and_tracks_overview_updates() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            let mut data = overview();
            data.tabs[0].name.clear();
            data.sessions.get_mut("s").unwrap().title = "Project chat title".into();
            let mut recent = data.tabs[0].clone();
            recent.id = "recent".into();
            recent.project = None;
            recent.panes = runner_core::companion::Pane::Leaf {
                session: Some("recent-session".into()),
            };
            let mut session = data.sessions["s"].clone();
            session.title = "Recent chat title".into();
            data.sessions.insert("recent-session".into(), session);
            data.tabs.push(recent);
            fake.set_overview(data.clone());
            let window = add_window(&mut cx, &store, temp.path(), "remote-titles");
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(computers()[1].clone(), false, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            for selector in [
                "SIDEBAR_ITEM_TITLE:Project chat title",
                "SIDEBAR_ITEM_TITLE:Recent chat title",
                "PANE_TITLE:Project chat title",
            ] {
                let bounds = visual.debug_bounds(selector).expect(selector);
                assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
            }
            data.sessions.get_mut("s").unwrap().title = "Updated chat title".into();
            fake.emit(
                "remote/overview",
                serde_json::json!({"computer":"host","overview":data}),
            );
            visual.run_until_parked();
            assert!(visual
                .debug_bounds("SIDEBAR_ITEM_TITLE:Project chat title")
                .is_none());
            assert!(visual
                .debug_bounds("SIDEBAR_ITEM_TITLE:Updated chat title")
                .is_some());
            assert!(visual
                .debug_bounds("PANE_TITLE:Updated chat title")
                .is_some());
            data.tabs[0].name = "Named tab".into();
            fake.emit(
                "remote/overview",
                serde_json::json!({"computer":"host","overview":data}),
            );
            visual.run_until_parked();
            assert!(visual
                .debug_bounds("SIDEBAR_ITEM_TITLE:Named tab")
                .is_some());
            assert!(visual
                .debug_bounds("PANE_TITLE:Updated chat title")
                .is_some());
            data.tabs[0].name.clear();
            data.tabs[0].panes = runner_core::companion::Pane::Split {
                split: runner_core::companion::SplitDirection::Row,
                sizes: [0.5, 0.5],
                a: Box::new(runner_core::companion::Pane::Leaf {
                    session: Some("recent-session".into()),
                }),
                b: Box::new(runner_core::companion::Pane::Leaf {
                    session: Some("s".into()),
                }),
            };
            fake.emit(
                "remote/overview",
                serde_json::json!({"computer":"host","overview":data}),
            );
            visual.run_until_parked();
            assert!(visual
                .debug_bounds("PANE_TITLE:Recent chat title")
                .is_some());
            data.tabs[0].panes = runner_core::companion::Pane::Leaf { session: None };
            fake.emit(
                "remote/overview",
                serde_json::json!({"computer":"host","overview":data}),
            );
            visual.run_until_parked();
            let empty = match locale {
                Locale::English => "PANE_TITLE:Empty tab",
                Locale::SimplifiedChinese => "PANE_TITLE:空标签页",
            };
            assert!(visual.debug_bounds("START_SURFACE").is_some());
            window
                .read_with(&visual, |root, cx| {
                    assert_eq!(
                        root.tab_label(root.front_page_layout().unwrap(), cx),
                        empty.trim_start_matches("PANE_TITLE:")
                    )
                })
                .unwrap();
            data.tabs[0].panes = runner_core::companion::Pane::Leaf {
                session: Some("s".into()),
            };
            data.sessions.get_mut("s").unwrap().title.clear();
            fake.emit(
                "remote/overview",
                serde_json::json!({"computer":"host","overview":data}),
            );
            visual.run_until_parked();
            assert!(visual.debug_bounds("SIDEBAR_ITEM_TITLE:Codex").is_some());
            assert!(visual.debug_bounds("PANE_TITLE:Codex").is_some());
        });
    }
}

#[test]
fn signing_out_returns_every_window_to_this_computer() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let first = add_window(&mut cx, &store, temp.path(), "remote-disable-first");
    let second = add_window(&mut cx, &store, temp.path(), "remote-disable-second");
    for window in [first, second] {
        window
            .update(&mut cx, |root, window, cx| {
                root.visit_computer(computers()[1].clone(), window, cx)
            })
            .unwrap();
    }
    cx.run_until_parked();
    for window in [first, second] {
        window
            .read_with(&cx, |root, _| assert!(root.remote_client.is_active()))
            .unwrap();
    }
    *fake.status.lock().unwrap() = RemoteStatus::default();
    fake.emit(
        "remote/status",
        serde_json::to_value(RemoteStatus::default()).unwrap(),
    );
    store.update(&mut cx, |store, cx| {
        store.remote_status = Some(RemoteStatus::default());
        cx.notify();
    });
    cx.run_until_parked();
    for window in [first, second] {
        window
            .read_with(&cx, |root, _| {
                assert!(root.remote_client.is_local());
                assert!(!root.remote_client.ui.picker_open);
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        assert!(visual.debug_bounds("SIDEBAR_HOST_BUTTON").is_some());
        assert!(visual.debug_bounds("HOST_BUTTON_ATTENTION").is_none());
        assert!(visual.debug_bounds("SIDEBAR_SETTINGS").is_some());
    }
    assert!(fake
        .follows
        .lock()
        .unwrap()
        .contains(&("host".into(), false)));
}

#[test]
fn remote_window_and_picker_render_all_connection_states_and_preserve_local_tabs() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, clients) = fixture(&mut cx, temp.path());
            *fake.controller.lock().unwrap() = TerminalController::HostDesktop;
            let window = add_window(&mut cx, &store, temp.path(), "remote-ui");
            window.update(&mut cx, |root, _, _| {
                let mut layout = PaneLayout::single(Some("local-only"), &["local-only".into()]);
                layout.split("p1", SplitOrientation::Row).unwrap();
                let node: runner_core::protocol::node::NodeRow = serde_json::from_value(serde_json::json!({"id":"local-tab","parent_id":null,"position":0,"type":"tab","name":"Local tab","ref_id":null,"layout":layout.serialize().unwrap(),"pinned_position":null,"last_completed_at":null,"last_viewed_at":null,"created_at":"2026-10-23T00:00:00Z"})).unwrap();
                root.tabs = TabSet::from_rows(&[node]);
            }).unwrap();
            let original = window
                .read_with(&cx, |root, _| {
                    root.tabs
                        .tabs()
                        .iter()
                        .map(|tab| tab.serialize().unwrap())
                        .collect::<Vec<_>>()
                })
                .unwrap();
            let original_route = window.read_with(&cx, |root, _| root.route.clone()).unwrap();
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(computers()[1].clone(), false, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            for variant in [
                theme::ThemeVariant::Carbon,
                theme::ThemeVariant::RunnerLight,
            ] {
                theme::set_active_variant(variant);
                window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                assert!(visual.debug_bounds("REMOTE_SIDEBAR_ROW").is_some());
                assert!(visual.debug_bounds("REMOTE_DISABLED_CREATE").is_none());
                assert!(visual.debug_bounds("REMOTE_CONNECTION_ROW").is_none());
                assert!(visual.debug_bounds("SIDEBAR_HOST_BUTTON").is_some());
                assert!(visual.debug_bounds("SIDEBAR_SETTINGS").is_some());
                crate::theme_snapshot::assert_border(
                    &mut visual,
                    "SIDEBAR_HOST_BUTTON",
                    theme::with_alpha(theme::accent(), 0.4),
                );
                assert!(visual.debug_bounds("CONTROL_BAR").is_some());
                assert!(visual.debug_bounds("REMOTE_RECONNECTING_PILL").is_none());
            }
            for (state, error, expected) in [
                ("reconnecting", "", Connection::Reconnecting),
                ("disconnected", "route closed", Connection::Unreachable),
                (
                    "disconnected",
                    "Remote channel: unknownDevice.",
                    Connection::Revoked,
                ),
            ] {
                fake.emit(
                    "remote/connection",
                    serde_json::json!({"computer":"host","state":state,"error":error}),
                );
                cx.run_until_parked();
                assert!(
                    clients.read_with(&cx, |clients, _| clients.connection("host")) == expected
                );
                window
                    .read_with(&cx, |root, _| {
                        assert_eq!(
                            root.current_subjects(),
                            vec![runner_core::protocol::window::Subject::RemoteChat {
                                computer: "host".into(),
                                session: "s".into(),
                            }]
                        );
                    })
                    .unwrap();
                window
                    .update(&mut cx, |root, _, cx| {
                        root.remote_client.ui.picker_open = true;
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                if expected == Connection::Reconnecting {
                    let pill = visual.debug_bounds("REMOTE_RECONNECTING_PILL").unwrap();
                    let viewport = visual.update(|window, _| window.viewport_size());
                    assert_eq!(pill.size.height, px(32.));
                    assert!(pill.size.width <= px(600.) && pill.size.width < viewport.width);
                    crate::theme_snapshot::assert_fill_color(
                        &mut visual,
                        "REMOTE_RECONNECTING_PILL",
                        Some(theme::panel()),
                    );
                    crate::theme_snapshot::assert_border(
                        &mut visual,
                        "REMOTE_RECONNECTING_PILL",
                        theme::surface_border(theme::warning()),
                    );
                } else {
                    assert!(visual.debug_bounds("REMOTE_RECONNECTING_PILL").is_none());
                }
                crate::theme_snapshot::assert_border(
                    &mut visual,
                    "SIDEBAR_HOST_BUTTON",
                    theme::with_alpha(picker::host_tone(expected, LinkQuality::Good), 0.4),
                );
                assert!(visual.debug_bounds("REMOTE_CONNECTION_ROW").is_none());
                assert!(visual.debug_bounds("COMPUTER_PICKER_CONNECTION").is_some());
                assert!(visual.debug_bounds("COMPUTER_PICKER_CHECK").is_some());
                assert!(visual.debug_bounds("COMPUTER_ROW_ATTENTION").is_none());
                window
                    .update(&mut cx, |root, _, cx| {
                        root.remote_client.ui.picker_open = false;
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
            }
            window
                .update(&mut cx, |root, _, cx| {
                    root.remote_client.ui.picker_open = true;
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(visual.debug_bounds("COMPUTER_PICKER_ROW").is_some());
            window
                .update(&mut cx, |root, window, cx| {
                    root.return_to_this_computer(window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    assert!(root.remote_client.is_local());
                    assert_eq!(root.route, original_route);
                    assert_eq!(
                        root.tabs
                            .tabs()
                            .iter()
                            .map(|tab| tab.serialize().unwrap())
                            .collect::<Vec<_>>(),
                        original
                    );
                })
                .unwrap();
            assert!(fake.cancels.load(Ordering::SeqCst) > 0);
            assert_eq!(
                fake.follows.lock().unwrap().last(),
                Some(&("host".into(), false))
            );
        });
    }
}

#[test]
fn host_button_sits_in_the_footer_and_the_popup_puts_this_computer_first() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let [this, host] = <[Computer; 2]>::try_from(computers()).ok().unwrap();
    let mut this = this;
    this.info.hostname = "Jasons-MacBook-Air".into();
    let mut host = host;
    host.info.hostname = "build-server".into();
    *fake.computers.lock().unwrap() = vec![host.clone(), this.clone()];
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "host-button");
    window
        .update(&mut cx, |root, _, cx| {
            root.usage.installed = vec![runner_core::protocol::model::Runtime::Codex];
            cx.notify();
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.run_until_parked();
    for remote in [false, true] {
        let footer = visual.debug_bounds("SIDEBAR_FOOTER_ROW").unwrap();
        let usage = visual.debug_bounds("SIDEBAR_USAGE");
        let status = visual.debug_bounds("SIDEBAR_LINK_STATUS");
        assert_eq!(usage.is_some(), !remote);
        assert!(status.is_none());
        let left = usage;
        let button = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
        let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
        assert!(left.is_none_or(|left| left.right() <= button.left()));
        assert!(button.right() <= gear.left());
        assert_eq!(button.size, gear.size);
        assert_eq!(button.top(), gear.top());
        assert!(button.top() >= footer.top() && button.bottom() <= footer.bottom());
        assert!(visual.debug_bounds("REMOTE_CONNECTION_ROW").is_none());
        crate::theme_snapshot::assert_fill_color(
            &mut visual,
            "SIDEBAR_HOST_BUTTON",
            remote.then(|| theme::with_alpha(theme::accent(), 0.08)),
        );
        visual.simulate_click(button.center(), Default::default());
        visual.run_until_parked();
        if !remote {
            crate::theme_snapshot::assert_fill_color(
                &mut visual,
                "SIDEBAR_HOST_BUTTON",
                Some(theme::chrome_selected()),
            );
        }
        let panel = visual.debug_bounds("COMPUTER_PICKER_PANEL").unwrap();
        assert!(panel.bottom() < button.top());
        let this_row = visual.debug_bounds("COMPUTER_PICKER_ROW").unwrap();
        let divider = visual.debug_bounds("COMPUTER_PICKER_DIVIDER").unwrap();
        let remote_row = visual.debug_bounds("COMPUTER_PICKER_REMOTE_ROW").unwrap();
        let settings = visual.debug_bounds("COMPUTER_PICKER_SETTINGS").unwrap();
        assert!(panel.contains(&this_row.origin));
        assert!(this_row.top() < remote_row.top());
        assert!(this_row.bottom() <= divider.top());
        assert!(divider.bottom() <= remote_row.top());
        assert!(remote_row.bottom() <= settings.top());
        crate::theme_snapshot::assert_fill_color(
            &mut visual,
            "COMPUTER_PICKER_SELF_TILE",
            Some(if remote {
                theme::raised()
            } else {
                theme::with_alpha(theme::accent(), 0.14)
            }),
        );
        if remote {
            crate::theme_snapshot::assert_fill_color(
                &mut visual,
                "COMPUTER_PICKER_ACTIVE_REMOTE_TILE",
                Some(theme::with_alpha(theme::accent(), 0.14)),
            );
        }
        let check = visual.debug_bounds("COMPUTER_PICKER_CHECK").unwrap();
        let checked = if remote { remote_row } else { this_row };
        assert!(checked.contains(&check.center()));
        assert_eq!(
            visual.debug_bounds("COMPUTER_PICKER_CONNECTION").is_some(),
            remote
        );
        if remote {
            visual.simulate_click(this_row.center(), Default::default());
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| assert!(root.remote_client.is_local()))
                .unwrap();
            assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
        } else {
            visual.simulate_click(remote_row.center(), Default::default());
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| assert!(root.remote_client.is_active()))
                .unwrap();
        }
    }
    assert_eq!(picker::computer_glyph(&this), "laptop.svg");
    assert_eq!(picker::computer_glyph(&host), "server.svg");
    assert_eq!(picker::computer_glyph(&computers()[1]), "monitor.svg");
}

#[test]
fn remote_access_settings_row_opens_this_computers_remote_pane() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for remote in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, _, _) = fixture(&mut cx, temp.path());
        let window = add_window(&mut cx, &store, temp.path(), "picker-settings");
        if remote {
            window.update(&mut cx, choose_host).unwrap();
        }
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        let button = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
        visual.simulate_click(button.center(), Default::default());
        visual.run_until_parked();
        let row = visual.debug_bounds("COMPUTER_PICKER_SETTINGS").unwrap();
        visual.simulate_click(row.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
        window
            .read_with(&visual, |root, _| {
                assert_eq!(root.remote_client.is_active(), remote);
                assert_eq!(root.route, AppRoute::Settings);
                assert_eq!(
                    root.settings_page.pane,
                    crate::surfaces::settings::page::SettingsPane::Remote
                );
            })
            .unwrap();
        let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
        visual.simulate_click(back.center(), Default::default());
        visual.run_until_parked();
        window
            .read_with(&visual, |root, _| {
                assert_eq!(root.remote_client.is_active(), remote);
                assert_ne!(root.route, AppRoute::Settings);
            })
            .unwrap();
    }
}

#[test]
fn popup_keeps_the_shown_computer_when_the_directory_drops_it() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "dropped-host");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    *fake.computers.lock().unwrap() = vec![computers()[0].clone()];
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    let button = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(button.center(), Default::default());
    visual.run_until_parked();
    assert!(clients.read_with(&visual, |clients, _| clients
        .computers
        .iter()
        .all(|computer| computer.id != "host")));
    window
        .read_with(&visual, |root, _| assert!(root.remote_client.is_active()))
        .unwrap();
    let this_row = visual.debug_bounds("COMPUTER_PICKER_ROW").unwrap();
    let remote_row = visual.debug_bounds("COMPUTER_PICKER_REMOTE_ROW").unwrap();
    assert!(this_row.top() < remote_row.top());
    let check = visual.debug_bounds("COMPUTER_PICKER_CHECK").unwrap();
    assert!(remote_row.contains(&check.center()));
    assert!(visual.debug_bounds("COMPUTER_PICKER_CONNECTION").is_some());
    visual.simulate_click(this_row.center(), Default::default());
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| assert!(root.remote_client.is_local()))
        .unwrap();
}

#[test]
fn switching_to_another_computer_closes_the_usage_popover_for_good() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "usage-closes-remote");
    window
        .update(&mut cx, |root, _, cx| {
            root.usage.installed = vec![runner_core::protocol::model::Runtime::Codex];
            cx.notify();
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.run_until_parked();
    let usage = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
    visual.simulate_click(usage.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_some());
    window
        .update(&mut visual, |root, window, cx| {
            choose_host(root, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_none());
    assert!(window
        .read_with(&visual, |root, _| !root.usage.open)
        .unwrap());
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_USAGE").is_some());
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_none());
}

#[test]
fn popup_bars_and_colours_change_at_each_latency_boundary() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for (ms, bars, quality, tone, text_color) in [
        (99, 4, LinkQuality::Good, theme::accent(), theme::faint()),
        (100, 3, LinkQuality::Good, theme::accent(), theme::faint()),
        (199, 3, LinkQuality::Good, theme::accent(), theme::faint()),
        (
            200,
            2,
            LinkQuality::Slow,
            theme::warning(),
            theme::warning(),
        ),
        (
            499,
            2,
            LinkQuality::Slow,
            theme::warning(),
            theme::warning(),
        ),
        (500, 1, LinkQuality::Poor, theme::danger(), theme::danger()),
    ] {
        assert_eq!(LinkQuality::Good.after(ms), quality);
        let status = picker::connection_status(
            Connection::Connected,
            Some(ms),
            None,
            false,
            quality,
            "Studio",
        );
        assert_eq!(status.mark, picker::LinkMark::Bars(bars));
        assert_eq!(status.mark_color, tone);
        assert_eq!(status.text_color, text_color);
        assert_eq!(status.text, format!("{ms} ms · relay · encrypted"));
        assert_eq!(
            picker::host_tone(Connection::Connected, quality),
            status.mark_color
        );
    }
}

#[test]
fn popup_marks_cover_each_connection_state() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    use picker::LinkMark::{Icon, None as NoMark};
    for (connection, lacks_ping, mark, mark_color, text_color) in [
        (
            Connection::Opening,
            false,
            Icon("loader-circle.svg"),
            theme::muted(),
            theme::faint(),
        ),
        (
            Connection::Connected,
            false,
            Icon("loader-circle.svg"),
            theme::muted(),
            theme::faint(),
        ),
        (
            Connection::Connected,
            true,
            NoMark,
            theme::muted(),
            theme::faint(),
        ),
        (
            Connection::Reconnecting,
            false,
            Icon("refresh-cw.svg"),
            theme::warning(),
            theme::warning(),
        ),
        (
            Connection::Paused,
            false,
            Icon("cloud-off.svg"),
            theme::muted(),
            theme::muted(),
        ),
        (
            Connection::Offline,
            false,
            Icon("unplug.svg"),
            theme::danger(),
            theme::danger(),
        ),
        (
            Connection::Unreachable,
            false,
            Icon("unplug.svg"),
            theme::danger(),
            theme::danger(),
        ),
        (
            Connection::Revoked,
            false,
            NoMark,
            theme::danger(),
            theme::danger(),
        ),
        (
            Connection::Forgotten,
            false,
            NoMark,
            theme::muted(),
            theme::muted(),
        ),
    ] {
        let status = picker::connection_status(
            connection,
            None,
            None,
            lacks_ping,
            LinkQuality::Good,
            "Studio",
        );
        assert_eq!(status.mark, mark);
        assert_eq!(status.mark_color, mark_color);
        assert_eq!(status.text_color, text_color);
        assert_eq!(
            status.text,
            picker::connection_subtitle(connection, None, None, LinkQuality::Good, "Studio").0
        );
    }
}

#[test]
fn latency_margins_are_shared_by_the_host_button_and_popup_and_reset_on_disconnect() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_, fake, clients) = fixture(&mut cx, temp.path());
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected"}),
    );
    cx.run_until_parked();
    for (ms, quality, bars) in [
        (199, LinkQuality::Good, 3),
        (200, LinkQuality::Slow, 2),
        (190, LinkQuality::Slow, 3),
        (180, LinkQuality::Slow, 3),
        (179, LinkQuality::Good, 3),
        (499, LinkQuality::Slow, 2),
        (500, LinkQuality::Poor, 1),
        (470, LinkQuality::Poor, 2),
        (450, LinkQuality::Poor, 2),
        (449, LinkQuality::Slow, 2),
        (600, LinkQuality::Poor, 1),
        (190, LinkQuality::Slow, 3),
        (120, LinkQuality::Good, 3),
    ] {
        fake.emit(
            "remote/latency",
            serde_json::json!({"computer":"host","ms":ms}),
        );
        wait_app(&mut cx, &format!("{ms} ms sample applied"), |cx| {
            clients.read_with(cx, |clients, _| clients.latency("host") == Some(ms))
        });
        clients.read_with(&cx, |clients, _| {
            assert_eq!(clients.link_quality("host"), quality, "{ms} ms");
            let status = picker::connection_status(
                Connection::Connected,
                clients.latency("host"),
                None,
                false,
                clients.link_quality("host"),
                "Studio",
            );
            assert_eq!(status.mark, picker::LinkMark::Bars(bars));
            assert_eq!(
                status.mark_color,
                picker::host_tone(Connection::Connected, quality)
            );
        });
    }
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer":"host","ms":500}),
    );
    wait_app(&mut cx, "red before disconnect", |cx| {
        clients.read_with(cx, |clients, _| {
            clients.latency("host") == Some(500)
                && clients.link_quality("host") == LinkQuality::Poor
        })
    });
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"reconnecting"}),
    );
    wait_app(&mut cx, "reconnecting applied", |cx| {
        clients.read_with(cx, |clients, _| {
            clients.connection("host") == Connection::Reconnecting
        })
    });
    clients.read_with(&cx, |clients, _| {
        assert_eq!(clients.latency("host"), None);
        assert_eq!(clients.link_quality("host"), LinkQuality::Good);
    });
}

#[test]
fn the_connected_row_shows_latency_once_a_sample_has_arrived() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for (locale, measured, unmeasured) in [
        (
            Locale::English,
            "42 ms · relay · encrypted",
            "Connected · relay · encrypted",
        ),
        (
            Locale::SimplifiedChinese,
            "42 ms · 中继 · 已加密",
            "已连接 · 中继 · 已加密",
        ),
    ] {
        with_locale(locale, || {
            let row = |latency| {
                picker::connection_subtitle(
                    Connection::Connected,
                    latency,
                    None,
                    LinkQuality::Good,
                    "Studio",
                )
            };
            assert_eq!(row(Some(42)), (measured.to_owned(), theme::faint()));
            assert_eq!(row(None), (unmeasured.to_owned(), theme::faint()));
            let ts_row = |latency| {
                picker::connection_subtitle(
                    Connection::Connected,
                    latency,
                    Some(runner_core::remote::RouteKind::Tailscale),
                    LinkQuality::Good,
                    "Studio",
                )
            };
            let (ts_measured, ts_unmeasured) = match locale {
                Locale::English => (
                    "4 ms · Tailscale · encrypted",
                    "Connected · Tailscale · encrypted",
                ),
                Locale::SimplifiedChinese => {
                    ("4 ms · Tailscale · 已加密", "已连接 · Tailscale · 已加密")
                }
            };
            assert_eq!(ts_row(Some(4)), (ts_measured.to_owned(), theme::faint()));
            assert_eq!(ts_row(None), (ts_unmeasured.to_owned(), theme::faint()));
        });
    }
}

#[test]
fn latency_is_kept_per_computer_until_its_connection_leaves_connected() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_store, fake, clients) = fixture(&mut cx, temp.path());
    let latency = |cx: &TestAppContext, computer: &'static str| {
        clients.read_with(cx, |clients, _| clients.latency(computer))
    };
    let connection = |state: &str| serde_json::json!({"computer":"host","state":state});
    let sample = |ms: u64| serde_json::json!({"computer":"host","ms":ms});
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer":"other","ms":10}),
    );
    cx.run_until_parked();
    assert_eq!(latency(&cx, "other"), None, "not connected yet");
    fake.emit("remote/connection", connection("connected"));
    fake.emit("remote/latency", sample(42));
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"other","state":"connected"}),
    );
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer":"other","ms":7}),
    );
    cx.run_until_parked();
    assert_eq!(latency(&cx, "host"), Some(42));
    assert_eq!(latency(&cx, "other"), Some(7));
    fake.emit("remote/connection", connection("reconnecting"));
    cx.run_until_parked();
    assert_eq!(latency(&cx, "host"), None);
    assert_eq!(latency(&cx, "other"), Some(7));
    fake.emit("remote/latency", sample(11));
    fake.emit("remote/connection", connection("connected"));
    cx.run_until_parked();
    assert_eq!(latency(&cx, "host"), None, "a reconnect starts again");
    fake.emit("remote/latency", sample(50));
    cx.run_until_parked();
    assert_eq!(latency(&cx, "host"), Some(50));
    fake.emit("daemon/disconnected", serde_json::json!({}));
    cx.run_until_parked();
    assert_eq!(latency(&cx, "host"), None);
    assert_eq!(latency(&cx, "other"), None);
}

#[test]
fn a_host_is_only_known_to_lack_ping_after_its_features_are_discovered() {
    for (features, lacks) in [(vec!["overview", "ping"], false), (vec!["overview"], true)] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        fake.set_features(&features);
        let window = add_window(&mut cx, &store, temp.path(), "ping-features");
        assert!(!clients.read_with(&cx, |clients, _| clients.lacks_ping("host")));
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        assert_eq!(
            clients.read_with(&cx, |clients, _| clients.lacks_ping("host")),
            lacks,
            "{features:?}"
        );
    }
}

#[test]
fn popup_latency_mark_leads_the_status_line_at_the_designed_size() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_features(&["overview", "ping"]);
    let window = add_window(&mut cx, &store, temp.path(), "popup-mark");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer":"host","ms":42}),
    );
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client.ui.picker_open = true;
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    let bars = visual.debug_bounds("COMPUTER_PICKER_LATENCY_BARS").unwrap();
    let status = visual.debug_bounds("COMPUTER_PICKER_CONNECTION").unwrap();
    assert_eq!(bars.size, size(px(18.), px(9.)));
    assert_eq!(bars.left(), status.left());
    assert_eq!(
        visual
            .debug_bounds("COMPUTER_PICKER_STATUS_TEXT")
            .unwrap()
            .left()
            - bars.right(),
        px(5.)
    );
    assert!(visual.debug_bounds("SIDEBAR_LINK_STATUS").is_none());
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"reconnecting"}),
    );
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("COMPUTER_PICKER_LATENCY_BARS")
        .is_none());
}

#[test]
fn signing_out_closes_a_popup_opened_while_signed_in() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "sign-out-closes-popup");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    let button = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(button.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("COMPUTER_PICKER_REMOTE_ROW").is_some());
    *fake.status.lock().unwrap() = RemoteStatus::default();
    store.update(&mut visual, |store, cx| {
        store.remote_status = Some(RemoteStatus::default());
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
    visual.simulate_click(button.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("COMPUTER_PICKER_SETTINGS").is_some());
    assert!(visual.debug_bounds("COMPUTER_PICKER_REMOTE_ROW").is_none());
}

#[test]
fn every_connection_state_has_a_host_tone_and_a_row_label() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for (connection, tone, color) in [
        (Connection::Connected, theme::accent(), theme::faint()),
        (Connection::Opening, theme::accent(), theme::faint()),
        (Connection::Reconnecting, theme::warning(), theme::warning()),
        (Connection::Paused, theme::muted(), theme::muted()),
        (Connection::Offline, theme::danger(), theme::danger()),
        (Connection::Unreachable, theme::danger(), theme::danger()),
        (Connection::Revoked, theme::danger(), theme::danger()),
        (Connection::Forgotten, theme::muted(), theme::muted()),
    ] {
        assert_eq!(picker::host_tone(connection, LinkQuality::Good), tone);
        assert_eq!(
            picker::connection_subtitle(connection, None, None, LinkQuality::Good, "Studio").1,
            color
        );
    }
    for (locale, expected) in [
        (
            Locale::English,
            [
                "Connected · relay · encrypted",
                "Connecting through the relay…",
                "Reconnecting to Studio…",
                "Remote access was turned off on Studio.",
                "Studio is offline.",
                "Can’t reach Studio",
                "Access not recognized · pair again",
                "Forgotten here · pair to open",
            ],
        ),
        (
            Locale::SimplifiedChinese,
            [
                "已连接 · 中继 · 已加密",
                "正在通过中继连接…",
                "正在重新连接 Studio…",
                "Studio 已关闭远程访问。",
                "Studio 已离线。",
                "无法连接 Studio",
                "访问未被识别 · 请重新配对",
                "本机已忘记 · 配对后打开",
            ],
        ),
    ] {
        with_locale(locale, || {
            let labels = [
                Connection::Connected,
                Connection::Opening,
                Connection::Reconnecting,
                Connection::Paused,
                Connection::Offline,
                Connection::Unreachable,
                Connection::Revoked,
                Connection::Forgotten,
            ]
            .map(|connection| {
                picker::connection_subtitle(connection, None, None, LinkQuality::Good, "Studio").0
            });
            assert_eq!(labels, expected);
        });
    }
}

#[test]
fn picker_keeps_self_first_and_directory_order_within_online_and_offline_peers() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _fake, clients) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "picker-order");
    clients.update(&mut cx, |clients, _| {
        clients.computers = vec![
            Computer {
                id: "offline".into(),
                ..Default::default()
            },
            Computer {
                id: "unpaired".into(),
                online: true,
                ..Default::default()
            },
            Computer {
                id: "direct".into(),
                paired: true,
                lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port: 41920,
                }),
                ..Default::default()
            },
            Computer {
                id: "self".into(),
                is_self: true,
                ..Default::default()
            },
            Computer {
                id: "connected".into(),
                paired: true,
                online: true,
                active_route: Some(runner_core::remote::RouteKind::Tailscale),
                ..Default::default()
            },
        ];
    });
    let (_, entries) = window
        .read_with(&cx, |root, cx| {
            root.remote_client.switch_computer_entries(cx)
        })
        .unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.computer.id.as_str())
            .collect::<Vec<_>>(),
        ["self", "unpaired", "connected", "offline", "direct"]
    );
    assert!(entries[0].current);
    assert!(entries[1].unpaired);
    assert!(entries[3].offline);
    assert!(!entries[4].offline);
}

#[test]
fn picker_status_precedes_unpaired_detail_from_directory() {
    for (locale, online, offline) in [
        (
            Locale::English,
            "Online · Not paired",
            "Offline · seen 1 hour ago · Not paired",
        ),
        (
            Locale::SimplifiedChinese,
            "在线 · 未配对",
            "离线 · 最后在线 1 小时前 · 未配对",
        ),
    ] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (_store, fake, clients) = fixture(&mut cx, temp.path());
            let remote = computers().into_iter().find(|c| !c.is_self).unwrap();
            *fake.computers.lock().unwrap() = vec![
                Computer {
                    id: "unpaired-online".into(),
                    online: true,
                    paired: false,
                    ..remote.clone()
                },
                Computer {
                    id: "unpaired-offline".into(),
                    online: false,
                    paired: false,
                    last_seen_at: Some(
                        (chrono::Utc::now() - chrono::Duration::minutes(90)).to_rfc3339(),
                    ),
                    ..remote
                },
            ];
            let before = fake.directory_calls.load(Ordering::SeqCst);
            clients.update(&mut cx, |clients, cx| clients.refresh(cx));
            cx.run_until_parked();
            assert_eq!(fake.directory_calls.load(Ordering::SeqCst), before + 1);
            let details = clients.read_with(&cx, |clients, _| {
                clients
                    .computers
                    .iter()
                    .map(picker::computer_detail)
                    .collect::<Vec<_>>()
            });
            assert_eq!(details, [online, offline]);
        });
    }
}

#[test]
fn picker_encloses_rows_errors_and_hint_in_an_opaque_panel() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            cx.update(|cx| {
                cx.set_global(runner_app::appearance::Appearance {
                    reduce_transparency: false,
                    ..Default::default()
                });
            });
            let (store, fake, clients) = fixture(&mut cx, temp.path());
            let window = add_window(&mut cx, &store, temp.path(), "picker-panel");
            for failed in [false, true] {
                fake.fail_directory.store(failed, Ordering::SeqCst);
                clients.update(&mut cx, |clients, cx| clients.refresh(cx));
                cx.run_until_parked();
                assert_eq!(
                    clients.read_with(&cx, |clients, _| clients.directory_error),
                    failed
                );
                for variant in [
                    theme::ThemeVariant::Carbon,
                    theme::ThemeVariant::RunnerLight,
                ] {
                    for glass in [false, true] {
                        for zoom in [1., 1.5] {
                            store.update(&mut cx, |store, _| {
                                store.settings.app_zoom = zoom;
                                store.settings.app_theme = if variant.is_light() {
                                    theme::ThemeIntent::Light
                                } else {
                                    theme::ThemeIntent::Dark
                                };
                                store.settings.light_app_theme = theme::LightTheme::RunnerLight;
                                store.settings.dark_app_theme = theme::DarkTheme::Runner;
                                store.settings.window_material = if glass {
                                    runner_app::appearance::WindowMaterial::Glass
                                } else {
                                    runner_app::appearance::WindowMaterial::Solid
                                };
                            });
                            window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
                            cx.run_until_parked();
                            let mut visual = VisualTestContext::from_window(window.into(), &cx);
                            let trigger = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
                            let footer = visual.debug_bounds("SIDEBAR_FOOTER_ROW").unwrap();
                            visual.simulate_click(trigger.center(), Default::default());
                            visual.run_until_parked();
                            assert_eq!(theme::active_variant(), variant);
                            assert_eq!(theme::is_glass(), glass && cfg!(target_os = "macos"));
                            crate::theme_snapshot::assert_fill(
                                &mut visual,
                                "COMPUTER_PICKER_PANEL",
                                theme::colors().panel,
                            );
                            let panel = visual.debug_bounds("COMPUTER_PICKER_PANEL").unwrap();
                            assert_eq!(panel.size.width, px(320. * zoom));
                            assert!(panel.bottom() < trigger.top());
                            assert_eq!(panel.left(), footer.left());
                            assert!(visual.debug_bounds("COMPUTER_PICKER_HINT").is_none());
                            let content = visual.debug_bounds("COMPUTER_PICKER_ROW").unwrap();
                            assert!(panel.contains(&content.origin));
                            assert!(panel.contains(&content.bottom_right()));
                            let error = visual.debug_bounds("COMPUTER_PICKER_ERROR");
                            assert_eq!(error.is_some(), failed);
                            if let Some(error) = error {
                                assert!(panel.contains(&error.origin));
                                assert!(panel.contains(&error.bottom_right()));
                            }
                            visual.simulate_keystrokes("escape");
                            visual.run_until_parked();
                            assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
                            visual.simulate_click(trigger.center(), Default::default());
                            visual.run_until_parked();
                            assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_some());
                            visual.simulate_click(trigger.center(), Default::default());
                            visual.run_until_parked();
                            assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
                            visual.simulate_click(trigger.center(), Default::default());
                            visual.run_until_parked();
                            assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_some());
                            visual.simulate_click(point(px(1400.), px(850.)), Default::default());
                            visual.run_until_parked();
                            assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
                        }
                    }
                }
            }
        });
    }
}

#[test]
fn signed_in_picker_shows_attention_dots_and_never_counts() {
    use runner_core::protocol::status::{
        AgentObservation, AgentStatus, HumanInteraction, WaitReason,
    };
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "no-picker-counters");
    for remote in [false, true] {
        if remote {
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(computers()[1].clone(), false, window, cx);
                })
                .unwrap();
        }
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.session_statuses.insert(
                "local-attention".into(),
                AgentStatus {
                    observation: AgentObservation {
                        interactions: vec![HumanInteraction {
                            id: "local-approval".into(),
                            reason: WaitReason::Approval,
                            owners: Vec::new(),
                            since: 1,
                        }],
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            cx.notify();
        });
        clients.update(&mut cx, |clients, cx| {
            clients.overviews.insert("host".into(), overview());
            cx.notify();
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        assert_eq!(fake.overview_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            visual.debug_bounds("HOST_BUTTON_ATTENTION").is_some(),
            !remote
        );
        let trigger = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
        assert!(visual.debug_bounds("HOST_BUTTON_BADGE").is_none());
        visual.simulate_click(trigger.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("COMPUTER_PICKER_REMOTE_ROW").is_some());
        assert_eq!(fake.overview_calls.load(Ordering::SeqCst), 1);
        assert!(visual.debug_bounds("COMPUTER_PICKER_ROW_BADGE").is_none());
        if remote {
            assert!(visual.debug_bounds("COMPUTER_ROW_ATTENTION").is_none());
            assert!(visual.debug_bounds("COMPUTER_PICKER_CHECK").is_some());
        } else {
            let dot = visual.debug_bounds("COMPUTER_ROW_ATTENTION").unwrap();
            assert_eq!(dot.size, size(px(7.), px(7.)));
            let host_dot = visual.debug_bounds("HOST_BUTTON_ATTENTION").unwrap();
            assert_eq!(host_dot.size, size(px(7.), px(7.)));
            assert!(trigger.contains(&host_dot.origin));
            assert!(host_dot.center().x > trigger.center().x);
            assert!(host_dot.center().y < trigger.center().y);
        }
        fake.emit("remote/session-status", serde_json::json!({"computer":"host","status":{"session":"s","status":"idle","unread":true}}));
        visual.run_until_parked();
        assert!(visual.debug_bounds("COMPUTER_ROW_ATTENTION").is_none());
        assert!(visual.debug_bounds("HOST_BUTTON_ATTENTION").is_none());
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
    }
}

#[test]
fn signed_out_host_popup_lists_only_this_computer_and_opens_account() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for remote_state in [
                None,
                Some(RemoteState::Off),
                Some(RemoteState::Stopped {
                    reason: StopReason::Removed,
                }),
            ] {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let (store, fake, clients) = fixture(&mut cx, temp.path());
                let status = RemoteStatus {
                    state: remote_state.clone().unwrap_or_default(),
                    host_id: Some("old-host".into()),
                    account: Some(RemoteAccount {
                        username: "old-account".into(),
                        display_name: "Old account".into(),
                    }),
                    ..Default::default()
                };
                *fake.status.lock().unwrap() = status.clone();
                store.update(&mut cx, |store, _| {
                    store.remote_status = remote_state.as_ref().map(|_| status.clone())
                });
                let calls = fake.directory_calls.load(Ordering::SeqCst);
                let window = add_window(&mut cx, &store, temp.path(), "signed-out-host-popup");
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                visual.run_until_parked();
                clients.update(&mut visual, |clients, cx| {
                    clients.computers = computers();
                    clients.overviews.insert("host".into(), overview());
                    clients.directory_error = true;
                    clients.action_failed = true;
                    cx.notify();
                });
                visual.run_until_parked();
                let footer = visual.debug_bounds("SIDEBAR_FOOTER_ROW").unwrap();
                let button = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
                let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
                assert!(button.top() >= footer.top() && button.right() <= gear.left());
                assert_eq!(button.size, gear.size);
                assert!(visual.debug_bounds("HOST_BUTTON_ATTENTION").is_none());
                assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
                visual.simulate_click(button.center(), Default::default());
                visual.run_until_parked();
                let panel = visual.debug_bounds("COMPUTER_PICKER_PANEL").unwrap();
                assert!(panel.bottom() < button.top());
                let this_row = visual.debug_bounds("COMPUTER_PICKER_ROW").unwrap();
                let divider = visual
                    .debug_bounds("COMPUTER_PICKER_SETTINGS_DIVIDER")
                    .unwrap();
                let settings_row = visual.debug_bounds("COMPUTER_PICKER_SETTINGS").unwrap();
                assert!(this_row.bottom() <= divider.top());
                assert!(divider.bottom() <= settings_row.top());
                assert!(this_row.contains(
                    &visual
                        .debug_bounds("COMPUTER_PICKER_CHECK")
                        .unwrap()
                        .center()
                ));
                crate::theme_snapshot::assert_fill_color(
                    &mut visual,
                    "COMPUTER_PICKER_SELF_TILE",
                    Some(theme::with_alpha(theme::accent(), 0.14)),
                );
                for absent in [
                    "COMPUTER_PICKER_REMOTE_ROW",
                    "COMPUTER_ROW_ATTENTION",
                    "COMPUTER_PICKER_DIVIDER",
                ] {
                    assert!(visual.debug_bounds(absent).is_none(), "{absent}");
                }
                let detail = visual.debug_bounds("COMPUTER_PICKER_DETAIL").unwrap();
                let name = visual.debug_bounds("COMPUTER_PICKER_NAME").unwrap();
                assert!(this_row.contains(&detail.center()) && name.bottom() <= detail.top());
                assert!(fake.directory_calls.load(Ordering::SeqCst) >= calls);
                store.update(&mut visual, |store, cx| {
                    store.revisions.shell_settings += 1;
                    cx.notify();
                });
                visual.run_until_parked();
                assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_some());
                visual.simulate_keystrokes("tab");
                visual.run_until_parked();
                window
                    .update(&mut visual, |root, window, cx| {
                        assert!(root.remote_client.ui.picker_open);
                        assert!(root
                            .remote_client
                            .ui
                            .picker_focus
                            .contains_focused(window, cx));
                    })
                    .unwrap();
                visual.simulate_click(settings_row.center(), Default::default());
                visual.run_until_parked();
                assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
                assert!(visual.debug_bounds("REMOTE_STATUS_CARD").is_some());
                window
                    .read_with(&visual, |root, _| {
                        assert_eq!(root.route, AppRoute::Settings);
                        assert_eq!(
                            root.settings_page.pane,
                            crate::surfaces::settings::page::SettingsPane::Remote
                        );
                    })
                    .unwrap();
                assert_eq!(fake.enrolls.load(Ordering::SeqCst), 0);
            }
        });
    }
}

#[test]
fn settings_computers_refresh_retries_failures_and_disables_while_loading() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, clients) = fixture(&mut cx, temp.path());
            let window = add_window(&mut cx, &store, temp.path(), "computers-refresh");
            window
                .update(&mut cx, |root, _, cx| {
                    root.route = AppRoute::Settings;
                    root.settings_page.pane = SettingsPane::Remote;
                    cx.notify();
                })
                .unwrap();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();
            let refresh = visual.debug_bounds("REMOTE_COMPUTERS_REFRESH").unwrap();
            let initial = clients.read_with(&visual, |clients, _| {
                clients
                    .computers
                    .iter()
                    .map(|computer| computer.id.clone())
                    .collect::<Vec<_>>()
            });
            let calls = fake.directory_calls.load(Ordering::SeqCst);

            clients.update(&mut visual, |clients, cx| {
                clients.loading = true;
                cx.notify();
            });
            visual.run_until_parked();
            visual.simulate_click(refresh.center(), Default::default());
            visual.run_until_parked();
            assert_eq!(fake.directory_calls.load(Ordering::SeqCst), calls);

            clients.update(&mut visual, |clients, cx| {
                clients.loading = false;
                cx.notify();
            });
            fake.fail_directory.store(true, Ordering::SeqCst);
            visual.run_until_parked();
            visual.simulate_click(refresh.center(), Default::default());
            visual.run_until_parked();
            assert_eq!(fake.directory_calls.load(Ordering::SeqCst), calls + 1);
            assert!(visual.debug_bounds("REMOTE_COMPUTERS_ERROR").is_some());
            clients.read_with(&visual, |clients, _| {
                assert_eq!(
                    clients
                        .computers
                        .iter()
                        .map(|computer| computer.id.clone())
                        .collect::<Vec<_>>(),
                    initial
                );
                assert!(!clients.loading);
            });

            fake.fail_directory.store(false, Ordering::SeqCst);
            fake.computers.lock().unwrap().push(Computer {
                id: "new-computer".into(),
                name: "New computer".into(),
                ..Default::default()
            });
            visual.simulate_click(refresh.center(), Default::default());
            visual.run_until_parked();
            assert_eq!(fake.directory_calls.load(Ordering::SeqCst), calls + 2);
            assert!(visual.debug_bounds("REMOTE_COMPUTERS_ERROR").is_none());
            clients.read_with(&visual, |clients, _| {
                assert_eq!(clients.computers.len(), initial.len() + 1);
                assert!(!clients.loading);
            });
            window
                .read_with(&visual, |root, _| {
                    assert_eq!(root.route, AppRoute::Settings);
                    assert_eq!(root.settings_page.pane, SettingsPane::Remote);
                })
                .unwrap();
        });
    }
}

#[test]
fn legacy_remote_settings_wait_for_a_successful_directory_and_persist_fingerprints() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let path = temp.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{
        "remoteSidebars": {
            "2": {"current":{"view":"active"},"lastView":"active","collapsedActiveGroups":["p"]},
            "99": {"projectsOpen":false}
        },
        "paletteRecentRemotePlaces": {
            "42":["chat:s","mission:m"],
            "99":["chat:missing"],
            "1111 2222 3333 4444 5555":["chat:other"]
        }
    }"#,
    )
    .unwrap();
    let pending = crate::app_settings::AppSettings::load(&path).unwrap();
    store.update(&mut cx, |store, _| store.settings = pending.clone());
    for state in [RemoteState::Off, RemoteState::Paused] {
        fake.status.lock().unwrap().state = state;
        fake.fail_directory.store(true, Ordering::SeqCst);
        clients.update(&mut cx, |clients, cx| clients.refresh(cx));
        cx.run_until_parked();
        store.read_with(&cx, |store, _| {
            assert_eq!(store.settings.remote_sidebars, pending.remote_sidebars);
            assert_eq!(
                store.settings.palette_recent_remote_places,
                pending.palette_recent_remote_places
            );
            store.save_settings();
        });
        let reloaded = crate::app_settings::AppSettings::load(&path).unwrap();
        assert_eq!(reloaded.remote_sidebars, pending.remote_sidebars);
        assert_eq!(
            reloaded.palette_recent_remote_places,
            pending.palette_recent_remote_places
        );
    }
    let fingerprint = "300c 9c96 03b9 2a4b 39ed";
    let host = Computer {
        id: fingerprint.into(),
        fingerprint: fingerprint.into(),
        relay_host_id: Some("42".into()),
        relay_host_aliases: vec!["2".into()],
        ..computers()[1].clone()
    };
    *fake.computers.lock().unwrap() = vec![host.clone()];
    fake.fail_directory.store(false, Ordering::SeqCst);
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    let migrated = crate::app_settings::AppSettings::load(&path).unwrap();
    assert_eq!(migrated.remote_sidebars.len(), 1);
    assert_eq!(
        migrated.remote_sidebars[fingerprint],
        pending.remote_sidebars["2"]
    );
    assert_eq!(migrated.palette_recent_remote_places.len(), 2);
    assert_eq!(
        migrated.palette_recent_places_for(Some(fingerprint)),
        ["chat:s", "mission:m"]
    );
    assert_eq!(
        migrated.palette_recent_places_for(Some("1111 2222 3333 4444 5555")),
        ["chat:other"]
    );
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "migrated-remote-sidebar");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(host, false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, cx| {
            let sidebar = root.remote_client.workspace().unwrap().sidebar.read(cx);
            assert_eq!(
                crate::app_settings::RemoteSidebarSettings::from_settings(
                    sidebar.remote_settings.as_ref().unwrap()
                ),
                migrated.remote_sidebars[fingerprint]
            );
            assert_eq!(
                root.current_subjects(),
                vec![runner_core::protocol::window::Subject::RemoteChat {
                    computer: fingerprint.into(),
                    session: "s".into(),
                }]
            );
        })
        .unwrap();
}

#[test]
fn account_sign_in_resumes_directory_refresh_and_signed_in_failures_remain_errors() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_, fake, clients) = fixture(&mut cx, temp.path());
    for remote_state in [
        RemoteState::Paused,
        RemoteState::Connecting { attempt: 1 },
        RemoteState::Connected {
            since: chrono::Utc::now(),
        },
        RemoteState::Reconnecting {
            attempt: 1,
            next_retry_at: chrono::Utc::now(),
        },
    ] {
        let off = RemoteStatus::default();
        *fake.status.lock().unwrap() = off.clone();
        fake.emit("remote/status", serde_json::to_value(off).unwrap());
        cx.run_until_parked();
        let calls = fake.directory_calls.load(Ordering::SeqCst);
        clients.update(&mut cx, |clients, cx| clients.refresh(cx));
        fake.emit("daemon/reconnected", serde_json::json!({}));
        cx.run_until_parked();
        assert!(fake.directory_calls.load(Ordering::SeqCst) > calls);
        clients.read_with(&cx, |clients, _| {
            assert_eq!(clients.computers.len(), 1);
            let saved = &clients.computers[0];
            assert_eq!(saved.id, "host");
            assert!(saved.paired);
            assert!(!saved.online);
            assert!(saved.relay_host_id.is_none());
            assert!(saved.lan_endpoint.is_none() && saved.tailscale_endpoint.is_none());
        });

        let calls_before_sign_in = fake.directory_calls.load(Ordering::SeqCst);
        let status = RemoteStatus {
            state: remote_state,
            ..Default::default()
        };
        *fake.status.lock().unwrap() = status.clone();
        fake.fail_directory.store(false, Ordering::SeqCst);
        fake.emit("remote/status", serde_json::to_value(status).unwrap());
        cx.run_until_parked();
        assert_eq!(
            fake.directory_calls.load(Ordering::SeqCst),
            calls_before_sign_in + 1
        );
        clients.read_with(&cx, |clients, _| {
            assert_eq!(clients.computers.len(), 2);
            assert!(!clients.directory_error);
        });
        fake.fail_directory.store(true, Ordering::SeqCst);
        clients.update(&mut cx, |clients, cx| clients.refresh(cx));
        cx.run_until_parked();
        clients.read_with(&cx, |clients, _| assert!(clients.directory_error));
    }
}

#[test]
fn picker_dismisses_at_tab_boundaries_and_escape_and_returns_focus_to_the_host_button() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for signed in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        if !signed {
            *fake.status.lock().unwrap() = RemoteStatus::default();
            store.update(&mut cx, |store, _| {
                store.remote_status = Some(RemoteStatus::default())
            });
        }
        let window = add_window(&mut cx, &store, temp.path(), "picker-focus");
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        window
            .update(&mut visual, |root, _, cx| {
                root.route = AppRoute::Chat;
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        let host_focused = |visual: &mut VisualTestContext| {
            window
                .update(visual, |root, window, _| {
                    root.remote_client.ui.host_focus.is_focused(window)
                })
                .unwrap()
        };
        let trigger = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
        visual.simulate_click(trigger.center(), Default::default());
        visual.run_until_parked();
        visual.simulate_keystrokes("tab escape");
        visual.run_until_parked();
        assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
        assert!(host_focused(&mut visual));
        for key in ["enter", "space", "down"] {
            visual.simulate_keystrokes(key);
            visual.run_until_parked();
            assert!(
                visual.debug_bounds("COMPUTER_PICKER_PANEL").is_some(),
                "{key} did not open the popup"
            );
            visual.simulate_keystrokes("escape");
            visual.run_until_parked();
            assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
            assert!(host_focused(&mut visual));
        }
        for direction in ["tab", "shift-tab"] {
            visual.simulate_click(trigger.center(), Default::default());
            visual.run_until_parked();
            let mut dismissed = false;
            for _ in 0..16 {
                visual.simulate_keystrokes(direction);
                visual.run_until_parked();
                dismissed = window
                    .update(&mut visual, |root, window, cx| {
                        if root.remote_client.ui.picker_open {
                            assert!(
                                root.remote_client
                                    .ui
                                    .picker_focus
                                    .contains_focused(window, cx),
                                "focus left an open computer picker"
                            );
                            false
                        } else {
                            assert!(root.remote_client.ui.host_focus.is_focused(window));
                            true
                        }
                    })
                    .unwrap();
                if dismissed {
                    break;
                }
            }
            assert!(dismissed, "Tab traversal did not reach the picker boundary");
            visual.simulate_keystrokes("escape");
            visual.run_until_parked();
            assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
            assert!(host_focused(&mut visual));
            assert!(visual.debug_bounds("ACCOUNT_STATUS_CARD").is_none());
            window
                .read_with(&visual, |root, _| assert_eq!(root.route, AppRoute::Chat))
                .unwrap();
            assert_eq!(fake.enrolls.load(Ordering::SeqCst), 0);
            assert_eq!(fake.pairs.load(Ordering::SeqCst), 0);
        }
    }
}

#[test]
fn picker_new_window_changes_only_the_new_window() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _, _) = fixture(&mut cx, temp.path());
    let first = add_window(&mut cx, &store, temp.path(), "first");
    first
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), true, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    first
        .read_with(&cx, |root, _| assert!(root.remote_client.is_local()))
        .unwrap();
    let mut remote_count = 0;
    cx.update(|cx| {
        for window in cx.windows() {
            if let Some(window) = window.downcast::<NativeRoot>() {
                if window.read(cx).unwrap().remote_client.is_active() {
                    remote_count += 1;
                }
            }
        }
    });
    assert_eq!(remote_count, 1);
}

#[test]
fn paused_remote_chats_and_shells_wait_for_a_running_push_before_attaching() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for shell in [false, true] {
                for status in [Status::Stopped, Status::Error] {
                    let temp = tempfile::tempdir().unwrap();
                    let mut cx = TestAppContext::single();
                    let (store, fake, clients) = fixture(&mut cx, temp.path());
                    enable_front_page(&fake);
                    let mut data = overview();
                    let session = data.sessions.get_mut("s").unwrap();
                    session.status.status = status.clone();
                    if shell {
                        session.kind = runner_core::companion::SessionKind::Shell;
                        session.runtime = None;
                    }
                    fake.set_overview(data);
                    cx.run_until_parked();
                    clients.read_with(&cx, |clients, _| {
                        assert_eq!(
                            clients.overviews["host"].sessions["s"].status.status,
                            status
                        );
                    });
                    fake.fail_attach.store(true, Ordering::SeqCst);
                    let window = add_window(&mut cx, &store, temp.path(), "paused-remote");
                    window.update(&mut cx, choose_host).unwrap();
                    cx.run_until_parked();
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    assert_eq!(visual.debug_bounds("SESSION_ENDED_CARD").is_some(), !shell);
                    assert!(visual.debug_bounds("REMOTE_TERMINAL_FAILED").is_none());
                    assert!(fake.attaches.lock().unwrap().is_empty());
                    if shell {
                        continue;
                    }
                    let size = window
                        .read_with(&visual, |root, _| {
                            root.remote_client.remote_terminal_size("s")
                        })
                        .unwrap()
                        .unwrap();
                    assert!(size.0 >= 20 && size.1 >= 8);
                    window
                        .read_with(&visual, |root, cx| {
                            assert!(root.front_page_client(cx).supports(&["resume"]));
                            assert!(matches!(
                                root.remote_client.workspace().unwrap().connection,
                                Connection::Connected
                            ));
                        })
                        .unwrap();
                    let selector = if shell {
                        "BUTTON:ended-s-restart"
                    } else {
                        "BUTTON:ended-s-resume"
                    };
                    let button = visual
                        .debug_bounds(selector)
                        .expect("visible ended primary button");
                    assert!(button.size.width > px(0.) && button.size.height > px(0.));
                    let position = button.center();
                    visual.simulate_mouse_down(position, MouseButton::Left, Default::default());
                    visual.run_until_parked();
                    let pressed = visual
                        .debug_bounds(selector)
                        .expect("ended primary button after press");
                    let position = pressed.center();
                    let size = window
                        .read_with(&visual, |root, _| {
                            root.remote_client.remote_terminal_size("s")
                        })
                        .unwrap()
                        .unwrap();
                    assert!(size.0 >= 20 && size.1 >= 8);
                    visual.simulate_mouse_up(position, MouseButton::Left, Default::default());
                    visual.run_until_parked();
                    let resumes = action_trace(&fake, "resume");
                    assert_eq!(resumes.len(), 1, "shell={shell} status={status:?} before={button:?} pressed={pressed:?} size={size:?}");
                    assert_eq!(resumes[0]["session"], "s");
                    assert_eq!(resumes[0]["cols"], size.0);
                    assert_eq!(resumes[0]["rows"], size.1);
                    assert!(fake.attaches.lock().unwrap().is_empty());
                    assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_some());
                    fake.fail_attach.store(false, Ordering::SeqCst);
                    fake.emit("remote/session-status", serde_json::json!({"computer":"host","status":{"session":"s","status":"working","unread":false}}));
                    visual.run_until_parked();
                    assert_eq!(fake.attaches.lock().unwrap().len(), 1);
                    assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_none());
                    assert!(visual.debug_bounds("REMOTE_TERMINAL_FAILED").is_none());
                    let terminal = window
                        .read_with(&visual, |root, _| {
                            root.remote_client.workspace().unwrap().terminals["s"]
                                .attachment
                                .terminal
                                .clone()
                        })
                        .unwrap();
                    fake.emit("remote/session-status", serde_json::json!({"computer":"host","status":{"session":"s","status":"stopped","unread":false}}));
                    visual.run_until_parked();
                    assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_some());
                    assert!(visual.debug_bounds("REMOTE_TERMINAL_FAILED").is_none());
                    assert_eq!(fake.attaches.lock().unwrap().len(), 1);
                    window
                        .read_with(&visual, |root, cx| {
                            assert!(Arc::ptr_eq(
                                &terminal,
                                &root.remote_client.workspace().unwrap().terminals["s"]
                                    .attachment
                                    .terminal
                            ));
                            assert!(!root.remote_client.remote_terminal_interactive("s", cx));
                        })
                        .unwrap();
                }
            }
        });
    }
}

#[test]
fn obsolete_remote_attach_results_cannot_replace_a_resumed_terminal() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for first_fails in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        let mut data = overview();
        data.sessions.get_mut("s").unwrap().status.status = Status::Stopped;
        fake.set_overview(data);
        cx.run_until_parked();
        let window = add_window(&mut cx, &store, temp.path(), "paused-attach-race");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        assert!(fake.attaches.lock().unwrap().is_empty());
        fake.fail_attach.store(first_fails, Ordering::SeqCst);
        *fake.snapshot.lock().unwrap() = b"previous terminal".to_vec();
        clients.update(&mut cx, |clients, _| {
            clients
                .overviews
                .get_mut("host")
                .unwrap()
                .sessions
                .get_mut("s")
                .unwrap()
                .status
                .status = Status::Working;
        });
        window
            .update(&mut cx, |root, _, cx| root.sync_remote_state(cx))
            .unwrap();
        for _ in 0..1000 {
            if fake.attaches.lock().unwrap().len() == 1 {
                break;
            }
            assert!(cx.background_executor.tick());
        }
        assert_eq!(fake.attaches.lock().unwrap().len(), 1);
        window
            .read_with(&cx, |root, _| {
                assert!(root.remote_client.workspace().unwrap().terminals.is_empty())
            })
            .unwrap();
        clients.update(&mut cx, |clients, _| {
            clients
                .overviews
                .get_mut("host")
                .unwrap()
                .sessions
                .get_mut("s")
                .unwrap()
                .status
                .status = Status::Stopped;
        });
        window
            .update(&mut cx, |root, _, cx| root.sync_remote_state(cx))
            .unwrap();
        fake.fail_attach.store(false, Ordering::SeqCst);
        *fake.snapshot.lock().unwrap() = b"resumed terminal".to_vec();
        clients.update(&mut cx, |clients, _| {
            clients
                .overviews
                .get_mut("host")
                .unwrap()
                .sessions
                .get_mut("s")
                .unwrap()
                .status
                .status = Status::Working;
        });
        window
            .update(&mut cx, |root, _, cx| root.sync_remote_state(cx))
            .unwrap();
        for _ in 0..1000 {
            if fake.attaches.lock().unwrap().len() == 2 {
                break;
            }
            assert!(cx.background_executor.tick());
        }
        assert_eq!(fake.attaches.lock().unwrap().len(), 2);
        cx.run_until_parked();
        let terminal = window
            .read_with(&cx, |root, _| {
                root.remote_client.workspace().unwrap().terminals["s"]
                    .attachment
                    .terminal
                    .clone()
            })
            .unwrap();
        let text = terminal.with_screen(|screen| {
            screen
                .view()
                .visible_cells()
                .map(|cell| cell.c())
                .collect::<String>()
        });
        assert!(text.contains("resumed terminal"));
        assert!(!text.contains("previous terminal"));
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        assert!(visual.debug_bounds("REMOTE_TERMINAL_FAILED").is_none());
        assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_none());
    }
}

#[test]
fn daemon_recovery_replaces_closed_remote_stream_without_taking_control_and_retries_failures() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "ipc-recovery");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    fake.frame_entries.lock().unwrap()[0].recv().unwrap();
    let original = window
        .read_with(&cx, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal
                .clone()
        })
        .unwrap();
    fake.frame_senders.lock().unwrap()[0]
        .send(Err(ClientError::msg("IPC closed")))
        .unwrap();
    fake.emit("daemon/disconnected", serde_json::Value::Null);
    *fake.snapshot.lock().unwrap() = b"fresh snapshot".to_vec();
    fake.emit("daemon/reconnected", serde_json::Value::Null);
    cx.run_until_parked();
    assert_eq!(fake.attaches.lock().unwrap().len(), 2);
    assert!(fake.attaches.lock().unwrap()[0].take_control);
    assert!(!fake.attaches.lock().unwrap()[1].take_control);
    let recovered = window
        .read_with(&cx, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal
                .clone()
        })
        .unwrap();
    assert!(!Arc::ptr_eq(&original, &recovered));
    fake.frame_entries.lock().unwrap()[1].recv().unwrap();
    fake.frame_senders.lock().unwrap()[1]
        .send(Ok(TerminalFrame::Output {
            seq: 2,
            bytes: b"\r\nrecovered output".to_vec().into(),
        }))
        .unwrap();
    fake.frame_entries.lock().unwrap()[1].recv().unwrap();
    let text = recovered.with_screen(|screen| {
        screen
            .view()
            .visible_cells()
            .map(|cell| cell.c())
            .collect::<String>()
    });
    assert!(text.contains("fresh snapshot"));
    assert!(text.contains("recovered output"));
    cx.run_until_parked();
    fake.fail_attach.store(true, Ordering::SeqCst);
    fake.emit("daemon/disconnected", serde_json::Value::Null);
    fake.emit("daemon/reconnected", serde_json::Value::Null);
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual.debug_bounds("REMOTE_TERMINAL_FAILED").is_some());
    fake.fail_attach.store(false, Ordering::SeqCst);
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(workspace::Item::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!fake.attaches.lock().unwrap().last().unwrap().take_control);
    window
        .read_with(&cx, |root, _| {
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"))
        })
        .unwrap();
}

#[test]
fn pair_again_uses_current_directory_identity_and_replaces_link_entry_when_it_changes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let fp_a = "1111 1111 1111 1111 1111";
    let fp_b = "2222 2222 2222 2222 2222";
    let fp_c = "3333 3333 3333 3333 3333";
    let fp_d = "4444 4444 4444 4444 4444";
    let link_b =
        "runner://pair?v=1&fp=22222222222222222222&k=secret-canary-0123456789&n=Studio&r=2";
    let link_c =
        "runner://pair?v=1&fp=33333333333333333333&k=secret-canary-0123456789&n=Studio&r=2";
    let link_d =
        "runner://pair?v=1&fp=44444444444444444444&k=secret-canary-0123456789&n=Studio&r=2";
    let original = Computer {
        id: fp_a.into(),
        fingerprint: fp_a.into(),
        relay_host_id: Some("2".into()),
        ..computers()[1].clone()
    };
    fake.computers.lock().unwrap()[1] = original.clone();
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "identity-change");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(original.clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    {
        let mut rows = fake.computers.lock().unwrap();
        rows[1].id = fp_b.into();
        rows[1].fingerprint = fp_b.into();
        rows[1].paired = false;
    }
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    window
        .update(&mut cx, |root, window, cx| {
            assert_eq!(
                root.remote_client.workspace().unwrap().computer.fingerprint,
                fp_a
            );
            let (_, entries) = root.remote_client.switch_computer_entries(cx);
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[1].computer.id, fp_b);
            assert!(entries[1].unpaired);
            root.remote_client.open_computer_link_pair(
                original,
                pairing::Purpose::Open { new_window: false },
                window,
                cx,
            );
            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
            assert_eq!(dialog.computer.as_ref().unwrap().fingerprint, fp_b);
            assert!(dialog.again);
            let field = dialog.link_field().unwrap().clone();
            field.update(cx, |field, cx| field.set_text(link_b, cx));
        })
        .unwrap();
    {
        let mut rows = fake.computers.lock().unwrap();
        rows[1].id = fp_c.into();
        rows[1].fingerprint = fp_c.into();
    }
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    // Rotate C -> D on the host BEFORE submitting the link for C: submit must abort before
    // forgetting or pairing, and refresh the dialog to D with an empty link field.
    {
        let mut rows = fake.computers.lock().unwrap();
        rows[1].id = fp_d.into();
        rows[1].fingerprint = fp_d.into();
    }
    window
        .update(&mut cx, |root, window, cx| {
            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
            assert_eq!(dialog.computer.as_ref().unwrap().fingerprint, fp_c);
            assert!(dialog.link_field().unwrap().read(cx).text().is_empty());
            assert!(dialog.state == pairing::PairState::Entry);
            let field = dialog.link_field().unwrap().clone();
            field.update(cx, |field, cx| field.set_text(link_c, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        fake.pair_ops.lock().unwrap().is_empty(),
        "stale link after host rotation must neither forget nor pair"
    );
    window
        .update(&mut cx, |root, window, cx| {
            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
            assert_eq!(dialog.computer.as_ref().unwrap().fingerprint, fp_d);
            assert!(dialog.link_field().unwrap().read(cx).text().is_empty());
            assert!(dialog.state == pairing::PairState::Entry);
            let field = dialog.link_field().unwrap().clone();
            field.update(cx, |field, cx| field.set_text(link_d, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(*fake.pair_ops.lock().unwrap(), ["forget", "pair"]);
    assert_eq!(fake.pairs.load(Ordering::SeqCst), 1);
    assert_eq!(fake.pair_links.lock().unwrap().last().unwrap().0, link_d);
}

#[test]
fn pair_again_rejects_mismatched_self_and_wrong_origin_links_without_forgetting() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, clients) = fixture(&mut cx, temp.path());
            let local_status = RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                host_id: Some("1".into()),
                fingerprint: Some("aaaa aaaa aaaa aaaa aaaa".into()),
                origin: runner_core::remote::DEFAULT_ORIGIN.into(),
                ..Default::default()
            };
            *fake.status.lock().unwrap() = local_status.clone();
            store.update(&mut cx, |store, cx| {
                store.remote_status = Some(local_status);
                cx.notify();
            });
            clients.update(&mut cx, |clients, cx| {
                clients.changed_identities.insert("host".into());
                clients.refresh(cx);
            });
            cx.run_until_parked();
            let target = fake.computers.lock().unwrap()[1].clone();
            let window = add_window(&mut cx, &store, temp.path(), "pair-mismatch");
            window
                .update(&mut cx, |root, window, cx| {
                    root.remote_client.open_computer_link_pair(
                        target.clone(),
                        pairing::Purpose::PairOnly,
                        window,
                        cx,
                    );
                })
                .unwrap();
            cx.run_until_parked();

            let other_computer_link =
                "runner://pair?v=1&fp=bbbbbbbbbbbbbbbbbbbb&k=secret-canary-0123456789&n=Work+Mac&r=99";
            let wrong_relay_link =
                "runner://pair?v=1&fp=630dcd2966c433669112&k=secret-canary-0123456789&n=Studio&r=99";
            let self_link =
                "runner://pair?v=1&fp=aaaaaaaaaaaaaaaaaaaa&k=secret-canary-0123456789&n=Laptop&r=1";
            let wrong_origin_link = "runner://pair?v=1&fp=630dcd2966c433669112&k=secret-canary-0123456789&n=Studio&r=42&o=https://other.example";

            for (bad_link, expected_state, expected_substrings) in [
                (
                    other_computer_link,
                    pairing::PairState::TargetMismatch,
                    &["Work Mac", "Studio"][..],
                ),
                (
                    wrong_relay_link,
                    pairing::PairState::TargetMismatch,
                    &["Studio"][..],
                ),
                (
                    wrong_origin_link,
                    pairing::PairState::WrongOrigin,
                    &["https://other.example"][..],
                ),
            ] {
                window
                    .update(&mut cx, |root, window, cx| {
                        let field = root
                            .remote_client
                            .ui
                            .pair
                            .as_ref()
                            .unwrap()
                            .link_field()
                            .unwrap()
                            .clone();
                        field.update(cx, |field, cx| field.set_text(bad_link, cx));
                        root.remote_client.submit_computer_link(window, cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                assert!(
                    fake.pair_ops.lock().unwrap().is_empty(),
                    "rejected link {bad_link} must never forget or pair"
                );
                window
                    .read_with(&cx, |root, cx| {
                        let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                        assert_eq!(dialog.computer.as_ref().unwrap().name, "Studio");
                        assert_eq!(dialog.state, expected_state);
                        let msg = root
                            .remote_client
                            .pair_status_message(cx)
                            .expect("status message must be rendered");
                        assert!(
                            !msg.contains("{other}")
                                && !msg.contains("{computer}")
                                && !msg.contains("{origin}"),
                            "uninterpolated placeholder in {locale:?}: {msg}"
                        );
                        for expected in expected_substrings {
                            assert!(
                                msg.contains(expected),
                                "expected {expected:?} in {locale:?} message: {msg}"
                            );
                        }
                    })
                    .unwrap();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                assert!(visual.debug_bounds("COMPUTER_PAIR_ERROR").is_some());
            }

            // Local-only stale target (relay_host_id = None, as returned by LocalDirectory::merge
            // after the host leaves the account list): must abort before forgetting or pairing,
            // both before and after clients.refresh().
            fake.computers.lock().unwrap()[1].relay_host_id = None;
            window
                .update(&mut cx, |root, window, cx| {
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
                    root.remote_client.submit_computer_link(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert!(
                fake.pair_ops.lock().unwrap().is_empty(),
                "local-only row (relay_host_id=None) must never forget or pair"
            );
            window
                .read_with(&cx, |root, _| {
                    let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                    assert_eq!(dialog.computer.as_ref().unwrap().name, "Studio");
                    assert!(dialog.again);
                    assert_eq!(dialog.state, pairing::PairState::TargetMismatch);
                })
                .unwrap();

            // Target removed completely from the account list: sync_computer_pair must keep the
            // dialog bound to the target (never morph into standalone Add computer), and submit
            // must abort before forgetting or pairing.
            fake.computers.lock().unwrap().retain(|c| c.is_self);
            clients.update(&mut cx, |clients, cx| clients.refresh(cx));
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                    assert_eq!(dialog.computer.as_ref().unwrap().name, "Studio");
                    assert!(dialog.again);
                    assert!(dialog.target_missing);
                    let field = dialog.link_field().unwrap().clone();
                    field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
                    root.remote_client.submit_computer_link(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert!(
                fake.pair_ops.lock().unwrap().is_empty(),
                "disappeared target must never forget or pair"
            );

            // Disappearance on the daemon between opening and submitting (before clients.refresh):
            // background check must abort on current=None without forgetting or pairing.
            fake.computers.lock().unwrap().push(target.clone());
            clients.update(&mut cx, |clients, cx| clients.refresh(cx));
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    root.remote_client.open_computer_link_pair(
                        target.clone(),
                        pairing::Purpose::PairOnly,
                        window,
                        cx,
                    );
                })
                .unwrap();
            fake.computers.lock().unwrap().retain(|c| c.is_self);
            window
                .update(&mut cx, |root, window, cx| {
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
                    root.remote_client.submit_computer_link(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert!(
                fake.pair_ops.lock().unwrap().is_empty(),
                "mid-flight disappearance before forget must never forget or pair"
            );

            // Restore target row and verify standalone Add computer still rejects self links.
            fake.computers.lock().unwrap().push(target.clone());
            clients.update(&mut cx, |clients, cx| clients.refresh(cx));
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    root.remote_client
                        .open_add_computer(pairing::Purpose::PairOnly, window, cx);
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |field, cx| field.set_text(self_link, cx));
                    root.remote_client.submit_computer_link(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert!(fake.pair_ops.lock().unwrap().is_empty());
            window
                .read_with(&cx, |root, _| {
                    assert_eq!(
                        root.remote_client.ui.pair.as_ref().unwrap().state,
                        pairing::PairState::SelfPair
                    );
                })
                .unwrap();

            // Matching link on targeted Pair again succeeds with forget -> pair.
            window
                .update(&mut cx, |root, window, cx| {
                    root.remote_client.open_computer_link_pair(
                        target.clone(),
                        pairing::Purpose::PairOnly,
                        window,
                        cx,
                    );
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
                    root.remote_client.submit_computer_link(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(*fake.pair_ops.lock().unwrap(), ["forget", "pair"]);
            assert_eq!(fake.pairs.load(Ordering::SeqCst), 1);
        });
    }
}

#[test]
fn standalone_add_computer_keeps_input_and_resets_after_offline_4409() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "standalone-offline-reset");
    *fake.refusal.lock().unwrap() = Some("Remote route closed: offline (4409).".into());
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client
                .open_add_computer(pairing::Purpose::PairOnly, window, cx);
            let field = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .clone();
            field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
            assert!(dialog.computer.is_none());
            assert!(dialog.state == pairing::PairState::HostOffline);
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());

    // Clearing the link must reset to Entry and keep the input visible (never collapse to TargetOffline).
    window
        .update(&mut cx, |root, _, cx| {
            let field = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .clone();
            field.update(cx, |field, cx| field.set_text("", cx));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
            assert!(dialog.state == pairing::PairState::Entry);
        })
        .unwrap();
    assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());

    // Pasting a replacement link now pairs normally.
    *fake.refusal.lock().unwrap() = None;
    window
        .update(&mut cx, |root, window, cx| {
            let field = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .clone();
            field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.pairs.load(Ordering::SeqCst), 2);
    window
        .read_with(&cx, |root, _| assert!(root.remote_client.ui.pair.is_none()))
        .unwrap();
}

#[cfg(unix)]
#[test]
fn remote_windows_do_not_suppress_local_notifications_and_clicks_open_local_windows() {
    use runner_core::protocol::{
        node::{NodeRow, NodeType},
        status::{AgentObservation, AgentStatus, HumanInteraction, Lifecycle, WaitReason},
    };
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let row = NodeRow {
        id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
        parent_id: None,
        position: 0,
        node_type: NodeType::Tab,
        name: Some("Local tab".into()),
        ref_id: None,
        layout: Some(
            PaneLayout::single(Some("direct-agent"), &[])
                .serialize()
                .unwrap(),
        ),
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: String::new(),
    };
    store
        .read_with(&cx, |store, _| store.client.clone())
        .node_tab_upsert(runner_core::protocol::node::NodeTabUpsertInput {
            id: row.id.clone(),
            parent_id: None,
            name: "Local tab".into(),
            layout: row.layout.clone().unwrap(),
        })
        .unwrap();
    store.update(&mut cx, |store, _| store.nodes = vec![row.clone()]);
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });
    let window = add_window(&mut cx, &store, temp.path(), "main");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    window
        .update(&mut visual, |root, window, cx| {
            root.tabs = TabSet::from_rows(&[row]);
            root.route = AppRoute::Chat;
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "remote attached on only window before local notification click",
        |visual| {
            window
                .read_with(visual, |root, _| {
                    root.remote_client
                        .workspace()
                        .is_some_and(|r| r.terminals.contains_key("s"))
                })
                .unwrap()
        },
    );
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client
                .workspace()
                .unwrap()
                .sidebar
                .update(cx, |sidebar, cx| {
                    sidebar.cycle_sidebar_view(cx);
                });
        })
        .unwrap();
    visual.run_until_parked();
    let cancels_before = fake.cancels.load(Ordering::SeqCst);
    store.update(&mut visual, |store, cx| {
        store.session_statuses.insert(
            "direct-agent".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    interactions: vec![HumanInteraction {
                        id: "local-approval".into(),
                        reason: WaitReason::Approval,
                        owners: Vec::new(),
                        since: 1,
                    }],
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        store.revisions.activity += 1;
        cx.notify();
    });
    wait_until(
        &mut visual,
        "local notification delivered while remote",
        |_| cx.delivered_system_notifications().len() == 1,
    );
    cx.update(crate::notifications::view_changed);
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
        tag: "direct-agent".into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "new local window opened on clicked chat and cleared notification",
        |cx| {
            let local = cx.update(|cx| {
                cx.windows()
                    .into_iter()
                    .filter_map(|handle| handle.downcast::<NativeRoot>())
                    .find(|handle| handle.window_id() != window.window_id())
            });
            local.is_some_and(|local| {
                local
                    .read_with(cx, |root, _| {
                        root.remote_client.is_local()
                            && root.route == AppRoute::Chat
                            && root.tabs.active().and_then(|tab| tab.focused_session_id())
                                == Some("direct-agent")
                    })
                    .unwrap()
            }) && cx.delivered_system_notifications().is_empty()
        },
    );
    let local_window = cx.update(|cx| {
        let native = cx
            .windows()
            .into_iter()
            .filter_map(|handle| handle.downcast::<NativeRoot>())
            .collect::<Vec<_>>();
        assert_eq!(native.len(), 2);
        native
            .into_iter()
            .find(|handle| handle.window_id() != window.window_id())
            .unwrap()
    });
    assert_ne!(
        local_window
            .read_with(&cx, |root, _| root.window_label.clone())
            .unwrap(),
        window
            .read_with(&cx, |root, _| root.window_label.clone())
            .unwrap()
    );
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        local_window.window_id()
    );
    window
        .read_with(&cx, |root, cx| {
            assert!(root.remote_client.is_active());
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
            assert_eq!(
                root.remote_client
                    .workspace()
                    .unwrap()
                    .sidebar
                    .read(cx)
                    .sidebar_selection(cx),
                crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::Active
                )
            );
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);

    // Clicking a mission notification while the remote window is active reuses the existing local
    // window instead of disconnecting the remote window or spawning a third window.
    window
        .update(&mut cx, |_, window, _| window.activate_window())
        .unwrap();
    wait_app(&mut cx, "remote main reactivated", |cx| {
        cx.read(|cx| cx.active_window().map(|w| w.window_id()) == Some(window.window_id()))
    });
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
        tag: "mission-agent".into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "mission notification opened in existing local window",
        |cx| {
            local_window
                .read_with(cx, |root, _| {
                    root.remote_client.is_local()
                        && root.route == AppRoute::Mission("test-mission".into())
                })
                .unwrap()
        },
    );
    assert_eq!(
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .count()
        }),
        2
    );
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        local_window.window_id()
    );
    window
        .read_with(&cx, |root, cx| {
            assert!(root.remote_client.is_active());
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
            assert_eq!(
                root.remote_client
                    .workspace()
                    .unwrap()
                    .sidebar
                    .read(cx)
                    .sidebar_selection(cx),
                crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::Active
                )
            );
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);
}

#[test]
fn captured_load_reply_cannot_replace_newer_pushes_or_a_newer_request() {
    for push in [
        "remote/overview",
        "remote/connection",
        "remote/session-status",
        "remote/feed",
        "new-load",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (_, fake, clients) = fixture(&mut cx, temp.path());
        let (release, blocked) = mpsc::channel();
        fake.overview_gates
            .lock()
            .unwrap()
            .insert("host".into(), blocked);
        let (started, captured) = mpsc::channel();
        *fake.overview_started.lock().unwrap() = Some(started);
        let client = fake.client();
        let (updates, mut responses) = futures::channel::mpsc::unbounded();
        let worker = std::thread::spawn(move || model::load(&client, "host", &updates, &mut 0));
        captured
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let begin = futures::executor::block_on(responses.next()).unwrap();
        clients.update(&mut cx, |state, _| state.apply(begin));
        let mut newer = overview();
        newer.tabs[0].name = "Newer pushed tab".into();
        let session = newer.sessions.keys().next().unwrap().clone();
        clients.update(&mut cx, |state, _| {
            state.overviews.insert("host".into(), overview());
            state.connections.insert("host".into(), Connection::Reconnecting);
            if matches!(push, "remote/connection" | "new-load") {
                state.apply_event(ClientEvent { name:"remote/overview".into(), payload:serde_json::json!({"computer":"host","overview":newer}) });
            }
            let payload = match push {
                "remote/overview" => serde_json::json!({"computer":"host","overview":newer}),
                "remote/session-status" => serde_json::json!({"computer":"host","status":{"session":session,"status":"working","reason":null,"unread":true}}),
                _ => serde_json::json!({"computer":"host","state":"reconnecting"}),
            };
            if push == "new-load" { state.apply(model::Update::LoadStarted("host".into(), 2)); }
            else { state.apply_event(ClientEvent { name: push.into(), payload }); }
        });
        release.send(()).unwrap();
        worker.join().unwrap();
        futures::executor::block_on(async {
            while let Some(update) = responses.next().await {
                clients.update(&mut cx, |state, _| state.apply(update));
            }
        });
        clients.read_with(&cx, |state, _| {
            let pushed = matches!(push, "remote/overview" | "remote/connection" | "new-load");
            assert_eq!(
                state.overviews["host"].tabs[0].name,
                if pushed {
                    "Newer pushed tab".to_owned()
                } else {
                    overview().tabs[0].name.clone()
                }
            );
            assert!(
                state.connection("host")
                    == if matches!(push, "remote/connection" | "new-load") {
                        Connection::Reconnecting
                    } else {
                        Connection::Connected
                    }
            );
            if push == "remote/session-status" {
                assert!(state.overviews["host"].sessions[&session].status.unread);
            }
        });
    }
}

#[test]
fn input_error_events_render_for_current_remote_chat_mission_and_drawer_during_route_loss() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for surface in ["chat", "mission", "mission-drawer"] {
        for order in ["connected", "connection-first", "error-first"] {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            let mut data = overview();
            if surface.starts_with("mission") {
                data.tabs.clear();
                data.missions[0]
                    .members
                    .push(runner_core::companion::Member {
                        handle: "coder".into(),
                        session: "s".into(),
                        lead: true,
                    });
            }
            let session = if surface.ends_with("drawer") {
                let mut shell = data.sessions["s"].clone();
                shell.kind = runner_core::companion::SessionKind::Shell;
                data.sessions.insert("drawer-shell".into(), shell);
                if surface.starts_with("mission") {
                    data.missions[0].shells.push("drawer-shell".into());
                } else {
                    data.tabs[0].shells.push("drawer-shell".into());
                }
                "drawer-shell"
            } else {
                "s"
            };
            fake.set_overview(data);
            let window = add_window(&mut cx, &store, temp.path(), surface);
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(computers()[1].clone(), false, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            if surface.starts_with("mission") {
                window
                    .update(&mut cx, |root, window, cx| {
                        root.remote_client
                            .workspace()
                            .unwrap()
                            .mission_workspace
                            .update(cx, |workspace, cx| {
                                workspace.focus_status_session("remote-mission", "s", window, cx)
                            });
                        root.remote_client.attach_remote_panes(cx);
                    })
                    .unwrap();
                cx.run_until_parked();
            }
            if surface.ends_with("drawer") {
                window
                    .update(&mut cx, |root, window, cx| {
                        root.toggle_terminal_drawer(window, cx)
                    })
                    .unwrap();
                cx.run_until_parked();
            }
            window
                .read_with(&cx, |root, _| {
                    assert!(root
                        .remote_client
                        .workspace()
                        .unwrap()
                        .terminals
                        .contains_key(session))
                })
                .unwrap();
            if order == "connection-first" {
                fake.emit("remote/connection", serde_json::json!({"computer":"host","state":"reconnecting","error":"route lost"}));
                cx.run_until_parked();
            }
            fake.emit("session/input-error", serde_json::json!({"session_id":runner_core::remote::terminal_address("host",session),"message":"Paste was discarded"}));
            cx.run_until_parked();
            if order == "error-first" {
                fake.emit("remote/connection", serde_json::json!({"computer":"host","state":"disconnected","error":"route lost"}));
                cx.run_until_parked();
            }
            window
                .read_with(&cx, |root, _| {
                    let toast = root.toasts.active().expect("error toast should be active");
                    assert_eq!(toast.tone, crate::toast::ToastTone::Error);
                    assert_eq!(toast.message, "Paste was discarded");
                })
                .unwrap();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(
                visual.debug_bounds("GLOBAL_TOAST").is_some(),
                "{surface}/{order}"
            );
            assert!(
                visual.debug_bounds("REMOTE_ACTION_ERROR").is_none(),
                "{surface}/{order}"
            );
        }
    }
}

#[test]
fn remote_input_errors_and_late_write_callbacks_do_not_leak_to_other_targets() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "input-isolation");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    for address in [
        "s".to_owned(),
        runner_core::remote::terminal_address("other", "s"),
        runner_core::remote::terminal_address("host", "hidden"),
    ] {
        fake.emit(
            "session/input-error",
            serde_json::json!({"session_id":address,"message":"wrong target"}),
        );
        cx.run_until_parked();
        window
            .read_with(&cx, |root, _| {
                assert!(root.toasts.active().is_none());
            })
            .unwrap();
    }
    let old_input = window
        .read_with(&cx, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal_input
                .clone()
        })
        .unwrap();
    fake.fail_input.store(true, Ordering::SeqCst);
    window
        .update(&mut cx, |_, window, cx| {
            old_input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "paste", window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert_eq!(
                root.toasts
                    .active()
                    .filter(|toast| toast.tone == crate::toast::ToastTone::Error)
                    .map(|toast| toast.message.as_str()),
                Some("input was discarded")
            )
        })
        .unwrap();
    window
        .update(&mut cx, |root, window, cx| {
            root.return_to_this_computer(window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    fake.emit("session/input-error", serde_json::json!({"session_id":runner_core::remote::terminal_address("host","s"),"message":"old target"}));
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_local());
            assert!(root.toasts.active().is_none());
        })
        .unwrap();
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |_, window, cx| {
            old_input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "stale", window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert!(root.toasts.active().is_none());
        })
        .unwrap();
}

#[test]
fn pair_then_open_connects_when_follow_pushes_without_a_new_connection_event() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.computers.lock().unwrap()[1].paired = false;
    fake.follow_push.store(true, Ordering::SeqCst);
    clients.update(&mut cx, |state, cx| state.refresh(cx));
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "pair-open-push");
    window
        .update(&mut cx, |root, window, cx| {
            let computer = fake.computers.lock().unwrap()[1].clone();
            root.remote_client.open_computer_link_pair(
                computer,
                pairing::Purpose::Open { new_window: false },
                window,
                cx,
            );
            let field = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .clone();
            field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.pairs.load(Ordering::SeqCst), 1);
    assert!(fake
        .follows
        .lock()
        .unwrap()
        .contains(&("host".into(), true)));
    window
        .read_with(&cx, |root, _| {
            let remote = root.remote_client.workspace().unwrap();
            assert!(remote.connection == Connection::Connected);
            assert!(remote.terminals.contains_key("s"));
        })
        .unwrap();
}

#[test]
fn retry_on_a_busy_live_route_connects_despite_data_pushes_during_load() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.follow_push.store(true, Ordering::SeqCst);
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut("s")
        .unwrap()
        .status
        .status = Status::Working;
    let window = add_window(&mut cx, &store, temp.path(), "retry-busy-push");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let calls = fake.overview_calls.load(Ordering::SeqCst);
    clients.update(&mut cx, |state, cx| {
        state.connections.insert("host".into(), Connection::Opening);
        state.send(Command::Retry("host".into()));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(fake.overview_calls.load(Ordering::SeqCst) > calls);
    assert_eq!(fake.pairs.load(Ordering::SeqCst), 0);
    clients.read_with(&cx, |state, _| {
        assert!(state.connection("host") == Connection::Connected);
        assert!(state.overviews["host"].sessions["s"].status.status == Status::Working);
    });
    window
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.workspace().unwrap().connection == Connection::Connected)
        })
        .unwrap();
}

#[test]
fn duplicate_incoming_keys_keep_separate_device_rows_and_revoke_menus() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _, _) = fixture(&mut cx, temp.path());
    let computers = computers();
    let trust = RemoteTrust {
        devices: vec![
            device("Studio", "first-key"),
            device("Studio", "second-key"),
        ],
        ..Default::default()
    };
    let rows = model::computer_rows(&computers, &trust, &HashMap::new());
    assert_eq!(rows.len(), computers.len() + 2);
    assert!(rows[1].devices.is_empty());
    let window = add_window(&mut cx, &store, temp.path(), "duplicate-devices");
    window
        .update(&mut cx, |root, _, cx| {
            for (row, key) in rows[computers.len()..]
                .iter()
                .zip(["first-key", "second-key"])
            {
                assert!(row.computer.is_none());
                assert_eq!(row.devices.len(), 1);
                assert_eq!(row.devices[0].fingerprint, key);
                assert!(root
                    .remote_client
                    .computer_menu(row.computer, &row.devices, true, cx)
                    .is_some());
            }
            let menus = root.remote_client.ui.menus.borrow();
            assert!(menus.keys().any(|k| k.contains("first-key")));
            assert!(menus.keys().any(|k| k.contains("second-key")));
        })
        .unwrap();
}

#[test]
fn duplicate_pairing_labels_leave_each_device_unmatched_and_neither_computer_can_revoke_it() {
    for names in [
        ["Studio".to_owned(), "Studio".to_owned()],
        [
            format!("{}A", "名".repeat(22)),
            format!("{}B", "名".repeat(22)),
        ],
    ] {
        let mut computers = computers();
        computers[1].name = names[0].clone();
        computers.push(Computer {
            id: "other".into(),
            name: names[1].clone(),
            ..Default::default()
        });
        let trust = RemoteTrust {
            devices: vec![
                device(model::device_name(&names[0]), "first-key"),
                device(model::device_name(&names[1]), "second-key"),
            ],
            ..Default::default()
        };
        let empty = HashMap::new();
        let rows = model::computer_rows(&computers, &trust, &empty);
        assert_eq!(rows.len(), 5);
        assert!(rows[1].access == Access::Outgoing);
        assert!(rows[2].access == Access::Unpaired);
        for computer in &computers[1..] {
            assert!(model::incoming_devices(computer, &computers, &trust, &empty).is_empty());
        }
        assert!(rows[1].devices.is_empty() && rows[2].devices.is_empty());
        for (row, fingerprint) in rows[3..].iter().zip(["first-key", "second-key"]) {
            assert!(row.computer.is_none());
            assert_eq!(row.devices.len(), 1);
            assert_eq!(row.devices[0].fingerprint, fingerprint);
        }
        computers[0].name = names[0].clone();
        computers.pop();
        assert!(model::incoming_devices(&computers[1], &computers, &trust, &empty).is_empty());
    }
}

#[test]
fn slow_overview_and_directory_do_not_block_other_computers() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_, fake, _) = fixture(&mut cx, temp.path());
    for id in ["other", "forget"] {
        fake.computers.lock().unwrap().push(Computer {
            id: id.into(),
            paired: true,
            ..Default::default()
        });
    }
    let (unblock, blocked) = mpsc::channel();
    fake.overview_gates
        .lock()
        .unwrap()
        .insert("host".into(), blocked);
    let (started, entered) = mpsc::channel();
    *fake.overview_started.lock().unwrap() = Some(started);
    let (commands, requests) = futures::channel::mpsc::unbounded();
    let (updates, mut responses) = futures::channel::mpsc::unbounded();
    let jobs = Arc::new(Mutex::new(Vec::new()));
    let workers = jobs.clone();
    let client = fake.client();
    let dispatcher = std::thread::spawn(move || {
        futures::executor::block_on(model::run_commands(client, requests, updates, move |job| {
            workers
                .lock()
                .unwrap()
                .push(std::thread::spawn(move || futures::executor::block_on(job)));
        }))
    });
    let (observed, results) = mpsc::channel();
    let observer = std::thread::spawn(move || {
        futures::executor::block_on(async move {
            while let Some(update) = responses.next().await {
                observed.send(update).unwrap();
            }
        })
    });
    let timeout = std::time::Duration::from_secs(5);
    commands
        .unbounded_send(Command::Acquire("host".into()))
        .unwrap();
    assert_eq!(entered.recv_timeout(timeout).unwrap(), "host");
    assert!(
        matches!(results.recv_timeout(timeout).unwrap(), model::Update::LoadStarted(id, 1) if id == "host")
    );
    commands.unbounded_send(Command::Refresh).unwrap();
    assert!(matches!(
        results.recv_timeout(timeout).unwrap(),
        model::Update::Access(_, true)
    ));
    assert!(matches!(
        results.recv_timeout(timeout).unwrap(),
        model::Update::Computers(_, Ok(_))
    ));
    let (release_directory, block_directory) = mpsc::channel();
    let (directory_started, directory_entered) = mpsc::channel();
    *fake.directory_gate.lock().unwrap() = Some(block_directory);
    *fake.directory_started.lock().unwrap() = Some(directory_started);
    commands.unbounded_send(Command::Refresh).unwrap();
    directory_entered.recv_timeout(timeout).unwrap();
    commands
        .unbounded_send(Command::Acquire("other".into()))
        .unwrap();
    commands
        .unbounded_send(Command::Retry("other".into()))
        .unwrap();
    commands
        .unbounded_send(Command::Forget("forget".into()))
        .unwrap();
    let (mut connected, mut forgotten) = (0, false);
    while connected < 2 || !forgotten {
        match results.recv_timeout(timeout).unwrap() {
            model::Update::Connection(id, _, Connection::Connected) if id == "other" => {
                connected += 1
            }
            model::Update::Forgotten(id, true) if id == "forget" => forgotten = true,
            _ => {}
        }
    }
    assert_eq!(fake.pairs.load(Ordering::SeqCst), 0);
    commands
        .unbounded_send(Command::Release("other".into()))
        .unwrap();
    drop(commands);
    dispatcher.join().unwrap();
    unblock.send(()).unwrap();
    release_directory.send(()).unwrap();
    for job in std::mem::take(&mut *jobs.lock().unwrap()) {
        job.join().unwrap();
    }
    observer.join().unwrap();
    let follows = fake.follows.lock().unwrap();
    for id in ["host", "other"] {
        assert_eq!(
            follows
                .iter()
                .filter(|(computer, follow)| computer == id && !follow)
                .count(),
            1
        );
    }
}

#[test]
fn forgetting_locally_closes_the_mirror_and_uses_plain_pairing_copy_despite_late_events() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, clients) = fixture(&mut cx, temp.path());
            let window = add_window(&mut cx, &store, temp.path(), "forget");
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(computers()[1].clone(), false, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            clients.read_with(&cx, |clients, _| {
                clients.send(Command::Forget("host".into()))
            });
            cx.run_until_parked();
            for (state, error) in [
                ("disconnected", ""),
                ("reconnecting", "Remote channel: unknownDevice."),
                ("connected", ""),
            ] {
                fake.emit(
                    "remote/connection",
                    serde_json::json!({"computer":"host","state":state,"error":error}),
                );
            }
            fake.emit(
                "remote/overview",
                serde_json::json!({"computer":"host","overview":overview()}),
            );
            fake.emit("daemon/reconnected", serde_json::Value::Null);
            cx.run_until_parked();
            assert!(
                clients.read_with(&cx, |clients, _| clients.connection("host"))
                    == Connection::Forgotten
            );
            window
                .read_with(&cx, |root, _| {
                    let remote = root.remote_client.workspace().unwrap();
                    assert!(remote.connection == Connection::Forgotten);
                    assert!(remote.terminals.is_empty());
                })
                .unwrap();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(visual.debug_bounds("REMOTE_CONNECTION_CARD").is_some());
            window
                .update(&mut cx, |root, window, cx| {
                    root.remote_client.open_computer_pair(
                        computers()[1].clone(),
                        pairing::Purpose::Open { new_window: false },
                        window,
                        cx,
                    );
                    assert!(!root.remote_client.ui.pair.as_ref().unwrap().again);
                })
                .unwrap();
        });
    }
}

fn two_tab_overview() -> Overview {
    let mut data = overview();
    let mut tab = data.tabs[0].clone();
    tab.id = "tab-b".into();
    tab.name = "Tab B".into();
    tab.panes = runner_core::companion::Pane::Leaf {
        session: Some("b".into()),
    };
    data.tabs.push(tab);
    let mut session = data.sessions["s"].clone();
    session.title = "Session B".into();
    data.sessions.insert("b".into(), session);
    data
}

fn wait_for_remote_window(
    visual: &mut VisualTestContext,
    window: gpui::WindowHandle<NativeRoot>,
    label: &str,
    check: impl Fn(&NativeRoot, &Window, &App) -> bool,
) {
    wait_until(visual, label, |visual| {
        window
            .update(visual, |root, window, cx| check(root, window, cx))
            .unwrap()
    });
}

fn wait_for_remote_focus(
    visual: &mut VisualTestContext,
    window: gpui::WindowHandle<NativeRoot>,
    id: &str,
) {
    wait_for_remote_window(
        visual,
        window,
        &format!("remote terminal {id} focused"),
        |root, window, _| {
            root.active_focused_session_id().as_deref() == Some(id)
                && root
                    .remote_client
                    .remote_terminal_focus(id)
                    .is_some_and(|focus| focus.is_focused(window))
        },
    );
}

fn remote_shell_window(
    cx: &mut TestAppContext,
    path: &std::path::Path,
    mut data: Overview,
) -> (gpui::WindowHandle<NativeRoot>, VisualTestContext, Arc<Fake>) {
    cx.update(|cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        )
    });
    let (store, fake, _) = fixture(cx, path);
    enable_front_page(&fake);
    let shell = data.sessions.get_mut("s").unwrap();
    shell.kind = runner_core::companion::SessionKind::Shell;
    shell.runtime = Some("shell".into());
    fake.set_overview(data);
    let window = add_window(cx, &store, path, "new-remote-terminal");
    window.update(cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.update(|window, _| window.activate_window());
    wait_for_remote_focus(&mut visual, window, "s");
    (window, visual, fake)
}

fn shell_placement_overview(fake: &Fake) -> Overview {
    let mut data = fake.overview.lock().unwrap().clone();
    let layout = &action_trace(fake, "layout")[0];
    let id = layout["target"]["id"].as_str().unwrap();
    let panes = serde_json::from_value(layout["panes"].clone()).unwrap();
    if let Some(tab) = data.tabs.iter_mut().find(|tab| tab.id == id) {
        tab.panes = panes;
    } else {
        let mut tab = data.tabs[0].clone();
        tab.id = id.into();
        tab.project = None;
        tab.pinned = false;
        tab.panes = panes;
        data.tabs.push(tab);
    }
    data.sessions
        .insert("started-session".into(), data.sessions["s"].clone());
    data
}

fn wait_for_shell_activation(
    visual: &mut VisualTestContext,
    window: gpui::WindowHandle<NativeRoot>,
) {
    wait_for_remote_window(visual, window, "shell placement accepted", |root, _, _| {
        root.remote_client
            .workspace()
            .unwrap()
            .activate_session
            .as_deref()
            == Some("started-session")
    });
}

fn type_into_remote_shell(visual: &mut VisualTestContext, fake: &Fake, id: &str) {
    visual.simulate_keystrokes("x");
    wait_until(
        visual,
        "one keystroke delivered only to the focused shell",
        |_| fake.input.lock().unwrap().as_slice() == [(format!("remote:host:{id}"), b"x".to_vec())],
    );
}

fn remote_empty_split() -> Overview {
    let mut data = overview();
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split":"column", "sizes":[0.5,0.5], "a":{"session":"s"}, "b":{"session":null}
    }))
    .unwrap();
    data
}

#[test]
fn new_remote_terminal_focuses_a_controlled_split_when_overview_precedes_reply() {
    use crate::surfaces::front_page::actions::{ShellStart, WorkspaceAction};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for controlled in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();

        let data = if controlled {
            overview()
        } else {
            remote_empty_split()
        };
        let (window, mut visual, fake) = remote_shell_window(&mut cx, temp.path(), data);
        if !controlled {
            *fake.controller.lock().unwrap() = TerminalController::None;
            fake.fail_claim.store(true, Ordering::SeqCst);
        }
        let (action, reply) = window
            .update(&mut visual, |root, window, cx| {
                let mut draft = root.front_page_layout().unwrap().clone();
                let pane = if controlled {
                    draft
                        .split(&draft.focused_pane_id.clone(), SplitOrientation::Column)
                        .unwrap()
                } else {
                    let pane = draft.root.leaves()[1].id.clone();
                    root.focus_pane(&pane, cx);
                    root.chat_focus.focus(window, cx);
                    pane
                };
                let input = ShellStart {
                    draft,
                    pane: Some(pane),
                    project: None,
                    cwd: None,
                    worktree: None,
                    size: (80, 24),
                };
                let (action, operation) =
                    WorkspaceAction::shell(root, input, Some(window), cx).unwrap();
                (action, operation())
            })
            .unwrap();
        fake.set_overview(shell_placement_overview(&fake));
        wait_for_remote_window(
            &mut visual,
            window,
            "split already attached before action reply",
            |root, _, _| {
                root.remote_client
                    .workspace()
                    .unwrap()
                    .terminals
                    .get("started-session")
                    .is_some_and(|pane| {
                        if controlled {
                            pane.attachment.terminal.control().desktop()
                        } else {
                            pane.control_failed
                        }
                    })
            },
        );
        wait_for_remote_focus(
            &mut visual,
            window,
            if controlled { "s" } else { "started-session" },
        );
        *fake.controller.lock().unwrap() = TerminalController::Desktop;
        let first_focus = window
            .update(&mut visual, |root, _, cx| {
                let first_focus = root
                    .remote_client
                    .remote_terminal_focus("started-session")
                    .unwrap();
                WorkspaceAction::complete(root, action, reply, |done| done, cx);
                first_focus
            })
            .unwrap();
        wait_for_remote_focus(&mut visual, window, "started-session");
        let attaches: Vec<_> = fake
            .attaches
            .lock()
            .unwrap()
            .iter()
            .filter(|config| config.session == "started-session")
            .map(|config| config.take_control)
            .collect();
        let expected: &[bool] = if controlled { &[false] } else { &[false, true] };
        assert_eq!(attaches, expected);
        assert_eq!(
            visual.update(|window, _| first_focus.is_focused(window)),
            controlled
        );
        type_into_remote_shell(&mut visual, &fake, "started-session");
    }
}

#[test]
fn new_remote_terminal_from_launcher_respects_a_later_sibling_selection() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for switch in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (window, mut visual, fake) =
            remote_shell_window(&mut cx, temp.path(), remote_empty_split());
        window
            .update(&mut visual, |root, window, cx| {
                let empty = root.front_page_layout().unwrap().root.leaves()[1]
                    .id
                    .clone();
                root.open_pane_chat_modal(&empty, window, cx);
                root.test_start_launcher_terminal(window, cx);
            })
            .unwrap();
        wait_for_shell_activation(&mut visual, window);
        if switch {
            window
                .update(&mut visual, |root, window, cx| {
                    let sibling = root.front_page_layout().unwrap().root.leaves()[0]
                        .id
                        .clone();
                    root.focus_terminal(&sibling, "s", window, cx);
                })
                .unwrap();
        }
        fake.set_overview(shell_placement_overview(&fake));
        wait_for_remote_window(&mut visual, window, "split attached", |root, _, _| {
            root.remote_client
                .remote_terminal_focus("started-session")
                .is_some()
        });
        let expected = if switch { "s" } else { "started-session" };
        wait_for_remote_focus(&mut visual, window, expected);
        type_into_remote_shell(&mut visual, &fake, expected);
    }
}

#[test]
fn new_remote_terminal_receives_first_key_while_previous_shell_stays_attached() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for palette in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (window, mut visual, fake) = remote_shell_window(&mut cx, temp.path(), overview());
        if palette {
            visual.simulate_keystrokes(&crate::keymap::platform_default("shift-cmd-p"));
            visual.simulate_keystrokes("n e w space t e r m i n a l enter");
        } else {
            visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-t"));
        }
        wait_for_shell_activation(&mut visual, window);
        let data = shell_placement_overview(&fake);
        let mut temporary = data.clone();
        temporary.tabs.last_mut().unwrap().id = "temporary-start-tab".into();
        fake.set_overview(temporary);
        wait_for_remote_window(
            &mut visual,
            window,
            "temporary tab visible without activation",
            |root, _, _| {
                root.remote_client
                    .tab_layout("temporary-start-tab")
                    .is_some()
            },
        );
        wait_for_remote_focus(&mut visual, window, "s");
        fake.set_overview(data);
        wait_for_remote_focus(&mut visual, window, "started-session");
        window
            .update(&mut visual, |root, window, _| {
                let previous = root.remote_client.remote_terminal_focus("s").unwrap();
                assert!(!previous.is_focused(window));
            })
            .unwrap();
        type_into_remote_shell(&mut visual, &fake, "started-session");
    }
}

#[test]
fn new_remote_terminal_drops_activation_after_navigation_or_conflicting_placement() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for navigate in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (window, mut visual, fake) =
            remote_shell_window(&mut cx, temp.path(), two_tab_overview());
        visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-t"));
        wait_for_shell_activation(&mut visual, window);
        let data = shell_placement_overview(&fake);
        let expected = if navigate {
            visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-2"));
            wait_for_remote_focus(&mut visual, window, "b");
            "b"
        } else {
            let mut conflict = data.clone();
            let tab = conflict.tabs.last_mut().unwrap();
            tab.panes = runner_core::companion::Pane::Leaf { session: None };
            let id = tab.id.clone();
            fake.set_overview(conflict);
            wait_for_remote_window(
                &mut visual,
                window,
                "conflicting placement settled",
                |root, _, _| {
                    root.remote_client.tab_layout(&id).is_some()
                        && !root.remote_client.layout_pending(&id)
                },
            );
            "s"
        };
        fake.set_overview(data);
        wait_for_remote_window(
            &mut visual,
            window,
            "new tab arrived in background",
            |root, _, _| {
                root.remote_client
                    .session_tab_layout("started-session")
                    .is_some()
            },
        );
        wait_for_remote_focus(&mut visual, window, expected);
        type_into_remote_shell(&mut visual, &fake, expected);
    }
}

#[test]
fn new_remote_terminal_leaves_the_palette_focused_before_placement_or_attachment() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for placed in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (window, mut visual, fake) = remote_shell_window(&mut cx, temp.path(), overview());
        visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-t"));
        wait_for_shell_activation(&mut visual, window);
        let data = shell_placement_overview(&fake);
        if placed {
            let mut pending = data.clone();
            pending
                .sessions
                .get_mut("started-session")
                .unwrap()
                .status
                .status = Status::Stopped;
            fake.set_overview(pending);
            wait_for_remote_window(
                &mut visual,
                window,
                "chat owns focus before attachment",
                |root, window, _| {
                    root.active_focused_session_id().as_deref() == Some("started-session")
                        && root.chat_focus.is_focused(window)
                },
            );
        }
        visual.simulate_keystrokes(&crate::keymap::platform_default("shift-cmd-p"));
        fake.set_overview(data);
        wait_for_remote_window(
            &mut visual,
            window,
            "palette still focused after attachment",
            |root, window, cx| {
                root.remote_client
                    .remote_terminal_focus("started-session")
                    .is_some()
                    && root
                        .command_palette
                        .read(cx)
                        .input_focused_for_test(window, cx)
            },
        );
        visual.simulate_keystrokes("x");
        wait_for_remote_window(
            &mut visual,
            window,
            "marker entered in palette",
            |root, _, cx| root.command_palette.read(cx).query_for_test() == "x",
        );
        assert!(fake.input.lock().unwrap().is_empty());
    }
}

#[test]
fn new_remote_terminal_retries_placement_once_and_keeps_shortcuts_after_attachment_failure() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (window, mut visual, fake) = remote_shell_window(&mut cx, temp.path(), overview());
    fake.queue_result("layout", Err(ClientError::msg("Placement refused")));
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-t"));
    wait_until(&mut visual, "placement retry available", |visual| {
        visual.debug_bounds("TOAST_ACTION").is_some()
    });
    wait_for_remote_focus(&mut visual, window, "s");
    let retry = visual.debug_bounds("TOAST_ACTION").unwrap();
    visual.simulate_click(retry.center(), gpui::Modifiers::default());
    wait_for_shell_activation(&mut visual, window);
    assert_eq!(fake.request_count("startShell"), 1);
    assert_eq!(fake.request_count("layout"), 2);
    fake.fail_attach.store(true, Ordering::SeqCst);
    fake.set_overview(shell_placement_overview(&fake));
    wait_for_remote_window(
        &mut visual,
        window,
        "attachment failed with chat focus",
        |root, window, _| {
            root.remote_client.remote_terminal_failed("started-session")
                && root.chat_focus.is_focused(window)
        },
    );
    fake.fail_attach.store(false, Ordering::SeqCst);
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-2"));
    wait_for_remote_focus(&mut visual, window, "started-session");
    type_into_remote_shell(&mut visual, &fake, "started-session");
}

#[test]
fn remote_tab_shortcuts_keep_keyboard_focus_across_first_attach_and_repeat_visits() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        )
    });
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_overview(two_tab_overview());
    let window = add_window(&mut cx, &store, temp.path(), "remote-shortcut-focus");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    wait_for_remote_focus(&mut visual, window, "s");

    visual.simulate_keystrokes(&crate::keymap::platform_default("shift-cmd-p"));
    for shortcut in ["cmd-2", "cmd-3"] {
        visual.simulate_keystrokes(&crate::keymap::platform_default(shortcut));
        wait_until(
            &mut visual,
            "palette keeps focus on the original chat",
            |visual| {
                window
                    .update(visual, |root, window, cx| {
                        let palette = root.command_palette.read(cx);
                        palette.is_open()
                            && palette.input_focused_for_test(window, cx)
                            && root.active_focused_session_id().as_deref() == Some("s")
                    })
                    .unwrap()
            },
        );
    }
    visual.simulate_keystrokes("escape");
    wait_for_remote_focus(&mut visual, window, "s");

    fake.fail_attach.store(true, Ordering::SeqCst);
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-2"));
    wait_until(&mut visual, "focus without a terminal", |visual| {
        window
            .update(visual, |root, window, _| {
                root.remote_client.remote_terminal_failed("b") && root.chat_focus.is_focused(window)
            })
            .unwrap()
    });
    fake.fail_attach.store(false, Ordering::SeqCst);
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");

    for _ in 0..2 {
        visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-2"));
        wait_for_remote_focus(&mut visual, window, "b");
        visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
        wait_until(&mut visual, "remote mission feed focused", |visual| {
            window
                .update(visual, |root, window, cx| {
                    root.remote_client
                        .remote_mission_workspace()
                        .is_some_and(|workspace| {
                            workspace
                                .read(cx)
                                .has_neutral_remote_focus(window.focused(cx).as_ref())
                        })
                })
                .unwrap()
        });
        visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
        wait_for_remote_focus(&mut visual, window, "s");
    }
    visual.simulate_keystrokes("x");
    wait_until(
        &mut visual,
        "keystroke delivered to the selected tab",
        |_| fake.input.lock().unwrap().as_slice() == [("remote:host:s".into(), b"x".to_vec())],
    );
}

#[test]
fn remote_mission_feed_restores_focused_composer_after_numbered_return_while_preserving_neutral_first_entry(
) {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        )
    });
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_features(&[
        "catalog",
        "feed",
        "post",
        "rename",
        "layout",
        "resumeMission",
        "archive",
    ]);
    let mut data = two_tab_overview();
    data.sessions.insert(
        "member".into(),
        serde_json::from_value(serde_json::json!({
            "kind": "chat",
            "title": "Member",
            "runtime": "codex",
            "status": "working",
            "unread": false
        }))
        .unwrap(),
    );
    data.missions[0].members = vec![serde_json::from_value(serde_json::json!({
        "session": "member",
        "handle": "coder",
        "role": "Coder",
        "runtime": "codex",
        "lead": true,
        "resumability": "saved"
    }))
    .unwrap()];
    fake.set_overview(data.clone());
    let window = add_window(&mut cx, &store, temp.path(), "remote-feed-return-focus");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    wait_for_remote_focus(&mut visual, window, "s");

    // Switch remote single-host sidebar to Active view to match the reported REMOTE-TERM-15 flow.
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(
                crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::Active,
                ),
                window,
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();

    // 1. First entry to Mission Feed stays neutral; typing does not leak to old chat or member.
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    wait_until(
        &mut visual,
        "neutral first entry on remote mission feed",
        |visual| {
            window
                .update(visual, |root, window, cx| {
                    root.remote_client
                        .remote_mission_workspace()
                        .is_some_and(|ws| {
                            ws.read(cx)
                                .has_neutral_remote_focus(window.focused(cx).as_ref())
                        })
                })
                .unwrap()
        },
    );
    fake.input.lock().unwrap().clear();
    visual.simulate_keystrokes("n");
    visual.run_until_parked();
    window
        .read_with(&visual, |root, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert_eq!(ws.read(cx).test_composer_text(cx), "");
        })
        .unwrap();
    assert!(fake.input.lock().unwrap().is_empty());

    // Leaving and returning from neutral entry keeps neutral focus.
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    wait_until(&mut visual, "neutral return stays neutral", |visual| {
        window
            .update(visual, |root, window, cx| {
                root.remote_client
                    .remote_mission_workspace()
                    .is_some_and(|ws| {
                        ws.read(cx)
                            .has_neutral_remote_focus(window.focused(cx).as_ref())
                    })
            })
            .unwrap()
    });

    // 2. Focus the Feed composer, type a draft, move caret mid-draft, and reselect the active mission.
    let composer_focus = window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            let focus = ws.read(cx).test_composer_focus_handle(cx);
            focus.focus(window, cx);
            focus
        })
        .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes("ab");
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert_eq!(ws.read(cx).test_composer_text(cx), "ab");
            ws.update(cx, |ws, cx| ws.test_set_composer_caret(1, cx));
            assert_eq!(ws.read(cx).test_composer_caret(cx), 1);
        })
        .unwrap();
    visual.run_until_parked();

    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    visual.run_until_parked();
    visual.simulate_keystrokes("!");
    wait_until(
        &mut visual,
        "reselect preserves composer focus and caret",
        |visual| {
            window
                .update(visual, |root, window, cx| {
                    let ws = root.remote_client.remote_mission_workspace().unwrap();
                    composer_focus.is_focused(window)
                        && ws.read(cx).test_composer_text(cx) == "a!b"
                        && ws.read(cx).test_composer_caret(cx) == 2
                })
                .unwrap()
        },
    );

    // 3. Switch away via Cmd+1, confirm chat receives typing, then return via Cmd+3 without clicking.
    fake.input.lock().unwrap().clear();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");
    visual.simulate_keystrokes("z");
    wait_until(&mut visual, "chat s receives z", |_| {
        fake.input.lock().unwrap().as_slice() == [("remote:host:s".into(), b"z".to_vec())]
    });
    fake.input.lock().unwrap().clear();

    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    wait_until(
        &mut visual,
        "composer focus restored on Cmd+3 return",
        |visual| {
            window
                .update(visual, |root, window, cx| {
                    root.remote_client
                        .remote_mission_workspace()
                        .is_some_and(|ws| {
                            composer_focus.is_focused(window)
                                && ws.read(cx).test_composer_text(cx) == "a!b"
                                && ws.read(cx).test_composer_caret(cx) == 2
                        })
                })
                .unwrap()
        },
    );
    visual.simulate_keystrokes("f");
    wait_until(&mut visual, "marker inserted at restored caret", |visual| {
        window
            .update(visual, |root, _, cx| {
                let ws = root.remote_client.remote_mission_workspace().unwrap();
                ws.read(cx).test_composer_text(cx) == "a!fb"
                    && ws.read(cx).test_composer_caret(cx) == 3
            })
            .unwrap()
    });
    assert!(
        fake.input.lock().unwrap().is_empty(),
        "old chat and mission member must receive nothing when typing in restored Feed composer"
    );

    // 4. Command palette opened over focused Feed composer suppresses number shortcuts and Esc returns to composer.
    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_search(window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "palette opens over Feed composer", |visual| {
        window
            .update(visual, |root, window, cx| {
                let palette = root.command_palette.read(cx);
                palette.is_open() && palette.input_focused_for_test(window, cx)
            })
            .unwrap()
    });
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-2"));
    wait_until(
        &mut visual,
        "palette suppresses Cmd+2 over Feed composer",
        |visual| {
            window
                .update(visual, |root, window, cx| {
                    let palette = root.command_palette.read(cx);
                    palette.is_open()
                        && palette.input_focused_for_test(window, cx)
                        && matches!(
                            root.remote_client.active_item(),
                            Some(RemoteItem::Mission(id)) if id == "remote-mission"
                        )
                })
                .unwrap()
        },
    );
    visual.simulate_keystrokes("escape");
    wait_until(
        &mut visual,
        "Esc returns focus to Feed composer",
        |visual| visual.update(|window, _| composer_focus.is_focused(window)),
    );
    visual.simulate_keystrokes("g");
    wait_until(
        &mut visual,
        "typing resumes at caret after palette Esc",
        |visual| {
            window
                .update(visual, |root, _, cx| {
                    let ws = root.remote_client.remote_mission_workspace().unwrap();
                    ws.read(cx).test_composer_text(cx) == "a!fgb"
                })
                .unwrap()
        },
    );

    // 5. Modal focus stays protected while open, and closing the modal returns to the composer.
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| ws.test_open_rename_modal(window, cx));
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(ws.read(cx).test_rename_modal_focused(window, cx));
            ws.update(cx, |ws, cx| ws.focus_active_mission_terminal(window, cx));
            assert!(ws.read(cx).test_rename_modal_focused(window, cx));
            ws.update(cx, |ws, cx| ws.test_close_rename_modal(window, cx));
        })
        .unwrap();
    wait_until(
        &mut visual,
        "closing modal returns to Feed composer",
        |visual| visual.update(|window, _| composer_focus.is_focused(window)),
    );

    // 6a. Running mission whose members are all stopped shows the Mission paused overlay when
    // resumeMission + archive are supported: return must stay neutral, not type under the overlay,
    // keep the saved draft intact, and exit immediately with a numbered shortcut.
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");
    let mut paused_data = data.clone();
    paused_data
        .sessions
        .get_mut("member")
        .unwrap()
        .status
        .status = runner_core::companion::Status::Stopped;
    fake.set_overview(paused_data);
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            root.open_mission("remote-mission".into(), window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "paused-overlay running mission falls back to neutral focus",
        |visual| {
            window
                .update(visual, |root, window, cx| {
                    root.remote_client
                        .remote_mission_workspace()
                        .is_some_and(|ws| {
                            !composer_focus.is_focused(window)
                                && ws
                                    .read(cx)
                                    .has_neutral_remote_focus(window.focused(cx).as_ref())
                        })
                })
                .unwrap()
        },
    );
    visual.simulate_keystrokes("z");
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(!composer_focus.is_focused(window));
            assert_eq!(ws.read(cx).test_composer_text(cx), "a!fgb");
        })
        .unwrap();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");

    // 6b. Archiving overlay also keeps focus restoration neutral and protects the draft underneath.
    fake.set_overview(data.clone());
    visual.run_until_parked();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    wait_until(
        &mut visual,
        "running mission returns neutral after paused overlay visit",
        |visual| {
            window
                .update(visual, |root, window, cx| {
                    root.remote_client
                        .remote_mission_workspace()
                        .is_some_and(|ws| {
                            ws.read(cx)
                                .has_neutral_remote_focus(window.focused(cx).as_ref())
                        })
                })
                .unwrap()
        },
    );
    window
        .update(&mut visual, |root, window, cx| {
            composer_focus.focus(window, cx);
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| {
                ws.set_archiving("remote-mission", true, cx);
                ws.focus_active_mission_terminal(window, cx);
            });
        })
        .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes("q");
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(!composer_focus.is_focused(window));
            assert!(ws
                .read(cx)
                .has_neutral_remote_focus(window.focused(cx).as_ref()));
            assert_eq!(ws.read(cx).test_composer_text(cx), "a!fgb");
            ws.update(cx, |ws, cx| ws.set_archiving("remote-mission", false, cx));
        })
        .unwrap();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");

    // 6c. Read-only stopped mission on return falls back to neutral workspace focus and exits.
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    wait_until(
        &mut visual,
        "returning to writable mission before stopped check",
        |visual| {
            window
                .update(visual, |root, _, _| {
                    root.remote_client.remote_mission_workspace().is_some()
                })
                .unwrap()
        },
    );
    window
        .update(&mut visual, |_, window, cx| {
            composer_focus.focus(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");
    let mut readonly_data = data.clone();
    readonly_data.missions[0].state = runner_core::companion::MissionState::Stopped;
    fake.set_overview(readonly_data);
    visual.run_until_parked();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    wait_until(
        &mut visual,
        "read-only mission falls back to neutral focus",
        |visual| {
            window
                .update(visual, |root, window, cx| {
                    root.remote_client
                        .remote_mission_workspace()
                        .is_some_and(|ws| {
                            !composer_focus.is_focused(window)
                                && ws
                                    .read(cx)
                                    .has_neutral_remote_focus(window.focused(cx).as_ref())
                        })
                })
                .unwrap()
        },
    );
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");

    // 7. Restore running state: leaving a read-only visit starts neutral, member tab routes to member,
    // and explicitly returning to Feed tab returns neutral.
    fake.set_overview(data);
    visual.run_until_parked();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    wait_until(
        &mut visual,
        "returning after read-only visit starts neutral",
        |visual| {
            window
                .update(visual, |root, window, cx| {
                    root.remote_client
                        .remote_mission_workspace()
                        .is_some_and(|ws| {
                            ws.read(cx)
                                .has_neutral_remote_focus(window.focused(cx).as_ref())
                        })
                })
                .unwrap()
        },
    );
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| ws.select_mission_session("member", window, cx));
        })
        .unwrap();
    wait_for_remote_window(
        &mut visual,
        window,
        "remote mission member focused",
        |root, window, _| {
            root.remote_client
                .remote_terminal_focus("member")
                .is_some_and(|focus| focus.is_focused(window))
        },
    );
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    wait_for_remote_window(
        &mut visual,
        window,
        "remote mission member refocused on Cmd+3",
        |root, window, _| {
            root.remote_client
                .remote_terminal_focus("member")
                .is_some_and(|focus| focus.is_focused(window))
        },
    );
    fake.input.lock().unwrap().clear();
    visual.simulate_keystrokes("m");
    wait_until(&mut visual, "member tab receives typing", |_| {
        fake.input.lock().unwrap().as_slice() == [("remote:host:member".into(), b"m".to_vec())]
    });
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| ws.test_select_mission_feed(window, cx));
        })
        .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-1"));
    wait_for_remote_focus(&mut visual, window, "s");
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-3"));
    wait_until(
        &mut visual,
        "explicit Feed tab visit returns neutral",
        |visual| {
            window
                .update(visual, |root, window, cx| {
                    root.remote_client
                        .remote_mission_workspace()
                        .is_some_and(|ws| {
                            ws.read(cx)
                                .has_neutral_remote_focus(window.focused(cx).as_ref())
                        })
                })
                .unwrap()
        },
    );
}

#[test]
fn switching_remote_tabs_keeps_hidden_chats_attached_until_they_close_stop_or_disconnect() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_overview(two_tab_overview());
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "remote-tab-switch");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let select = |cx: &mut TestAppContext, item: Item| {
        window
            .update(cx, |root, _, cx| root.select_remote_item(item, cx))
            .unwrap();
        cx.run_until_parked();
    };
    let mirror = |cx: &mut TestAppContext, id: &str| {
        window
            .read_with(cx, |root, _| {
                root.remote_client
                    .workspace()
                    .unwrap()
                    .terminals
                    .get(id)
                    .map(|pane| pane.attachment.terminal.clone())
            })
            .unwrap()
    };
    let attached = |fake: &Fake| {
        fake.attaches
            .lock()
            .unwrap()
            .iter()
            .map(|config| (config.session.clone(), config.take_control))
            .collect::<Vec<_>>()
    };
    // The host answers each size push with a Resized frame; until it does, a
    // drawn pane keeps pushing. Let the window's sidebar transition finish so
    // the measured size is final, then acknowledge it like the host would.
    let mut seq = 100;
    let mut settle = |cx: &mut TestAppContext| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        window.update(cx, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
        let attaches = fake.attaches.lock().unwrap().clone();
        let sizes = fake.sizes.lock().unwrap().clone();
        for (index, config) in attaches.iter().enumerate() {
            let address = config.address();
            let Some(&(_, cols, rows)) = sizes.iter().rev().find(|size| size.0 == address) else {
                continue;
            };
            seq += 1;
            fake.frame_senders.lock().unwrap()[index]
                .send(Ok(TerminalFrame::Resized {
                    seq,
                    cols,
                    rows,
                    cell_width: 0,
                    cell_height: 0,
                    controller: TerminalController::Desktop,
                }))
                .unwrap();
            let terminal = mirror(cx, &config.session).unwrap();
            for _ in 0..400 {
                if terminal.size() == (cols, rows) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(terminal.size(), (cols, rows));
        }
        cx.run_until_parked();
    };
    let a = mirror(&mut cx, "s").expect("the first tab attaches");
    settle(&mut cx);
    select(&mut cx, Item::Tab("tab-b".into()));
    let b = mirror(&mut cx, "b").expect("switching attaches the second tab");
    settle(&mut cx);
    assert_eq!(
        attached(&fake),
        vec![("s".to_owned(), true), ("b".to_owned(), true)]
    );
    let sizes = fake.sizes.lock().unwrap().len();

    for item in [
        Item::Tab("remote-tab".into()),
        Item::Tab("tab-b".into()),
        Item::Mission("remote-mission".into()),
        Item::Tab("remote-tab".into()),
    ] {
        select(&mut cx, item);
    }
    assert_eq!(attached(&fake).len(), 2, "switching back never re-attaches");
    assert!(fake.takes.lock().unwrap().is_empty());
    assert_eq!(
        fake.sizes.lock().unwrap().len(),
        sizes,
        "a hidden or re-shown pane sends no size"
    );
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 0);
    assert!(Arc::ptr_eq(&a, &mirror(&mut cx, "s").unwrap()));
    assert!(Arc::ptr_eq(&b, &mirror(&mut cx, "b").unwrap()));

    fake.set_overview(overview());
    cx.run_until_parked();
    assert!(
        mirror(&mut cx, "b").is_none(),
        "closing a tab detaches its chat"
    );
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 1);

    fake.set_overview(two_tab_overview());
    cx.run_until_parked();
    assert!(
        mirror(&mut cx, "b").is_none(),
        "an unvisited tab stays detached"
    );
    select(&mut cx, Item::Tab("tab-b".into()));
    assert!(mirror(&mut cx, "b").is_some());
    let mut stopped = two_tab_overview();
    stopped.sessions.get_mut("s").unwrap().status.status = Status::Stopped;
    fake.set_overview(stopped.clone());
    cx.run_until_parked();
    assert!(
        mirror(&mut cx, "s").is_none(),
        "a stopped hidden chat detaches"
    );
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 2);

    select(&mut cx, Item::Mission("remote-mission".into()));
    assert!(mirror(&mut cx, "b").is_some());
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"disconnected","error":"route closed"}),
    );
    cx.run_until_parked();
    assert!(
        mirror(&mut cx, "b").is_none(),
        "a dropped connection detaches hidden chats"
    );
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 3);
    assert_eq!(attached(&fake).len(), 3);
}

#[test]
fn hidden_remote_chats_recover_without_taking_control() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_overview(two_tab_overview());
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "remote-tab-recovery");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let select = |cx: &mut TestAppContext, item: Item| {
        window
            .update(cx, |root, _, cx| root.select_remote_item(item, cx))
            .unwrap();
        cx.run_until_parked();
    };
    let attached = |fake: &Fake| {
        fake.attaches
            .lock()
            .unwrap()
            .iter()
            .map(|config| (config.session.clone(), config.take_control))
            .collect::<Vec<_>>()
    };
    let has_mirror = |cx: &mut TestAppContext, id: &str| {
        window
            .read_with(cx, |root, _| {
                root.remote_client
                    .workspace()
                    .unwrap()
                    .terminals
                    .contains_key(id)
            })
            .unwrap()
    };
    select(&mut cx, Item::Tab("tab-b".into()));
    assert_eq!(
        attached(&fake),
        vec![("s".to_owned(), true), ("b".to_owned(), true)]
    );

    fake.emit("daemon/disconnected", serde_json::Value::Null);
    fake.emit("daemon/reconnected", serde_json::Value::Null);
    cx.run_until_parked();
    assert_eq!(attached(&fake)[2..], [("b".to_owned(), false)]);
    assert!(!has_mirror(&mut cx, "s"));
    select(&mut cx, Item::Mission("remote-mission".into()));
    select(&mut cx, Item::Tab("remote-tab".into()));
    assert_eq!(
        attached(&fake)[3..],
        [("s".to_owned(), false)],
        "a chat hidden during daemon recovery reattaches without taking control"
    );
    select(&mut cx, Item::Tab("tab-b".into()));
    assert_eq!(attached(&fake).len(), 4);

    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"disconnected","error":"route closed"}),
    );
    cx.run_until_parked();
    assert!(!has_mirror(&mut cx, "s"));
    assert!(has_mirror(&mut cx, "b"));
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected","error":""}),
    );
    cx.run_until_parked();
    select(&mut cx, Item::Mission("remote-mission".into()));
    select(&mut cx, Item::Tab("remote-tab".into()));
    assert_eq!(
        attached(&fake)[4..],
        [("s".to_owned(), false)],
        "a chat hidden during a route reconnect reattaches without taking control"
    );

    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"disconnected","error":"route closed"}),
    );
    cx.run_until_parked();
    assert!(!has_mirror(&mut cx, "b"));
    let mut stopped = two_tab_overview();
    stopped.sessions.get_mut("b").unwrap().status.status = Status::Stopped;
    fake.set_overview(stopped);
    cx.run_until_parked();
    fake.set_overview(two_tab_overview());
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected","error":""}),
    );
    cx.run_until_parked();
    select(&mut cx, Item::Tab("tab-b".into()));
    assert_eq!(
        attached(&fake)[5..],
        [("b".to_owned(), true)],
        "a chat that stopped and restarted opens fresh"
    );
}

#[test]
fn hidden_remote_tabs_keep_mirrors_across_transient_reconnect_but_teardown_on_daemon_loss_and_closure(
) {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_overview(two_tab_overview());
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "remote-tab-reconnecting");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let select = |cx: &mut TestAppContext, item: Item| {
        window
            .update(cx, |root, _, cx| root.select_remote_item(item, cx))
            .unwrap();
        cx.run_until_parked();
    };
    let mirror = |cx: &mut TestAppContext, id: &str| {
        window
            .read_with(cx, |root, _| {
                root.remote_client
                    .workspace()
                    .unwrap()
                    .terminals
                    .get(id)
                    .map(|pane| pane.attachment.terminal.clone())
            })
            .unwrap()
    };
    let attached = |fake: &Fake| {
        fake.attaches
            .lock()
            .unwrap()
            .iter()
            .map(|config| (config.session.clone(), config.take_control))
            .collect::<Vec<_>>()
    };

    let mirror_s = mirror(&mut cx, "s").expect("first tab attached");
    select(&mut cx, Item::Tab("tab-b".into()));
    let mirror_b = mirror(&mut cx, "b").expect("second tab attached");
    assert_eq!(
        attached(&fake),
        vec![("s".to_owned(), true), ("b".to_owned(), true)]
    );
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 0);

    // Recoverable disconnected states (reconnecting, paused, offline) keep both visible and
    // hidden attached mirrors intact so switching tabs keeps the last screen and reconnect resumes.
    for state in ["reconnecting", "paused", "offline"] {
        fake.emit(
            "remote/connection",
            serde_json::json!({"computer":"host","state":state,"error":"route closed"}),
        );
        cx.run_until_parked();
        assert!(
            Arc::ptr_eq(
                &mirror_s,
                &mirror(&mut cx, "s").expect("hidden mirror kept while disconnected")
            ),
            "hidden mirror lost in {state}"
        );
        assert!(
            Arc::ptr_eq(
                &mirror_b,
                &mirror(&mut cx, "b").expect("visible mirror kept while disconnected")
            ),
            "visible mirror lost in {state}"
        );
        assert_eq!(fake.cancels.load(Ordering::SeqCst), 0, "{state}");

        // Switching to the hidden tab while disconnected still shows its preserved mirror.
        select(&mut cx, Item::Tab("remote-tab".into()));
        assert!(
            Arc::ptr_eq(
                &mirror_s,
                &mirror(&mut cx, "s").expect("revisited hidden tab keeps same mirror disconnected")
            ),
            "revisited hidden mirror lost in {state}"
        );
        select(&mut cx, Item::Tab("tab-b".into()));

        fake.emit(
            "remote/connection",
            serde_json::json!({"computer":"host","state":"connected","error":""}),
        );
        cx.run_until_parked();
        assert!(
            Arc::ptr_eq(
                &mirror_s,
                &mirror(&mut cx, "s").expect("hidden mirror kept after reconnect")
            ),
            "hidden mirror lost after recovering from {state}"
        );
        assert!(
            Arc::ptr_eq(
                &mirror_b,
                &mirror(&mut cx, "b").expect("visible mirror kept after reconnect")
            ),
            "visible mirror lost after recovering from {state}"
        );
        assert_eq!(attached(&fake).len(), 2, "{state}");
        assert_eq!(fake.cancels.load(Ordering::SeqCst), 0, "{state}");
    }
    select(&mut cx, Item::Tab("remote-tab".into()));
    assert!(Arc::ptr_eq(
        &mirror_s,
        &mirror(&mut cx, "s").expect("revisited hidden tab keeps same mirror")
    ));
    assert_eq!(attached(&fake).len(), 2);
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 0);

    // Terminal closure while reconnecting still tears down the stopped hidden tab.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"reconnecting","error":"route closed"}),
    );
    cx.run_until_parked();
    let mut stopped_b = two_tab_overview();
    stopped_b.sessions.get_mut("b").unwrap().status.status = Status::Stopped;
    fake.set_overview(stopped_b);
    cx.run_until_parked();
    assert!(
        mirror(&mut cx, "b").is_none(),
        "stopped hidden terminal detaches during reconnecting"
    );
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 1);

    // Restore both tabs, then verify daemon loss still tears down all mirrors.
    fake.set_overview(two_tab_overview());
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected","error":""}),
    );
    cx.run_until_parked();
    select(&mut cx, Item::Tab("tab-b".into()));
    assert!(mirror(&mut cx, "b").is_some());
    select(&mut cx, Item::Tab("remote-tab".into()));
    assert!(mirror(&mut cx, "b").is_some());

    fake.emit("daemon/disconnected", serde_json::Value::Null);
    fake.emit("daemon/reconnected", serde_json::Value::Null);
    cx.run_until_parked();
    assert!(
        mirror(&mut cx, "b").is_none(),
        "daemon loss tears down hidden terminal"
    );
    let fresh_s = mirror(&mut cx, "s").expect("visible terminal reattaches after daemon recovery");
    assert!(!Arc::ptr_eq(&mirror_s, &fresh_s));
    assert_eq!(attached(&fake).last(), Some(&("s".to_owned(), false)));
}

#[test]
fn mission_members_use_the_shared_workspace_and_empty_shells_draw_no_drawer() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "mission");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    for count in [0, 1, 2, 3, 4, 7, 24] {
        let mut overview = overview();
        overview.missions[0].members = (0..count).map(|i| serde_json::from_value(serde_json::json!({"handle":format!("slot-{i}"),"session":format!("session-{i}"),"lead":i==0})).unwrap()).collect();
        fake.emit(
            "remote/overview",
            serde_json::json!({"computer":"host","overview":overview}),
        );
        window
            .update(&mut cx, |root, _, cx| {
                root.select_remote_item(workspace::Item::Mission("remote-mission".into()), cx)
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        assert!(visual.debug_bounds("MISSION_HEADER").is_some());
        assert!(visual.debug_bounds("MISSION_TABS").is_some());
        assert!(visual.debug_bounds("MISSION_RAIL").is_some());
        assert!(visual.debug_bounds("mission-terminal-drawer").is_none());
    }
}

#[test]
fn take_control_failure_is_visible_and_reselecting_current_computer_preserves_the_mirror() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            *fake.controller.lock().unwrap() = TerminalController::HostDesktop;
            let window = add_window(&mut cx, &store, temp.path(), "control");
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(computers()[1].clone(), false, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            let original = window
                .read_with(&cx, |root, _| {
                    root.remote_client.workspace().unwrap().terminals["s"]
                        .attachment
                        .terminal
                        .clone()
                })
                .unwrap();
            let attaches = fake.attaches.lock().unwrap().len();
            let follows = fake.follows.lock().unwrap().len();
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(computers()[1].clone(), false, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    assert!(Arc::ptr_eq(
                        &original,
                        &root.remote_client.workspace().unwrap().terminals["s"]
                            .attachment
                            .terminal
                    ))
                })
                .unwrap();
            assert_eq!(fake.attaches.lock().unwrap().len(), attaches);
            assert_eq!(fake.follows.lock().unwrap().len(), follows);
            fake.fail_take.store(true, Ordering::SeqCst);
            window
                .update(&mut cx, |root, _, cx| {
                    root.remote_client.take_remote_control("s", cx)
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());
            assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
            assert!(visual.debug_bounds("TOAST_ACTION").is_some());
            window
                .read_with(&visual, |root, _| {
                    assert!(root.remote_client.workspace().unwrap().terminals["s"].control_failed);
                    let toast = root.toasts.active().expect("control-failed toast");
                    assert_eq!(toast.tone, crate::toast::ToastTone::Error);
                    assert_eq!(
                        toast.message,
                        crate::i18n::text("client.take_control_failed")
                    );
                    assert_eq!(
                        toast.action,
                        Some(crate::toast::ToastAction::retry_remote_control(
                            "host".into(),
                            "s".into(),
                        ))
                    );
                })
                .unwrap();
            fake.fail_take.store(false, Ordering::SeqCst);
            window
                .update(&mut cx, |root, _, cx| {
                    root.remote_client.take_remote_control("s", cx)
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());
            assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
            window
                .read_with(&visual, |root, _| {
                    assert!(!root.remote_client.workspace().unwrap().terminals["s"].control_failed);
                })
                .unwrap();
            assert_eq!(fake.takes.lock().unwrap().len(), 2);
            fake.fail_take.store(true, Ordering::SeqCst);
            window
                .update(&mut cx, |root, _, cx| {
                    root.remote_client.take_remote_control("s", cx)
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());
            assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
            window
                .read_with(&visual, |root, _| {
                    assert!(root.remote_client.workspace().unwrap().terminals["s"].control_failed);
                })
                .unwrap();
            let attaches = fake.attaches.lock().unwrap().len();
            window
                .update(&mut cx, |root, _, cx| {
                    root.select_remote_item(workspace::Item::Mission("remote-mission".into()), cx)
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(
                visual.debug_bounds("GLOBAL_TOAST").is_none(),
                "hiding a tab behind a mission invalidates its global take-control Retry toast"
            );
            *fake.controller.lock().unwrap() = TerminalController::Desktop;
            window
                .update(&mut cx, |root, _, cx| {
                    root.select_remote_item(workspace::Item::Tab("remote-tab".into()), cx)
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());
            window
                .read_with(&visual, |root, _| {
                    assert!(
                        !root.remote_client.workspace().unwrap().terminals["s"].control_failed,
                        "invalidating the hidden tab's Retry toast clears control_failed"
                    );
                })
                .unwrap();
            assert!(
                visual.debug_bounds("CONTROL_BAR").is_some(),
                "switching back does not take control from the host desktop"
            );
            assert_eq!(fake.attaches.lock().unwrap().len(), attaches);
            window
                .read_with(&cx, |root, _| {
                    assert!(Arc::ptr_eq(
                        &original,
                        &root.remote_client.workspace().unwrap().terminals["s"]
                            .attachment
                            .terminal
                    ))
                })
                .unwrap();
            fake.emit("remote/connection", serde_json::json!({"computer":"host","state":"disconnected","error":"route closed"}));
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(computers()[1].clone(), false, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(fake.attaches.lock().unwrap().len(), attaches + 1);
            window
                .read_with(&cx, |root, _| {
                    let remote = root.remote_client.workspace().unwrap();
                    assert!(remote.connection == Connection::Connected);
                    assert!(!Arc::ptr_eq(
                        &original,
                        &remote.terminals["s"].attachment.terminal
                    ));
                })
                .unwrap();
        });
    }
}

#[test]
fn switching_computers_restores_each_hosts_saved_sidebar_view() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_overview(sidebar_overview());
    let other = Computer {
        id: "other".into(),
        name: "Mini".into(),
        relay_host_id: Some("43".into()),
        ..computers()[1].clone()
    };
    fake.computers.lock().unwrap().push(other.clone());
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    store.update(&mut cx, |store, _| {
        let settings = &mut store.settings;
        settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        settings
            .sidebar_collapsed_projects
            .insert("local-project".into());
        settings
            .sidebar_collapsed_active_groups
            .insert("agents".into());
        settings
            .sidebar_collapsed_link_groups
            .insert("local-tab".into());
        settings.sidebar_projects_open = false;
        settings.sidebar_chats_open = false;
    });
    cx.run_until_parked();
    let view = |settings: &AppSettings| {
        (
            settings.sidebar.current
                == crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::Active,
                ),
            settings.sidebar_collapsed_projects.clone(),
            settings.sidebar_collapsed_active_groups.clone(),
            settings.sidebar_projects_open,
            settings.sidebar_chats_open,
            settings.sidebar_collapsed_link_groups.clone(),
        )
    };
    let local = store.read_with(&cx, |store, _| view(&store.settings));
    let defaults = (
        false,
        Default::default(),
        Default::default(),
        true,
        true,
        Default::default(),
    );
    let window = add_window(&mut cx, &store, temp.path(), "remember-remote-sidebar");
    let visit = |cx: &mut TestAppContext, computer: Computer| {
        window
            .update(cx, |root, window, cx| {
                root.choose_computer(computer, false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
    };
    let sidebar = |cx: &TestAppContext| {
        window
            .read_with(cx, |root, _| {
                root.remote_client.workspace().unwrap().sidebar.clone()
            })
            .unwrap()
    };
    let remote_view = |cx: &TestAppContext| {
        sidebar(cx).read_with(cx, |sidebar, _| {
            view(sidebar.remote_settings.as_ref().unwrap())
        })
    };
    visit(&mut cx, computers()[1].clone());
    assert_eq!(remote_view(&cx), defaults);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let project = visual.debug_bounds("SIDEBAR_PROJECT:p").unwrap();
    visual.simulate_click(project.center(), Default::default());
    visual.run_until_parked();
    for selector in ["SIDEBAR_SECTION:PROJECTS", "SIDEBAR_SECTION:RECENTS"] {
        let section = visual.debug_bounds(selector).unwrap();
        visual.simulate_click(
            point(section.left() + px(24.), section.center().y),
            Default::default(),
        );
        visual.run_until_parked();
    }
    sidebar(&cx).update(&mut cx, |sidebar, cx| {
        sidebar
            .remote_settings
            .as_mut()
            .unwrap()
            .sidebar_collapsed_link_groups
            .insert("remote-tab".into());
        sidebar.cycle_sidebar_view(cx);
    });
    visual.run_until_parked();
    let group = visual.debug_bounds("ACTIVE_GROUP_TOGGLE sessions").unwrap();
    visual.simulate_click(group.center(), Default::default());
    visual.run_until_parked();
    let remembered = remote_view(&cx);
    assert!(remembered.0);
    assert!(!remembered.1.is_empty());
    assert!(remembered.2.contains("sessions"));
    assert!(!remembered.3 && !remembered.4);
    assert!(remembered.5.contains("remote-tab"));

    visit(&mut cx, computers()[0].clone());
    assert_eq!(
        store.read_with(&cx, |store, _| view(&store.settings)),
        local
    );
    let overrides = store.update(&mut cx, |store, _| {
        let mut shortcut = crate::keymap::entry("new-chat")
            .unwrap()
            .default
            .clone()
            .unwrap();
        shortcut.shift = !shortcut.shift;
        store
            .settings
            .keymap_overrides
            .insert("new-chat".into(), Some(shortcut));
        store.settings.keymap_overrides.clone()
    });
    visit(&mut cx, computers()[1].clone());
    assert_eq!(remote_view(&cx), remembered);
    sidebar(&cx).read_with(&cx, |sidebar, _| {
        assert_eq!(
            sidebar.remote_settings.as_ref().unwrap().keymap_overrides,
            overrides
        );
    });
    visit(&mut cx, other.clone());
    assert_eq!(remote_view(&cx), defaults);
    clients.update(&mut cx, |clients, cx| {
        clients
            .overviews
            .insert(other.id.clone(), sidebar_overview());
        cx.notify();
    });
    cx.run_until_parked();
    sidebar(&cx).update(&mut cx, |sidebar, cx| {
        sidebar.cycle_sidebar_view(cx);
    });
    let other_view = remote_view(&cx);
    let saved = store.read_with(&cx, |store, _| store.settings.remote_sidebars.clone());
    assert_eq!(
        saved["other"].current,
        crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Active)
    );
    assert_eq!(saved["host"].collapsed_projects, remembered.1);
    assert_eq!(saved["other"].collapsed_projects, other_view.1);
    assert_ne!(saved["host"], saved["other"]);
    visit(&mut cx, computers()[1].clone());
    assert_eq!(remote_view(&cx), remembered);
    visit(&mut cx, other);
    assert_eq!(remote_view(&cx), other_view);
    visit(&mut cx, computers()[1].clone());
    sidebar(&cx).update(&mut cx, |sidebar, cx| {
        sidebar.cycle_sidebar_view(cx);
    });
    visit(&mut cx, computers()[0].clone());
    visit(&mut cx, computers()[1].clone());
    let mut show_all = remembered.clone();
    show_all.0 = false;
    assert_eq!(remote_view(&cx), show_all);
    assert_eq!(
        store.read_with(&cx, |store, _| view(&store.settings)),
        local
    );

    let second = add_window(&mut cx, &store, temp.path(), "independent-remote-sidebar");
    second.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    second
        .read_with(&cx, |root, cx| {
            let sidebar = root.remote_client.workspace().unwrap().sidebar.read(cx);
            assert_eq!(view(sidebar.remote_settings.as_ref().unwrap()), show_all);
        })
        .unwrap();
    second
        .update(&mut cx, |root, _, cx| {
            root.remote_client
                .workspace()
                .unwrap()
                .sidebar
                .update(cx, |sidebar, cx| {
                    sidebar.cycle_sidebar_view(cx);
                });
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        remote_view(&cx),
        show_all,
        "open windows keep their working copy"
    );

    visit(&mut cx, computers()[0].clone());
    clients.update(&mut cx, |clients, _| {
        clients.overviews.remove("host");
    });
    visit(&mut cx, computers()[1].clone());
    assert_eq!(
        remote_view(&cx),
        remembered,
        "dropping an overview does not discard the saved view"
    );
}

#[test]
fn first_remote_overview_seeds_only_empty_projects_once() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for explicit_sidebar in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = sidebar_overview();
        for id in ["empty", "pinned-only", "mission-only"] {
            let mut project = data.projects[0].clone();
            project.id = id.into();
            project.name = id.into();
            data.projects.push(project);
        }
        let mut pinned = data.tabs[0].clone();
        pinned.id = "only-pinned-tab".into();
        pinned.project = Some("pinned-only".into());
        data.tabs.push(pinned);
        let mut mission = data.missions[0].clone();
        mission.id = "only-mission".into();
        mission.project = Some("mission-only".into());
        data.missions.push(mission.clone());
        mission.id = "only-pinned-mission".into();
        mission.project = Some("pinned-only".into());
        mission.pinned = true;
        data.missions.push(mission);
        if explicit_sidebar {
            data.sidebar = Some(workspace::sidebar_nodes(&data));
        }
        fake.set_overview(data.clone());
        cx.run_until_parked();
        assert!(store
            .read_with(&cx, |store, _| store.settings.clone())
            .remote_sidebars
            .is_empty());
        clients.update(&mut cx, |clients, _| {
            clients.overviews.remove("host");
        });
        let window = add_window(&mut cx, &store, temp.path(), "seed-remote-sidebar");
        window
            .update(&mut cx, |root, window, cx| {
                root.visit_computer(computers()[1].clone(), window, cx);
            })
            .unwrap();
        assert!(
            store
                .read_with(&cx, |store, _| store.settings.clone())
                .remote_sidebars
                .is_empty(),
            "seeding waits for the overview"
        );
        fake.set_overview(data.clone());
        cx.run_until_parked();
        let saved = store
            .read_with(&cx, |store, _| store.settings.clone())
            .remote_sidebars["host"]
            .clone();
        assert_eq!(
            saved.collapsed_projects,
            ["empty".into(), "pinned-only".into()].into()
        );
        assert!(saved.projects_open && saved.chats_open);
        assert_eq!(
            saved.current,
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Projects)
        );
        assert!(saved.collapsed_active_groups.is_empty() && saved.collapsed_link_groups.is_empty());

        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        let project = visual.debug_bounds("SIDEBAR_PROJECT:empty").unwrap();
        visual.simulate_click(project.center(), Default::default());
        visual.run_until_parked();
        let saved = store
            .read_with(&cx, |store, _| store.settings.clone())
            .remote_sidebars["host"]
            .clone();
        assert_eq!(saved.collapsed_projects, ["pinned-only".into()].into());
        let mut tab = data.tabs[1].clone();
        tab.id = "new-chat".into();
        tab.project = Some("pinned-only".into());
        data.tabs.push(tab);
        data.sidebar = None;
        fake.set_overview(data);
        visual.run_until_parked();
        assert_eq!(
            store
                .read_with(&cx, |store, _| store.settings.clone())
                .remote_sidebars["host"],
            saved
        );
        window
            .update(&mut cx, |root, window, cx| {
                root.choose_computer(computers()[0].clone(), false, window, cx);
                root.choose_computer(computers()[1].clone(), false, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .read_with(&cx, |root, cx| {
                let sidebar = root.remote_client.workspace().unwrap().sidebar.read(cx);
                assert_eq!(
                    crate::app_settings::RemoteSidebarSettings::from_settings(
                        sidebar.remote_settings.as_ref().unwrap()
                    ),
                    saved
                );
            })
            .unwrap();
    }
}

#[test]
fn remote_sidebar_waits_for_the_seed_before_persisting_initial_window_views() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for window_count in [1, 2] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        clients.update(&mut cx, |clients, _| {
            clients.overviews.remove("host");
        });
        let windows = (0..window_count)
            .map(|index| {
                let window = add_window(
                    &mut cx,
                    &store,
                    temp.path(),
                    &format!("pending-remote-sidebar-{index}"),
                );
                window
                    .update(&mut cx, |root, window, cx| {
                        root.visit_computer(computers()[1].clone(), window, cx);
                        if window_count == 1 {
                            root.remote_client.workspace().unwrap().sidebar.update(
                                cx,
                                |sidebar, cx| {
                                    let settings = sidebar.remote_settings.as_mut().unwrap();
                                    settings.sidebar_projects_open = false;
                                    settings.sidebar_chats_open = false;
                                    sidebar.cycle_sidebar_view(cx);
                                },
                            );
                        }
                    })
                    .unwrap();
                window
            })
            .collect::<Vec<_>>();
        assert!(store.read_with(&cx, |store, _| store.settings.remote_sidebars.is_empty()));
        let targets = windows
            .iter()
            .map(|window| {
                window
                    .read_with(&cx, |root, _| {
                        root.remote_client
                            .workspace()
                            .unwrap()
                            .front_page
                            .target
                            .clone()
                    })
                    .unwrap()
            })
            .collect::<Vec<_>>();
        clients.update(&mut cx, |clients, _| {
            clients.invalidate_capabilities("host")
        });
        for (window, target) in windows.iter().zip(targets) {
            window
                .update(&mut cx, |root, _, cx| root.sync_remote_state(cx))
                .unwrap();
            window
                .read_with(&cx, |root, cx| {
                    let remote = root.remote_client.workspace().unwrap();
                    assert_ne!(remote.front_page.target, target);
                    let settings = remote.sidebar.read(cx).remote_settings.as_ref().unwrap();
                    let expected =
                        crate::app_settings::SidebarSelection::View(if window_count == 1 {
                            crate::app_settings::PresetKind::Active
                        } else {
                            crate::app_settings::PresetKind::Projects
                        });
                    assert_eq!(settings.sidebar.current, expected);
                    assert_eq!(settings.sidebar_projects_open, window_count != 1);
                    assert_eq!(settings.sidebar_chats_open, window_count != 1);
                })
                .unwrap();
        }
        assert!(store.read_with(&cx, |store, _| store.settings.remote_sidebars.is_empty()));
        fake.set_overview(overview());
        cx.run_until_parked();
        let saved = store.read_with(&cx, |store, _| {
            store.settings.remote_sidebars["host"].clone()
        });
        assert_eq!(saved.collapsed_projects, ["p".into()].into());
        assert_eq!(
            saved.current,
            crate::app_settings::SidebarSelection::View(if window_count == 1 {
                crate::app_settings::PresetKind::Active
            } else {
                crate::app_settings::PresetKind::Projects
            })
        );
        assert_eq!(saved.projects_open, window_count != 1);
        assert_eq!(saved.chats_open, window_count != 1);
        for window in &windows {
            window
                .read_with(&cx, |root, cx| {
                    let sidebar = root.remote_client.workspace().unwrap().sidebar.read(cx);
                    assert_eq!(
                        crate::app_settings::RemoteSidebarSettings::from_settings(
                            sidebar.remote_settings.as_ref().unwrap()
                        ),
                        saved
                    );
                })
                .unwrap();
        }
        windows
            .last()
            .unwrap()
            .update(&mut cx, |root, _, cx| {
                root.remote_client
                    .workspace()
                    .unwrap()
                    .sidebar
                    .update(cx, |sidebar, cx| {
                        sidebar.cycle_sidebar_view(cx);
                    });
            })
            .unwrap();
        let changed = store.read_with(&cx, |store, _| {
            store.settings.remote_sidebars["host"].clone()
        });
        assert_eq!(changed.collapsed_projects, saved.collapsed_projects);
        assert_ne!(changed.current, saved.current);
    }
}

#[test]
fn remote_sidebar_view_survives_a_fresh_store_loading_the_settings_file() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "save-remote-sidebar");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    assert_eq!(
        store
            .read_with(&cx, |store, _| store.settings.clone())
            .remote_sidebars["host"]
            .collapsed_projects,
        ["p".into()].into()
    );
    window
        .update(&mut cx, |root, _, cx| {
            root.remote_client
                .workspace()
                .unwrap()
                .sidebar
                .update(cx, |sidebar, cx| {
                    let settings = sidebar.remote_settings.as_mut().unwrap();
                    settings.sidebar_collapsed_projects.clear();
                    settings
                        .sidebar_collapsed_active_groups
                        .insert("agents".into());
                    settings
                        .sidebar_collapsed_link_groups
                        .insert("remote-tab".into());
                    settings.sidebar_projects_open = false;
                    settings.sidebar_chats_open = false;
                    sidebar.cycle_sidebar_view(cx);
                });
        })
        .unwrap();
    cx.run_until_parked();
    let saved = store
        .read_with(&cx, |store, _| store.settings.clone())
        .remote_sidebars["host"]
        .clone();
    let path = temp.path().join("settings.json");
    let settings = AppSettings::load(&path).unwrap();
    assert_eq!(settings.remote_sidebars["host"], saved);
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let restarted = cx.new(|cx| AppStore::new(core, None, None, path, settings, None, cx));
    cx.run_until_parked();
    restarted.update(&mut cx, |store, _| {
        store.client = fake.client();
        store.remote_clients = clients;
        store.remote_status = Some(fake.status.lock().unwrap().clone());
    });
    let second = add_window(&mut cx, &restarted, temp.path(), "reload-remote-sidebar");
    second.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    second
        .read_with(&cx, |root, cx| {
            let sidebar = root.remote_client.workspace().unwrap().sidebar.read(cx);
            assert_eq!(
                crate::app_settings::RemoteSidebarSettings::from_settings(
                    sidebar.remote_settings.as_ref().unwrap()
                ),
                saved
            );
        })
        .unwrap();
    assert_eq!(
        restarted
            .read_with(&cx, |store, _| store.settings.clone())
            .remote_sidebars["host"],
        saved
    );
}

#[test]
fn switching_back_to_a_computer_restores_its_selection_and_split_focus() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let other = Computer {
        id: "other".into(),
        name: "Mini".into(),
        online: true,
        paired: true,
        fingerprint: "other-key".into(),
        ..Default::default()
    };
    fake.computers.lock().unwrap().push(other.clone());
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    let mut data = sidebar_overview();
    data.sessions
        .insert("s2".into(), data.sessions["s"].clone());
    data.tabs[1].panes = serde_json::from_value(serde_json::json!({
        "split":"row", "sizes":[0.5, 0.5], "a":{"session":"s"}, "b":{"session":"s2"}
    }))
    .unwrap();
    fake.set_overview(data.clone());
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "remember-remote-selection");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let visit = |cx: &mut TestAppContext, computer: Computer| {
        window
            .update(cx, |root, window, cx| {
                root.choose_computer(computer, false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
    };
    let active = |cx: &mut TestAppContext| {
        window
            .read_with(cx, |root, _| {
                let remote = root.remote_client.workspace().unwrap();
                match &remote.active {
                    Some(Item::Tab(id)) => (remote.computer.id.clone(), id.clone()),
                    _ => panic!("expected a remote tab"),
                }
            })
            .unwrap()
    };

    visit(&mut cx, computers()[1].clone());
    assert_eq!(active(&mut cx), ("host".into(), "remote-tab".into()));
    assert_eq!(visual.window_title().as_deref(), Some("Studio — Runner"));
    let focused = window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(Item::Tab("project-tab".into()), cx);
            let layout = root.front_page_layout_mut().unwrap();
            let second = layout.root.leaves()[1].id.clone();
            layout.focus_pane(&second);
            second
        })
        .unwrap();

    visit(&mut cx, other.clone());
    assert_eq!(active(&mut cx), ("other".into(), "remote-tab".into()));
    assert_eq!(visual.window_title().as_deref(), Some("Mini — Runner"));
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(Item::Tab("recent-tab".into()), cx)
        })
        .unwrap();

    visit(&mut cx, computers()[0].clone());
    assert_eq!(visual.window_title().as_deref(), Some("Runner"));
    assert!(window
        .read_with(&cx, |root, _| root.remote_client.is_local())
        .unwrap());
    visit(&mut cx, computers()[1].clone());
    assert_eq!(active(&mut cx), ("host".into(), "project-tab".into()));
    window
        .read_with(&cx, |root, _| {
            let layout = root.front_page_layout().unwrap();
            assert_eq!(layout.focused_pane_id, focused);
            assert_eq!(layout.session_ids(), ["s", "s2"]);
        })
        .unwrap();
    visit(&mut cx, other);
    assert_eq!(active(&mut cx), ("other".into(), "recent-tab".into()));

    data.tabs.retain(|tab| tab.id != "project-tab");
    fake.set_overview(data);
    cx.run_until_parked();
    visit(&mut cx, computers()[1].clone());
    assert_eq!(active(&mut cx), ("host".into(), "remote-tab".into()));
}

#[test]
fn column_split_divides_panes_horizontally_without_insetting_the_second_header() {
    use runner_core::companion::{Pane, SplitDirection};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let mut overview = overview();
    overview.tabs[0].panes = Pane::Split {
        split: SplitDirection::Column,
        sizes: [0.5, 0.5],
        a: Box::new(Pane::Leaf {
            session: Some("s".into()),
        }),
        b: Box::new(Pane::Leaf {
            session: Some("second".into()),
        }),
    };
    overview
        .sessions
        .insert("second".into(), overview.sessions["s"].clone());
    fake.set_overview(overview);
    let window = add_window(&mut cx, &store, temp.path(), "column");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let first = visual.debug_bounds("PANE_HEADER:s").unwrap();
    let second = visual.debug_bounds("PANE_HEADER:second").unwrap();
    assert_eq!(first.origin.x, second.origin.x);
    assert_eq!(first.size.width, second.size.width);
    assert!(second.origin.y > first.bottom());
}

#[test]
fn pairing_again_restores_existing_windows_follow_and_replaces_its_terminal() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for forget_here in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        let window = add_window(&mut cx, &store, temp.path(), "pair-again");
        window
            .update(&mut cx, |root, window, cx| {
                root.choose_computer(computers()[1].clone(), false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let original = window
            .read_with(&cx, |root, _| {
                root.remote_client.workspace().unwrap().terminals["s"]
                    .attachment
                    .terminal
                    .clone()
            })
            .unwrap();
        if forget_here {
            clients.read_with(&cx, |clients, _| {
                clients.send(Command::Forget("host".into()))
            });
        } else {
            fake.computers.lock().unwrap()[1].paired = false;
            fake.emit("remote/connection", serde_json::json!({"computer":"host","state":"disconnected","error":"Remote channel: unknownDevice."}));
        }
        cx.run_until_parked();
        assert_eq!(
            fake.follows.lock().unwrap().last(),
            Some(&("host".into(), false))
        );
        let follows_before = fake.follows.lock().unwrap().len();
        *fake.snapshot.lock().unwrap() = b"newly paired snapshot".to_vec();
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client.open_computer_link_pair(
                    computers()[1].clone(),
                    pairing::Purpose::Open { new_window: false },
                    window,
                    cx,
                );
                let field = root
                    .remote_client
                    .ui
                    .pair
                    .as_ref()
                    .unwrap()
                    .link_field()
                    .unwrap()
                    .clone();
                field.update(cx, |field, cx| field.set_text(SAMPLE_PAIR_LINK, cx));
                root.remote_client.submit_computer_link(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(fake.pairs.load(Ordering::SeqCst), 1);
        assert!(fake.follows.lock().unwrap()[follows_before..].contains(&("host".into(), true)));
        window
            .read_with(&cx, |root, _| {
                assert!(root.remote_client.ui.pair.is_none());
                let remote = root.remote_client.workspace().unwrap();
                assert!(remote.connection == Connection::Connected);
                assert!(!Arc::ptr_eq(
                    &original,
                    &remote.terminals["s"].attachment.terminal
                ));
            })
            .unwrap();
        let mut pushed = overview();
        pushed.tabs[0].name = "After pairing".into();
        fake.emit(
            "remote/overview",
            serde_json::json!({"computer":"host","overview":pushed}),
        );
        fake.emit("remote/session-status", serde_json::json!({"computer":"host","status":{"session":"s","status":"working","unread":false}}));
        cx.run_until_parked();
        clients.read_with(&cx, |clients, _| {
            assert_eq!(clients.overviews["host"].tabs[0].name, "After pairing");
            assert!(clients.overviews["host"].sessions["s"].status.status == Status::Working);
        });
    }
}

pub(crate) fn enable_front_page(fake: &Fake) {
    *fake.features.lock().unwrap() = [
        "catalog",
        "folders",
        "startChat",
        "startShell",
        "stop",
        "resume",
        "fork",
        "close",
        "rename",
        "archive",
        "layout",
        "pin",
        "move",
        "reorderPinned",
        "createProject",
        "deleteProject",
        "stopMission",
        "resumeMission",
        "linkMission",
        "unlinkMission",
    ]
    .map(str::to_owned)
    .to_vec();
}
pub(crate) fn action_trace(fake: &Fake, kind: &str) -> Vec<serde_json::Value> {
    fake.action_requests
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, request)| request["type"] == kind)
        .map(|(_, request)| request.clone())
        .collect()
}

pub(crate) fn action_sequence(fake: &Fake) -> Vec<serde_json::Value> {
    fake.action_requests
        .lock()
        .unwrap()
        .iter()
        .map(|(_, request)| request.clone())
        .collect()
}

#[test]
fn remote_layout_waits_for_topology_push_and_serializes_each_tab() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "layout-push");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let draft = window
        .update(&mut cx, |root, _, cx| {
            let mut draft = root.front_page_layout().unwrap().clone();
            let pane = draft.focused_pane_id.clone();
            draft.split(&pane, SplitOrientation::Column).unwrap();
            root.remote_layout(draft.clone(), false, cx);
            draft
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            assert_eq!(root.front_page_layout().unwrap().root.leaves().len(), 1);
            root.remote_layout(draft.clone(), false, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(action_trace(&fake, "layout").len(), 1);
    let mut pushed = overview();
    pushed.sessions.get_mut("s").unwrap().title = "Title only".into();
    fake.set_overview(pushed.clone());
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert_eq!(
                root.remote_client.workspace().unwrap().layout_hints.len(),
                1
            )
        })
        .unwrap();
    pushed.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":null}})).unwrap();
    fake.set_overview(pushed.clone());
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let layout = root.front_page_layout().unwrap();
            assert_eq!(layout.root.leaves()[1].id, draft.root.leaves()[1].id);
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .layout_hints
                .is_empty());
        })
        .unwrap();
    let attaches = fake.attaches.lock().unwrap().len();
    fake.set_overview(pushed);
    cx.run_until_parked();
    assert_eq!(fake.attaches.lock().unwrap().len(), attaches);
    window
        .update(&mut cx, |root, _, cx| {
            let mut next = root.front_page_layout().unwrap().clone();
            let pane = next.root.leaves()[0].id.clone();
            next.split(&pane, SplitOrientation::Row).unwrap();
            root.remote_layout(next, false, cx);
            let clients = root.app_store.read(cx).remote_clients.clone();
            clients.update(cx, |clients, cx| {
                clients.apply_event(ClientEvent {
                    name: "remote/overview".into(),
                    payload: serde_json::json!({"computer":"host","overview":overview()}),
                });
                cx.notify();
            });
            root.sync_remote_state(cx);
            assert_eq!(root.front_page_layout().unwrap().root.leaves().len(), 1);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert_eq!(root.front_page_layout().unwrap().root.leaves().len(), 1);
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .layout_hints
                .is_empty());
        })
        .unwrap();
    assert_eq!(action_trace(&fake, "layout").len(), 2);
    window
        .update(&mut cx, |root, window, cx| {
            root.close_remote_front_page(window, cx)
        })
        .unwrap();
}

#[test]
fn capability_bootstrap_cannot_replace_pushed_state_when_another_window_opens() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let stale = overview();
    let mut newest = stale.clone();
    newest.tabs[0].name = "Latest".into();
    newest.sessions.get_mut("s").unwrap().status.status = Status::Working;
    fake.set_overview(newest.clone());
    cx.run_until_parked();
    fake.action_results.lock().unwrap().insert(
        "overview".into(),
        [Ok(serde_json::to_value(stale).unwrap())].into(),
    );
    for name in ["bootstrap-one", "bootstrap-two"] {
        let window = add_window(&mut cx, &store, temp.path(), name);
        window
            .update(&mut cx, |root, window, cx| {
                root.choose_computer(computers()[1].clone(), false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
    }
    clients.read_with(&cx, |clients, _| {
        assert_eq!(clients.overviews["host"].tabs[0].name, "Latest");
        assert!(clients.overviews["host"].sessions["s"].status.status == Status::Working);
    });
    assert_eq!(action_trace(&fake, "overview").len(), 1);
}

#[test]
fn picker_follows_only_online_paired_computers_and_releases_on_lock_offline_and_off() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut directory = fake.computers.lock().unwrap();
        for (id, online, paired) in [
            ("offline", false, true),
            ("unpaired", true, false),
            ("other", true, true),
        ] {
            directory.push(Computer {
                id: id.into(),
                online,
                paired,
                ..Default::default()
            });
        }
    }
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    let follows = fake.follows.lock().unwrap().clone();
    assert!(follows.contains(&("other".into(), true)));
    assert!(!follows
        .iter()
        .any(|(id, _)| id == "offline" || id == "unpaired"));
    fake.emit("remote/connection", serde_json::json!({"computer":"other", "state":"disconnected", "error":"Remote channel: pinLocked."}));
    cx.run_until_parked();
    assert!(fake
        .follows
        .lock()
        .unwrap()
        .contains(&("other".into(), false)));
    fake.computers.lock().unwrap()[1].online = false;
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    assert!(fake
        .follows
        .lock()
        .unwrap()
        .contains(&("host".into(), false)));
    fake.computers.lock().unwrap()[1].online = true;
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "attention-release");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        fake.follows
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, follow)| id == "host" && *follow)
            .count(),
        2
    );
    window
        .read_with(&cx, |root, cx| {
            assert!(root.front_page_client(cx).supports(&["stop"]))
        })
        .unwrap();
    fake.computers.lock().unwrap()[1].paired = false;
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();
    assert_eq!(
        fake.follows.lock().unwrap().last(),
        Some(&("host".into(), false))
    );
    window
        .read_with(&cx, |root, cx| {
            assert!(!root.front_page_client(cx).supports(&["stop"]));
            assert!(root.remote_client.workspace().unwrap().connection == Connection::Revoked);
        })
        .unwrap();
    fake.emit(
        "remote/status",
        serde_json::to_value(RemoteStatus::default()).unwrap(),
    );
    cx.run_until_parked();
    window
        .update(&mut cx, |root, window, cx| {
            root.return_to_this_computer(window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        fake.follows.lock().unwrap().last(),
        Some(&("host".into(), false))
    );
}

#[test]
fn placed_starts_ignore_intermediate_tabs_and_activate_only_the_destination() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for placement in ["chat", "split-shell", "drawer"] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut initial = overview();
        initial.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":null}})).unwrap();
        fake.set_overview(initial.clone());
        cx.run_until_parked();
        let window = add_window(&mut cx, &store, temp.path(), placement);
        window
            .update(&mut cx, |root, window, cx| {
                root.choose_computer(computers()[1].clone(), false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let pane = window
            .read_with(&cx, |root, _| {
                root.front_page_layout().unwrap().root.leaves()[1]
                    .id
                    .clone()
            })
            .unwrap();
        if placement == "chat" {
            window
                .update(&mut cx, |root, window, cx| {
                    root.open_pane_chat_modal(&pane, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    root.test_start_launcher(window, cx)
                })
                .unwrap();
        } else {
            window
                .update(&mut cx, |root, _, cx| {
                    let draft = root.front_page_layout().unwrap().clone();
                    root.remote_start_shell(
                        draft,
                        (placement == "split-shell").then(|| pane.clone()),
                        (81, 25),
                        cx,
                    );
                })
                .unwrap();
        }
        let mut intermediate = initial.clone();
        let mut standalone = initial.tabs[0].clone();
        standalone.id = "temporary-start-tab".into();
        standalone.panes =
            serde_json::from_value(serde_json::json!({"session":"started-session"})).unwrap();
        standalone.shells.clear();
        intermediate.tabs.push(standalone);
        let mut session = intermediate.sessions["s"].clone();
        session.kind = if placement == "chat" {
            runner_core::companion::SessionKind::Chat
        } else {
            runner_core::companion::SessionKind::Shell
        };
        intermediate
            .sessions
            .insert("started-session".into(), session);
        window
            .update(&mut cx, |root, _, cx| {
                let clients = root.app_store.read(cx).remote_clients.clone();
                clients.update(cx, |clients, cx| {
                    clients.apply_event(ClientEvent {
                        name: "remote/overview".into(),
                        payload: serde_json::json!({"computer":"host","overview":intermediate}),
                    });
                    cx.notify();
                });
                root.sync_remote_state(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .read_with(&cx, |root, _| {
                let remote = root.remote_client.workspace().unwrap();
                assert_eq!(
                    remote.activate_session.as_deref(),
                    Some("started-session"),
                    "{placement}"
                );
                assert!(matches!(&remote.active, Some(Item::Tab(id)) if id == "remote-tab"));
                assert_eq!(
                    root.front_page_layout().unwrap().root.leaves()[1].session_id,
                    None
                );
            })
            .unwrap();
        intermediate.tabs.pop();
        if placement == "drawer" {
            intermediate.tabs[0].shells.push("started-session".into());
        } else {
            intermediate.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":"started-session"}})).unwrap();
        }
        fake.set_overview(intermediate);
        cx.run_until_parked();
        window
            .read_with(&cx, |root, _| {
                let remote = root.remote_client.workspace().unwrap();
                assert!(remote.activate_session.is_none(), "{placement}");
                assert!(matches!(&remote.active, Some(Item::Tab(id)) if id == "remote-tab"));
                let layout = root.front_page_layout().unwrap();
                if placement == "drawer" {
                    assert!(layout.drawer_open());
                    assert_eq!(layout.active_drawer_shell(), Some("started-session"));
                } else {
                    assert_eq!(layout.focused_pane_id, pane);
                    assert_eq!(layout.focused_session_id(), Some("started-session"));
                }
            })
            .unwrap();
        // Selection of an independently removed tab is reconciled too.
        window
            .update(&mut cx, |root, _, cx| {
                root.remote_client.workspace_mut().unwrap().active =
                    Some(Item::Tab("removed-tab".into()));
                root.sync_remote_state(cx);
                assert_eq!(root.front_page_layout().unwrap().id, "remote-tab");
            })
            .unwrap();
    }
}

#[test]
fn a_newer_host_topology_supersedes_a_chat_fill_result_and_allows_the_next_edit() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let mut initial = overview();
    initial.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":null}})).unwrap();
    fake.set_overview(initial);
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "superseded-chat");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, window, cx| {
            let pane = root.front_page_layout().unwrap().root.leaves()[1]
                .id
                .clone();
            root.open_pane_chat_modal(&pane, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, window, cx| {
            root.test_start_launcher(window, cx)
        })
        .unwrap();
    window
        .update(&mut cx, |root, _, cx| {
            let clients = root.app_store.read(cx).remote_clients.clone();
            clients.update(cx, |clients, cx| {
                clients.apply_event(ClientEvent {
                    name: "remote/overview".into(),
                    payload: serde_json::json!({"computer":"host","overview":overview()}),
                });
                cx.notify();
            });
            root.sync_remote_state(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(action_trace(&fake, "startChat").len(), 1);
    assert_eq!(action_trace(&fake, "layout").len(), 1);
    window
        .update(&mut cx, |root, _, cx| {
            let remote = root.remote_client.workspace().unwrap();
            assert!(remote.layout_hints.is_empty());
            assert!(remote.activate_session.is_none());
            assert_eq!(root.front_page_layout().unwrap().root.leaves().len(), 1);
            let mut next = root.front_page_layout().unwrap().clone();
            let pane = next.focused_pane_id.clone();
            next.split(&pane, SplitOrientation::Row).unwrap();
            root.remote_layout(next, false, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(action_trace(&fake, "layout").len(), 2);
}

#[test]
fn remote_resume_and_pane_shortcuts_use_the_remote_layout_with_local_start_saved() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for saved_start in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = overview();
        let mut second = data.sessions["s"].clone();
        second.status.status = Status::Stopped;
        data.sessions.get_mut("s").unwrap().status.status = Status::Stopped;
        data.sessions.insert("remote-second".into(), second);
        data.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":"remote-second"}})).unwrap();
        fake.set_overview(data);
        cx.run_until_parked();
        let window = add_window(&mut cx, &store, temp.path(), "resume-and-cycle");
        window
        .update(&mut cx, |root, window, cx| {
            let mut local = PaneLayout::single(None, &["local-only-session".into()]);
            local.split("p1", SplitOrientation::Row).unwrap();
            if let runner_app::pane_layout::PaneNode::Split(split) = &mut local.root {
                if let runner_app::pane_layout::PaneNode::Leaf(a) = split.a.as_mut() { a.id = "local-a".into(); }
                if let runner_app::pane_layout::PaneNode::Leaf(b) = split.b.as_mut() { b.id = "local-b".into(); }
            }
            local.focused_pane_id = "local-a".into();
            let row = serde_json::from_value(serde_json::json!({"id":"local-tab","parent_id":null,"position":0,"type":"tab","name":"Local tab","ref_id":null,"layout":local.serialize().unwrap(),"pinned_position":null,"last_completed_at":null,"last_viewed_at":null,"created_at":"2026-10-23T00:00:00Z"})).unwrap();
            root.tabs = TabSet::from_rows(&[row]);
            root.route = if saved_start {
                AppRoute::Chat
            } else {
                AppRoute::RoleDetail("role".into())
            };
            if saved_start { root.tabs.clear_active(); }
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
        cx.run_until_parked();
        let local_calls = fake.local_call_count();
        window
            .update(&mut cx, |root, window, cx| {
                root.focus_next_chat_pane(&FocusNextPane, window, cx);
                assert_eq!(
                    root.front_page_layout().unwrap().focused_session_id(),
                    Some("remote-second")
                );
                root.resume_focused_session(&ResumeFocusedSession, window, cx);
                root.focus_previous_chat_pane(&FocusPreviousPane, window, cx);
                assert_eq!(
                    root.front_page_layout().unwrap().focused_session_id(),
                    Some("s")
                );
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(action_trace(&fake, "resume")[0]["session"], "remote-second");
        window
            .update(&mut cx, |root, window, cx| {
                root.resume_chats(vec!["s".into(), "remote-second".into()], window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let resumes = action_trace(&fake, "resume");
        assert_eq!(resumes.len(), 3);
        assert!(resumes
            .iter()
            .all(|r| r["session"] == "s" || r["session"] == "remote-second"));
        assert_eq!(fake.local_call_count(), local_calls);
        window
            .read_with(&cx, |root, _| {
                assert_eq!(
                    root.route,
                    if saved_start {
                        AppRoute::Chat
                    } else {
                        AppRoute::RoleDetail("role".into())
                    }
                );
                assert_eq!(root.tabs.active().is_none(), saved_start);
                assert!(root.tabs.tabs()[0].contains_session("local-only-session"));
                assert_eq!(root.tabs.tabs()[0].root.leaves().len(), 2);
            })
            .unwrap();
    }
}

#[test]
fn remote_split_shortcuts_use_target_focus_with_no_or_disjoint_local_tabs() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for saved_start in [true, false] {
        for (shortcut, direction) in [("cmd-d", "row"), ("shift-cmd-d", "column")] {
            for capable in [true, false] {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                cx.update(|cx| {
                    crate::keymap::install_bindings(
                        cx,
                        &crate::keymap::KeymapOverrides::new(),
                        crate::keymap::TerminalCtrlKeys::RunnerFirst,
                        false,
                    )
                });
                let (store, fake, _) = fixture(&mut cx, temp.path());
                enable_front_page(&fake);
                if !capable {
                    fake.set_features(&["overview"]);
                }
                let window = add_window(&mut cx, &store, temp.path(), "split-shortcuts");
                window.update(&mut cx, |root, window, cx| {
                    let mut local = PaneLayout::single(None, &["local-only-session".into()]);
                    if let runner_app::pane_layout::PaneNode::Leaf(leaf) = &mut local.root {
                        leaf.id = "local-only-pane".into();
                    }
                    local.focused_pane_id = "local-only-pane".into();
                    let row = serde_json::from_value(serde_json::json!({"id":"local-tab","parent_id":null,"position":0,"type":"tab","name":"Local tab","ref_id":null,"layout":local.serialize().unwrap(),"pinned_position":null,"last_completed_at":null,"last_viewed_at":null,"created_at":"2026-10-23T00:00:00Z"})).unwrap();
                    root.tabs = TabSet::from_rows(&[row]);
                    root.route = if saved_start {
                AppRoute::Chat
            } else {
                AppRoute::RoleDetail("role".into())
            };
                    if saved_start { root.tabs.clear_active(); }
                    choose_host(root, window, cx);
                }).unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                window
                    .update(&mut visual, |root, window, cx| {
                        window.activate_window();
                        root.remote_client.focus_remote_terminal("s", window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                let local_calls = fake.local_call_count();
                visual.simulate_keystrokes(&crate::keymap::platform_default(shortcut));
                visual.run_until_parked();
                let layouts = action_trace(&fake, "layout");
                assert_eq!(
                    layouts.len(),
                    usize::from(capable),
                    "{shortcut} saved_start={saved_start}"
                );
                if capable {
                    assert_eq!(layouts[0]["target"]["id"], "remote-tab");
                    assert_eq!(layouts[0]["panes"]["split"], direction);
                    window
                        .read_with(&visual, |root, _| {
                            assert_eq!(root.front_page_layout().unwrap().root.leaves().len(), 1)
                        })
                        .unwrap();
                    let mut pushed = overview();
                    pushed.tabs[0].panes =
                        serde_json::from_value(layouts[0]["panes"].clone()).unwrap();
                    fake.set_overview(pushed);
                    visual.run_until_parked();
                    window
                        .read_with(&visual, |root, _| {
                            assert_eq!(root.front_page_layout().unwrap().root.leaves().len(), 2)
                        })
                        .unwrap();
                }
                assert_eq!(fake.local_call_count(), local_calls);
                window
                    .read_with(&visual, |root, _| {
                        assert_eq!(root.tabs.active().is_none(), saved_start);
                        assert_eq!(root.tabs.tabs()[0].root.leaves().len(), 1);
                        assert_eq!(root.tabs.tabs()[0].focused_pane_id, "local-only-pane");
                        assert_eq!(
                            root.route,
                            if saved_start {
                                AppRoute::Chat
                            } else {
                                AppRoute::RoleDetail("role".into())
                            }
                        );
                    })
                    .unwrap();
            }
        }
    }
}

#[test]
fn remote_shell_split_and_empty_fill_inherit_the_owning_host_cwd() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for cwd in [r"D:\work\shell-folder", r"\\nas\share\shell-folder"] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = overview();
        data.sessions.get_mut("s").unwrap().kind = runner_core::companion::SessionKind::Shell;
        data.sessions.get_mut("s").unwrap().cwd = Some(cwd.into());
        fake.set_overview(data);
        cx.run_until_parked();
        let window = add_window(&mut cx, &store, temp.path(), "shell-cwd");
        window
            .update(&mut cx, |root, window, cx| {
                root.choose_computer(computers()[1].clone(), false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, window, cx| {
                let layout = root.front_page_layout().unwrap();
                let pane = layout.focused_pane_id.clone();
                root.remote_client
                    .workspace_mut()
                    .unwrap()
                    .pane_bounds
                    .insert(PaneKey::new("remote-tab", &pane), size(px(1000.), px(600.)));
                root.split_pane(&pane, SplitOrientation::Column, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(action_trace(&fake, "startShell")[0]["cwd"], cwd);
        let mut data = overview();
        data.sessions.get_mut("s").unwrap().kind = runner_core::companion::SessionKind::Shell;
        data.sessions.get_mut("s").unwrap().cwd = Some(cwd.into());
        data.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":null}})).unwrap();
        fake.set_overview(data);
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, cx| {
                let mut draft = root.front_page_layout().unwrap().clone();
                let empty = draft.root.leaves()[1].id.clone();
                draft.focus_pane(&empty);
                root.remote_start_shell(draft, Some(empty), (80, 24), cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(action_trace(&fake, "startShell")[1]["cwd"], cwd);
    }
}

#[test]
fn last_member_removal_relies_on_host_tab_deletion_and_empty_tabs_archive_explicitly() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for case in ["chat", "shell", "archive-all", "batch", "empty-tab"] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        fake.model_session_removal.store(true, Ordering::SeqCst);
        let mut data = overview();
        if case == "shell" {
            data.sessions.get_mut("s").unwrap().kind = runner_core::companion::SessionKind::Shell;
        }
        if case == "archive-all" || case == "batch" {
            let mut shell = data.sessions["s"].clone();
            shell.kind = runner_core::companion::SessionKind::Shell;
            data.sessions.insert("drawer-shell".into(), shell);
            data.tabs[0].shells.push("drawer-shell".into());
        }
        if case == "batch" {
            for id in ["batch-remove", "keep"] {
                data.sessions.insert(id.into(), data.sessions["s"].clone());
            }
            let mut tab = data.tabs[0].clone();
            tab.id = "surviving-tab".into();
            tab.shells.clear();
            tab.panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"batch-remove"},"b":{"session":"keep"}})).unwrap();
            data.tabs.push(tab);
        }
        if case == "empty-tab" {
            data.tabs[0].panes = runner_core::companion::Pane::Leaf { session: None };
            data.sessions.clear();
        }
        fake.set_overview(data);
        cx.run_until_parked();
        let window = add_window(&mut cx, &store, temp.path(), case);
        window
            .update(&mut cx, |root, window, cx| {
                root.choose_computer(computers()[1].clone(), false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, window, cx| match case {
                "chat" | "shell" => {
                    let pane = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.remote_close_session("s", Some(&pane), false, cx);
                }
                "archive-all" => {
                    root.remote_archive_sessions(vec!["s".into(), "drawer-shell".into()], cx)
                }
                "batch" => root.remote_archive_sessions(
                    vec!["s".into(), "drawer-shell".into(), "batch-remove".into()],
                    cx,
                ),
                "empty-tab" => root.close_remote_front_page(window, cx),
                _ => unreachable!(),
            })
            .unwrap();
        cx.run_until_parked();
        let tab_archives = action_trace(&fake, "archive")
            .into_iter()
            .filter(|request| request["target"]["kind"] == "tab")
            .count();
        assert_eq!(tab_archives, usize::from(case == "empty-tab"), "{case}");
        assert_eq!(
            action_trace(&fake, "layout").len(),
            usize::from(case == "batch"),
            "{case}"
        );
        window
            .read_with(&cx, |root, _| {
                let remote = root.remote_client.workspace().unwrap();
                assert!(
                    root.toasts.active().is_none(),
                    "{case}: {:?}",
                    root.toasts.active().map(|toast| &toast.message)
                );
                assert!(remote.actions_pending.is_empty());
                assert!(
                    remote.layouts.contains_key("remote-tab"),
                    "a result changed visible state"
                );
            })
            .unwrap();
        let pushed = fake.overview.lock().unwrap().clone();
        assert!(pushed.tabs.iter().all(|tab| tab.id != "remote-tab"));
        fake.set_overview(pushed);
        cx.run_until_parked();
        window
            .read_with(&cx, |root, _| {
                let remote = root.remote_client.workspace().unwrap();
                assert!(!remote.layouts.contains_key("remote-tab"));
                assert!(root.toasts.active().is_none());
                assert!(remote.layout_hints.is_empty());
                if case == "batch" {
                    assert_eq!(remote.layouts["surviving-tab"].all_session_ids(), ["keep"]);
                }
            })
            .unwrap();
    }
}

#[test]
fn navigating_before_results_or_confirming_pushes_cancels_remote_activation() {
    use crate::surfaces::front_page::actions::SessionAction;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for operation in [
        "chat-fill",
        "split-shell",
        "drawer",
        "resume",
        "fork",
        "new-tab",
    ] {
        for before_result in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_front_page(&fake);
            let mut data = overview();
            data.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":null}})).unwrap();
            if operation == "resume" {
                data.sessions.get_mut("s").unwrap().status.status = Status::Stopped;
            }
            data.sessions
                .insert("b-session".into(), data.sessions["s"].clone());
            let mut tab_b = data.tabs[0].clone();
            tab_b.id = "tab-b".into();
            tab_b.panes = runner_core::companion::Pane::Leaf {
                session: Some("b-session".into()),
            };
            data.tabs.push(tab_b);
            fake.set_overview(data.clone());
            cx.run_until_parked();
            let window = add_window(&mut cx, &store, temp.path(), operation);
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(computers()[1].clone(), false, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            if operation == "chat-fill" {
                window
                    .update(&mut cx, |root, window, cx| {
                        let pane = root.front_page_layout().unwrap().root.leaves()[1]
                            .id
                            .clone();
                        root.open_pane_chat_modal(&pane, window, cx);
                    })
                    .unwrap();
                cx.run_until_parked();
            }
            window
                .update(&mut cx, |root, window, cx| match operation {
                    "chat-fill" => root.test_start_launcher(window, cx),
                    "split-shell" | "drawer" => {
                        let draft = root.front_page_layout().unwrap().clone();
                        let pane =
                            (operation == "split-shell").then(|| draft.root.leaves()[1].id.clone());
                        root.remote_start_shell(draft, pane, (80, 24), cx);
                    }
                    "resume" => {
                        root.remote_session_action("s", SessionAction::Resume, (80, 24), cx)
                    }
                    "fork" => root.remote_session_action("s", SessionAction::Fork, (80, 24), cx),
                    "new-tab" => {
                        let mut draft = PaneLayout::single(None, &[]);
                        draft.id = "created-tab".into();
                        root.remote_layout(draft, true, cx);
                    }
                    _ => unreachable!(),
                })
                .unwrap();
            if !before_result {
                cx.run_until_parked();
            }
            let destination = if before_result {
                Item::Tab("tab-b".into())
            } else {
                Item::Mission("remote-mission".into())
            };
            window
                .update(&mut cx, |root, _, cx| {
                    if before_result {
                        assert!(
                            !root
                                .remote_client
                                .workspace()
                                .unwrap()
                                .actions_pending
                                .is_empty(),
                            "{operation}"
                        );
                    }
                    root.select_remote_item(destination.clone(), cx);
                })
                .unwrap();
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    let remote = root.remote_client.workspace().unwrap();
                    assert!(
                        remote.active == Some(destination.clone()),
                        "{operation}, before_result={before_result}"
                    );
                    assert!(remote.activate_session.is_none());
                    assert!(remote.activate_placement.is_none());
                    assert!(remote.activate_tab.is_none());
                    assert!(remote.actions_pending.is_empty());
                    assert!(root.toasts.active().is_none());
                    assert!(remote.shell_placement.lock().unwrap().is_none());
                })
                .unwrap();
            match operation {
                "chat-fill" | "split-shell" => data.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":"started-session"}})).unwrap(),
                "drawer" => data.tabs[0].shells.push("started-session".into()),
                "resume" => data.sessions.get_mut("s").unwrap().status.status = Status::Working,
                "fork" | "new-tab" => {
                    let mut tab = data.tabs[0].clone();
                    tab.id = if operation == "fork" { "fork-tab" } else { "created-tab" }.into();
                    tab.panes = runner_core::companion::Pane::Leaf { session: (operation == "fork").then(|| "started-session".into()) };
                    data.tabs.push(tab);
                }
                _ => unreachable!(),
            }
            let mut started = data.sessions["s"].clone();
            if operation == "split-shell" || operation == "drawer" {
                started.kind = runner_core::companion::SessionKind::Shell;
            }
            data.sessions.insert("started-session".into(), started);
            fake.set_overview(data);
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    let remote = root.remote_client.workspace().unwrap();
                    assert!(
                        remote.active == Some(destination.clone()),
                        "{operation}, before_result={before_result}"
                    );
                    assert!(!remote.layouts["remote-tab"].drawer_open());
                    assert!(remote.actions_pending.is_empty());
                    assert!(remote.layout_hints.is_empty());
                })
                .unwrap();
        }
    }
}

#[test]
fn late_shell_placement_failure_settles_without_showing_errors_or_retrying_in_another_tab() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let mut data = overview();
    let mut tab = data.tabs[0].clone();
    tab.id = "tab-b".into();
    data.tabs.push(tab);
    fake.set_overview(data);
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "late-shell-error");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    fake.queue_result("layout", Err(ClientError::msg("placement failed")));
    window
        .update(&mut cx, |root, _, cx| {
            let draft = root.front_page_layout().unwrap().clone();
            root.remote_start_shell(draft, None, (80, 24), cx);
            root.select_remote_item(Item::Tab("tab-b".into()), cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            let remote = root.remote_client.workspace().unwrap();
            assert!(remote.actions_pending.is_empty());
            assert!(root.toasts.active().is_none());
            assert!(remote.shell_placement.lock().unwrap().is_none());
            let draft = root.front_page_layout().unwrap().clone();
            root.remote_start_shell(draft, None, (80, 24), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(action_trace(&fake, "startShell").len(), 2);
    assert_eq!(
        action_trace(&fake, "layout").last().unwrap()["target"]["id"],
        "tab-b"
    );
}

pub(crate) fn enable_missions(fake: &Fake) {
    enable_front_page(fake);
    fake.features.lock().unwrap().extend(
        [
            "feed",
            "follow",
            "unfollow",
            "answer",
            "post",
            "restart",
            "startMission",
            "addMissionRole",
            "removeMissionRole",
        ]
        .map(str::to_owned),
    );
}

pub(crate) fn enable_mission_attachments(fake: &Fake) {
    enable_missions(fake);
    fake.features.lock().unwrap().extend(
        [
            runner_core::companion::UPLOAD_FEATURE,
            runner_core::companion::POST_ATTACHMENTS_FEATURE,
        ]
        .map(str::to_owned),
    );
}

pub(crate) fn enable_worktree_picker_only(fake: &Fake) {
    enable_front_page(fake);
    fake.features
        .lock()
        .unwrap()
        .extend(["worktreeCheckout", "worktreeList"].map(str::to_owned));
}

pub(crate) fn enable_worktrees(fake: &Fake) {
    enable_missions(fake);
    fake.features.lock().unwrap().extend(
        [
            "role",
            "worktreeCheckout",
            "worktreeList",
            "worktreeBranches",
            "worktreeCheck",
            "worktreeStart",
            "worktreeArchivePreview",
            "worktreeRemove",
            "worktreeRestore",
        ]
        .map(str::to_owned),
    );
}

pub(crate) fn library_catalog(count: usize) -> serde_json::Value {
    serde_json::json!({
        "roles": (0..count).map(|i| serde_json::json!({
            "id":format!("host-role-{i}"), "name":format!("Host role {i}"), "handle":format!("host-coder-{i}"),
            "runtime":"codex", "model":"host-model", "effort":"high", "speed":null
        })).collect::<Vec<_>>(),
        "runtimes":[{"name":"codex","label":"Host Codex","available":true,"nativeFork":true,"defaultModel":null,"defaultEffort":null,"models":[],"efforts":[],"speeds":["standard","fast"]}],
        "accounts":[],"activeAccount":"",
        "crews": if count == 0 { vec![] } else { vec![serde_json::json!({"id":"host-crew","name":"Host duo","slots":(0..count.min(2)).map(|i| serde_json::json!({"handle":format!("worker-{i}"),"role":format!("host-role-{i}"),"lead":i==0})).collect::<Vec<_>>()})] },
        "projects":[],"recentFolders":[]
    })
}

#[test]
fn remote_libraries_show_host_rows_without_management_or_local_requests() {
    use crate::app_settings::SidebarSelection;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "remote-libraries");
    window
        .update(&mut cx, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let original_route = window.read_with(&cx, |root, _| root.route.clone()).unwrap();
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    fake.local_requests.lock().unwrap().clear();
    fake.action_requests.lock().unwrap().clear();
    fake.queue_result("catalog", Ok(library_catalog(2)));
    let switcher = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher.center(), Default::default());
    visual.run_until_parked();
    let role_entry = visual.debug_bounds("SIDEBAR_SWITCHER_TEAM:roles").unwrap();
    visual.simulate_click(role_entry.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_TEAM_REMOTE_STRIP").is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-0")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-1")
        .is_some());
    for selector in [
        "SIDEBAR_TEAM_ADD",
        "SIDEBAR_TEAM_EMPTY_NEW",
        "SIDEBAR_TEAM_EMPTY_IMPORT",
    ] {
        assert!(visual.debug_bounds(selector).is_none(), "{selector}");
    }
    let row = visual.debug_bounds("SIDEBAR_ROLE_ROW:host-role-0").unwrap();
    visual.simulate_click(row.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_ROLE_DETAIL").is_some());
    window
        .read_with(&visual, |root, _| {
            assert!(root.start_chat_modal.is_none());
            assert_eq!(root.route, original_route);
            assert!(
                root.remote_client.workspace().unwrap().active
                    == Some(Item::RoleDetail("host-role-0".into()))
            );
        })
        .unwrap();
    fake.queue_result("catalog", Ok(library_catalog(2)));
    let switcher = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher.center(), Default::default());
    visual.run_until_parked();
    let crew_entry = visual.debug_bounds("SIDEBAR_SWITCHER_TEAM:crews").unwrap();
    visual.simulate_click(crew_entry.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_TEAM_REMOTE_STRIP").is_some());
    assert!(visual.debug_bounds("SIDEBAR_CREW_ROW:host-crew").is_some());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_ADD").is_none());
    let row = visual.debug_bounds("SIDEBAR_CREW_ROW:host-crew").unwrap();
    visual.simulate_click(row.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_CREW_DETAIL").is_some());
    window
        .read_with(&visual, |root, _| {
            assert!(!root.launcher_page_visible());
            assert_eq!(root.route, original_route);
            assert!(
                root.remote_client.workspace().unwrap().active
                    == Some(Item::CrewDetail("host-crew".into()))
            );
        })
        .unwrap();
    assert!(fake.local_requests.lock().unwrap().is_empty());
    assert!(fake
        .action_requests
        .lock()
        .unwrap()
        .iter()
        .all(|(computer, request)| computer == "host" && request["type"] == "catalog"));
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(computers()[0].clone(), false, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_local());
            assert_eq!(root.route, original_route);
        })
        .unwrap();
    assert!(visual.debug_bounds("SIDEBAR_TEAM_REMOTE_STRIP").is_none());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_ADD").is_some());
}

#[test]
fn remote_libraries_require_catalog_and_gate_launch_actions_separately() {
    use crate::app_settings::SidebarSelection;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for catalog in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        fake.set_features(if catalog { &["catalog"] } else { &[] });
        let window = add_window(&mut cx, &store, temp.path(), "library-capabilities");
        window
            .update(&mut cx, |root, window, cx| {
                root.choose_computer(computers()[1].clone(), false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        let switcher = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
        visual.simulate_click(switcher.center(), Default::default());
        visual.run_until_parked();
        assert_eq!(
            visual.debug_bounds("SIDEBAR_SWITCHER_TEAM:roles").is_some(),
            catalog
        );
        assert_eq!(
            visual.debug_bounds("SIDEBAR_SWITCHER_TEAM:crews").is_some(),
            catalog
        );
        assert!(visual.debug_bounds("SIDEBAR_NEW_TAB").is_none());
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        fake.queue_result("catalog", Ok(library_catalog(2)));
        window
            .update(&mut visual, |root, window, cx| {
                root.select_sidebar_view(SidebarSelection::Roles, window, cx);
                root.open_remote_role_detail("host-role-0".into(), window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(
            visual
                .debug_bounds("SIDEBAR_ROLE_ROW:host-role-0")
                .is_some(),
            catalog
        );
        assert_eq!(visual.debug_bounds("REMOTE_ROLE_DETAIL").is_some(), catalog);
        assert!(visual.debug_bounds("REMOTE_ROLE_CHAT").is_none());
        fake.queue_result("catalog", Ok(library_catalog(2)));
        window
            .update(&mut visual, |root, window, cx| {
                root.select_sidebar_view(SidebarSelection::Crews, window, cx);
                root.open_remote_crew_detail("host-crew".into(), window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(visual.debug_bounds("REMOTE_CREW_DETAIL").is_some(), catalog);
        assert!(visual.debug_bounds("REMOTE_CREW_START").is_none());
        assert!(action_trace(&fake, "startChat").is_empty());
        assert!(action_trace(&fake, "startMission").is_empty());
    }
}

#[test]
fn remote_libraries_render_on_the_work_card_not_the_island_area() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "library-card");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    crate::theme_snapshot::assert_fill_color(&mut visual, "APP_CONTENT_COLUMN", None);
    fake.queue_result("catalog", Ok(library_catalog(2)));
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_role_detail("host-role-0".into(), window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_ROLE_DETAIL").is_some());
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "APP_CONTENT_COLUMN",
        Some(crate::theme::bg()),
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_crew_detail("host-crew".into(), window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_CREW_DETAIL").is_some());
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "APP_CONTENT_COLUMN",
        Some(crate::theme::bg()),
    );
}

#[test]
fn remote_libraries_filter_page_and_refresh_errors_without_local_preferences() {
    use crate::app_settings::SidebarSelection;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "library-search");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let sizes = store.read_with(&cx, |store, _| {
        (
            store.settings.roles_page_size,
            store.settings.crews_page_size,
        )
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    // Keep the viewport short so 10 remote rows overflow past LOAD_MORE_THRESHOLD and exercise
    // multi-page pagination honestly rather than auto-loading everything at scrolled_y == 0.
    visual.simulate_resize(size(px(1440.), px(340.)));
    fake.queue_result("catalog", Err(ClientError::msg("host catalog unavailable")));
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_TEAM_ERROR").is_some());
    fake.queue_result("catalog", Ok(library_catalog(25)));
    let retry = visual.debug_bounds("SIDEBAR_TEAM_RETRY").unwrap();
    visual.simulate_click(retry.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_TEAM_ERROR").is_none());
    assert!(
        window
            .read_with(&visual, |root, _| {
                f32::from(root.role_page_surfaces().scroll.max_offset().y)
            })
            .unwrap()
            > 120.
    );
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-0")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-10")
        .is_none());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_some());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE_IDLE").is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_TEAM_LOAD_MORE_LOADING")
        .is_none());
    window
        .update(&mut visual, |root, _, cx| root.load_more_roles(cx))
        .unwrap();
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-0")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-10")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-20")
        .is_none());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_some());
    window
        .update(&mut visual, |root, _, cx| root.load_more_roles(cx))
        .unwrap();
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-20")
        .is_some());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());
    let reads = action_trace(&fake, "catalog").len();
    window
        .update(&mut visual, |root, _, cx| {
            root.set_role_query("host-coder-24".into(), cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-24")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-20")
        .is_none());
    assert_eq!(action_trace(&fake, "catalog").len(), reads);
    assert_eq!(
        store.read_with(&visual, |store, _| (
            store.settings.roles_page_size,
            store.settings.crews_page_size
        )),
        sizes
    );
    fake.queue_result("catalog", Ok(library_catalog(2)));
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Crews, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, cx| {
            root.set_crew_query("host-coder-1".into(), cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_CREW_ROW:host-crew").is_some());
    fake.queue_result("catalog", Ok(library_catalog(0)));
    window
        .update(&mut visual, |root, _, cx| {
            root.set_crew_query(String::new(), cx);
            root.remote_client.refresh_remote_library(cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_CREW_ROW:host-crew").is_none());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_EMPTY").is_some());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_EMPTY_NEW").is_none());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_ADD").is_none());
}

#[test]
fn remote_team_sidebar_auto_loads_in_tall_viewport_and_stays_paged_when_overflowing() {
    use crate::app_settings::{PresetKind, SidebarSelection};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "remote-team-autoload");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();

    let catalog = |roles: usize, crews: usize| {
        serde_json::json!({
            "roles": (0..roles).map(|i| serde_json::json!({
                "id": format!("host-role-{i}"),
                "name": format!("Host role {i}"),
                "handle": format!("host-coder-{i}"),
                "runtime": "codex",
                "model": "host-model",
                "effort": "high",
                "speed": null
            })).collect::<Vec<_>>(),
            "runtimes": [{"name":"codex","label":"Host Codex","available":true,"nativeFork":true,"defaultModel":null,"defaultEffort":null,"models":[],"efforts":[],"speeds":["standard","fast"]}],
            "accounts": [],
            "activeAccount": "",
            "crews": (0..crews).map(|i| serde_json::json!({
                "id": format!("host-crew-{i}"),
                "name": format!("Host crew {i}"),
                "slots": [{"handle":"coder","role":"host-role-0","lead":true}]
            })).collect::<Vec<_>>(),
            "projects": [],
            "recentFolders": []
        })
    };

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    // Tall viewport: both remote Roles (23) and remote Crews (14) auto-load completely.
    visual.simulate_resize(size(px(1440.), px(1500.)));
    fake.queue_result("catalog", Ok(catalog(23, 14)));
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        window
            .read_with(&visual, |root, _| root
                .role_page_surfaces()
                .list
                .items
                .len())
            .unwrap(),
        23
    );
    assert!(visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());

    // Switching away and back revalidates and auto-loads all remote roles again.
    fake.queue_result("catalog", Ok(catalog(23, 14)));
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        window
            .read_with(&visual, |root, _| root
                .role_page_surfaces()
                .list
                .items
                .len())
            .unwrap(),
        23
    );

    // Remote Crews in a tall viewport also auto-load completely.
    fake.queue_result("catalog", Ok(catalog(23, 14)));
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Crews, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        window
            .read_with(&visual, |root, _| root
                .crew_page_surfaces()
                .list
                .items
                .len())
            .unwrap(),
        14
    );
    assert!(visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());

    // Short viewport: remote Roles stay paged at 10 until scrolled into threshold, and a burst of
    // two scroll events before the next layout advances at most one page rather than draining all.
    visual.simulate_resize(size(px(1440.), px(340.)));
    fake.queue_result("catalog", Ok(catalog(23, 14)));
    window
        .update(&mut visual, |root, window, cx| {
            root.role_page_surfaces()
                .scroll
                .set_offset(gpui::point(px(0.), px(0.)));
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        window
            .read_with(&visual, |root, _| root
                .role_page_surfaces()
                .list
                .items
                .len())
            .unwrap(),
        runner_app::ui::list::DEFAULT_PAGE_SIZE
    );
    let max_y = window
        .read_with(&visual, |root, _| {
            f32::from(root.role_page_surfaces().scroll.max_offset().y)
        })
        .unwrap();
    assert!(max_y > 120.);
    let root_entity = window.update(&mut visual, |_, _, cx| cx.entity()).unwrap();
    let scroll_bounds = visual.debug_bounds("SIDEBAR_TEAM_SCROLL").unwrap();
    // Dispatch both scroll events inside one update before GPUI flushes redraws/layout:
    // the first event appends page 2 synchronously while max_offset is still page 1's; the
    // second small event arrives against that stale max_offset and must not append page 3
    // before layout re-measures page 2.
    visual.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                position: scroll_bounds.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-max_y))),
                ..Default::default()
            }),
            cx,
        );
        let root = root_entity.read(cx);
        assert_eq!(
            root.role_page_surfaces().list.items.len(),
            runner_app::ui::list::DEFAULT_PAGE_SIZE * 2,
            "first scroll event must append page 2 synchronously"
        );
        assert_eq!(
            f32::from(root.role_page_surfaces().scroll.max_offset().y),
            max_y,
            "max_offset must still reflect page 1 before the next layout"
        );
        window.dispatch_event(
            gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                position: scroll_bounds.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-10.))),
                ..Default::default()
            }),
            cx,
        );
        assert_eq!(
            root_entity.read(cx).role_page_surfaces().list.items.len(),
            runner_app::ui::list::DEFAULT_PAGE_SIZE * 2,
            "second scroll event before re-measure must not append page 3 against stale max_offset"
        );
    });
    visual.run_until_parked();
    assert_eq!(
        window
            .read_with(&visual, |root, _| root
                .role_page_surfaces()
                .list
                .items
                .len())
            .unwrap(),
        runner_app::ui::list::DEFAULT_PAGE_SIZE * 2,
        "settling after page 2 re-measures must stay on page 2 while page 3 still overflows past threshold"
    );
    assert!(
        window
            .read_with(&visual, |root, _| {
                f32::from(root.role_page_surfaces().scroll.max_offset().y)
            })
            .unwrap()
            > max_y + 120.
    );
}

#[test]
fn remote_team_view_revalidates_on_reentry_and_empty_refresh_on_same_connection() {
    use crate::app_settings::{PresetKind, SidebarSelection};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "remote-empty-refresh");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    // 1. Host initially returns an empty catalog -> empty card shows Refresh and no +.
    fake.queue_result("catalog", Ok(library_catalog(0)));
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_TEAM_EMPTY").is_some());
    assert!(visual.debug_bounds("SIDEBAR_TEAM_ADD").is_none());
    let refresh = visual
        .debug_bounds("SIDEBAR_TEAM_RETRY")
        .expect("empty remote team list must expose a refresh action");

    // 2. Host adds roles on the same connection -> clicking Refresh loads them.
    fake.queue_result("catalog", Ok(library_catalog(2)));
    visual.simulate_click(refresh.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_TEAM_EMPTY").is_none());
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_ROW:host-role-0")
        .is_some());

    // 3. Leaving and re-entering Roles on the same connection revalidates and picks up new roles.
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    fake.queue_result("catalog", Ok(library_catalog(3)));
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds("SIDEBAR_ROLE_ROW:host-role-2")
            .is_some(),
        "re-entering remote Roles on the same connection must revalidate the host catalog"
    );
}

#[test]
fn remote_role_library_chat_starts_the_clicked_host_role_directly() {
    use crate::app_settings::SidebarSelection;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "library-role-launch");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    fake.queue_result("catalog", Ok(library_catalog(2)));
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    let row = visual.debug_bounds("SIDEBAR_ROLE_ROW:host-role-1").unwrap();
    visual.simulate_click(row.center(), Default::default());
    visual.run_until_parked();
    fake.queue_result("catalog", Ok(library_catalog(2)));
    let chat = visual.debug_bounds("REMOTE_ROLE_CHAT").unwrap();
    visual.simulate_click(chat.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("START_CHAT_FORM").is_none());
    let starts = action_trace(&fake, "startChat");
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["role"], "host-role-1");
    for field in ["runtime", "cwd", "model", "effort", "speed", "project"] {
        assert!(starts[0][field].is_null(), "{field}");
    }
    assert_eq!(action_trace(&fake, "catalog").len(), 2);
}

#[test]
fn remote_library_catalog_replies_cannot_override_a_refresh_or_local_return() {
    use crate::app_settings::SidebarSelection;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for return_local in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "library-race");
        window
            .update(&mut cx, |root, window, cx| {
                root.choose_computer(computers()[1].clone(), false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        let reads = action_trace(&fake, "catalog").len();
        fake.queue_result("catalog", Ok(library_catalog(2)));
        window
            .update(&mut visual, |root, window, cx| {
                root.select_sidebar_view(SidebarSelection::Roles, window, cx)
            })
            .unwrap();
        for _ in 0..1000 {
            if action_trace(&fake, "catalog").len() > reads {
                break;
            }
            assert!(visual.background_executor.tick());
        }
        assert_eq!(action_trace(&fake, "catalog").len(), reads + 1);
        window
            .read_with(&visual, |root, _| {
                assert!(root
                    .remote_client
                    .workspace()
                    .unwrap()
                    .library_catalog
                    .is_none())
            })
            .unwrap();
        if return_local {
            window
                .update(&mut visual, |root, window, cx| {
                    root.choose_computer(computers()[0].clone(), false, window, cx)
                })
                .unwrap();
        } else {
            fake.queue_result("catalog", Ok(library_catalog(3)));
            window
                .update(&mut visual, |root, _, cx| {
                    root.remote_client.refresh_remote_library(cx)
                })
                .unwrap();
        }
        visual.run_until_parked();
        if return_local {
            window
                .read_with(&visual, |root, _| assert!(root.remote_client.is_local()))
                .unwrap();
            assert!(visual
                .debug_bounds("SIDEBAR_ROLE_ROW:host-role-0")
                .is_none());
        } else {
            assert!(visual
                .debug_bounds("SIDEBAR_ROLE_ROW:host-role-2")
                .is_some());
            window
                .read_with(&visual, |root, _| {
                    assert_eq!(
                        root.remote_client
                            .workspace()
                            .unwrap()
                            .library_catalog
                            .as_ref()
                            .unwrap()
                            .roles
                            .len(),
                        3
                    )
                })
                .unwrap();
        }
    }
}

#[test]
fn remote_role_library_does_not_replace_a_removed_role_with_another() {
    use crate::app_settings::SidebarSelection;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "missing-library-role");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    fake.queue_result("catalog", Ok(library_catalog(2)));
    window
        .update(&mut cx, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
            root.open_remote_role_detail("host-role-1".into(), window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    fake.queue_result(
        "startChat",
        Err(runner_core::protocol::ClientError::msg("Role unavailable")),
    );
    let chat = visual.debug_bounds("REMOTE_ROLE_CHAT").unwrap();
    visual.simulate_click(chat.center(), Default::default());
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.start_chat_modal.is_none());
        })
        .unwrap();
    assert_eq!(action_trace(&fake, "startChat")[0]["role"], "host-role-1");
}

#[test]
fn remote_library_catalog_replies_are_scoped_to_host_and_connection_generation() {
    use crate::app_settings::SidebarSelection;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for change_host in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "library-target-race");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let old = window
            .read_with(&cx, |root, _| {
                root.remote_client
                    .workspace()
                    .unwrap()
                    .front_page
                    .target
                    .clone()
            })
            .unwrap();
        let reads = action_trace(&fake, "catalog").len();
        fake.queue_result("catalog", Ok(library_catalog(2)));
        window
            .update(&mut cx, |root, window, cx| {
                root.select_sidebar_view(SidebarSelection::Roles, window, cx)
            })
            .unwrap();
        for _ in 0..1000 {
            if action_trace(&fake, "catalog").len() > reads {
                break;
            }
            assert!(cx.background_executor.tick());
        }
        assert_eq!(action_trace(&fake, "catalog").len(), reads + 1);
        if change_host {
            let mut other = computers()[1].clone();
            other.id = "other-host".into();
            other.name = "Other host".into();
            other.fingerprint = "other-host-key".into();
            other.relay_host_id = Some("43".into());
            fake.computers.lock().unwrap().push(other.clone());
            window
                .update(&mut cx, |root, window, cx| {
                    root.choose_computer(other, false, window, cx)
                })
                .unwrap();
        } else {
            clients.update(&mut cx, |clients, _| {
                clients.invalidate_capabilities("host")
            });
            window
                .update(&mut cx, |root, _, cx| root.sync_remote_state(cx))
                .unwrap();
        }
        for _ in 0..4 {
            fake.queue_result("catalog", Ok(library_catalog(3)));
        }
        cx.run_until_parked();
        if change_host {
            window
                .update(&mut cx, |root, window, cx| {
                    root.select_sidebar_view(SidebarSelection::Roles, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
        }
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        assert!(visual
            .debug_bounds("SIDEBAR_ROLE_ROW:host-role-2")
            .is_some());
        window
            .read_with(&visual, |root, _| {
                let remote = root.remote_client.workspace().unwrap();
                assert_ne!(remote.front_page.target, old);
                assert_eq!(remote.library_catalog.as_ref().unwrap().roles.len(), 3);
                assert_eq!(
                    remote.computer.id,
                    if change_host { "other-host" } else { "host" }
                );
            })
            .unwrap();
    }
}

#[test]
fn remote_libraries_fit_narrow_zoomed_windows_in_both_languages() {
    use crate::app_settings::SidebarSelection;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_front_page(&fake);
            let window = add_window(&mut cx, &store, temp.path(), "library-geometry");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            for crews in [false, true] {
                fake.queue_result("catalog", Ok(library_catalog(2)));
                window
                    .update(&mut visual, |root, window, cx| {
                        if crews {
                            root.select_sidebar_view(SidebarSelection::Crews, window, cx);
                            root.open_remote_crew_detail("host-crew".into(), window, cx);
                        } else {
                            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
                            root.open_remote_role_detail("host-role-0".into(), window, cx);
                        }
                    })
                    .unwrap();
                visual.run_until_parked();
                for zoom in [1., 1.3] {
                    for width in [640., 1100.] {
                        visual.simulate_resize(gpui::size(px(width), px(900.)));
                        window
                            .update(&mut visual, |root, window, cx| {
                                root.set_zoom(zoom, window, cx)
                            })
                            .unwrap();
                        visual.run_until_parked();
                        for selector in [
                            "SIDEBAR_TEAM_REMOTE_STRIP",
                            "SIDEBAR_TEAM_FILTER",
                            "SIDEBAR_TEAM_SCROLL",
                            "REMOTE_LIBRARY_REFRESH",
                            if crews {
                                "REMOTE_CREW_DETAIL"
                            } else {
                                "REMOTE_ROLE_DETAIL"
                            },
                        ] {
                            let bounds = visual.debug_bounds(selector).unwrap();
                            assert!(
                                bounds.left() >= px(0.) && bounds.right() <= px(width + 1.),
                                "{locale:?} {crews} {width} {zoom}: {selector} {bounds:?}"
                            );
                        }
                        assert!(visual.debug_bounds("SIDEBAR_TEAM_ADD").is_none());
                    }
                }
            }
        });
    }
}

#[test]
fn remote_terminals_follow_the_viewer_cursor_and_selection_settings() {
    use crate::app_settings::TerminalCursorStyle;
    use runner_terminal::CursorShape;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _, _) = fixture(&mut cx, temp.path());
    let set_cursor = |cx: &mut TestAppContext, style| {
        store.update(cx, |store, cx| {
            store.update_settings(
                |settings| {
                    settings.terminal_cursor_style = style;
                    true
                },
                false,
                cx,
            )
        });
        cx.run_until_parked();
    };
    set_cursor(&mut cx, TerminalCursorStyle::Bar);
    let window = add_window(&mut cx, &store, temp.path(), "remote-cursor");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let terminal = |cx: &TestAppContext| {
        window
            .read_with(cx, |root, _| {
                let terminal = &root
                    .remote_client
                    .workspace()?
                    .terminals
                    .get("s")?
                    .attachment
                    .terminal;
                Some((
                    terminal.cursor_style().shape,
                    terminal.test_semantic_escape_chars(),
                ))
            })
            .unwrap()
    };
    wait_app(&mut cx, "initial remote cursor style Beam", |cx| {
        terminal(cx).is_some_and(|(shape, _)| shape == CursorShape::Beam)
    });
    assert_eq!(
        terminal(&cx),
        Some((
            CursorShape::Beam,
            runner_terminal::terminal::XTERM_WORD_SEPARATORS.to_owned()
        ))
    );
    set_cursor(&mut cx, TerminalCursorStyle::Underline);
    wait_app(&mut cx, "updated remote cursor style Underline", |cx| {
        terminal(cx).is_some_and(|(shape, _)| shape == CursorShape::Underline)
    });
}

#[test]
fn remote_terminals_draw_with_the_host_palette_and_fall_back_to_the_viewer() {
    use runner_terminal::palette::{CATPPUCCIN_MOCHA, RUNNER};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "remote-palette");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let drawn = |cx: &TestAppContext| {
        VisualTestContext::from_window(window.into(), cx).run_until_parked();
        window
            .read_with(cx, |root, cx| {
                (
                    root.remote_client.workspace().unwrap().terminals["s"]
                        .attachment
                        .terminal
                        .palette(),
                    root.terminal_style(cx).palette,
                )
            })
            .unwrap()
    };
    let viewer = store.read_with(&cx, |store, _| {
        crate::app_settings::terminal_palette(&store.settings, crate::theme::active_variant())
    });
    assert!(![CATPPUCCIN_MOCHA, RUNNER].contains(&viewer));
    assert_eq!(drawn(&cx), (viewer, viewer));
    for host in [CATPPUCCIN_MOCHA, RUNNER] {
        let mut data = overview();
        data.terminal_palette = Some(runner_terminal::terminal::palette_to_wire(host).into());
        fake.set_overview(data);
        cx.run_until_parked();
        assert_eq!(drawn(&cx), (host, host));
    }
}

#[test]
fn remote_terminal_keyboard_copy_interrupt_and_paste_follow_platform_bindings() {
    use runner_terminal::{Column, GridPoint as Point, Line, SelectionKind as SelectionType, Side};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        )
    });
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "remote-clipboard");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let terminal = window
        .update(&mut visual, |root, window, cx| {
            window.activate_window();
            root.remote_client.focus_remote_terminal("s", window, cx);
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal
                .clone()
        })
        .unwrap();
    visual.run_until_parked();
    fake.input.lock().unwrap().clear();
    terminal.start_selection(
        SelectionType::Simple,
        Point::new(Line(0), Column(0)),
        Side::Left,
    );
    terminal.update_selection(Point::new(Line(0), Column(5)), Side::Right);
    let selection = terminal.selection_text().unwrap();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-c"));
    assert_eq!(
        visual.update(|_, cx| cx.read_from_clipboard().unwrap().text()),
        Some(selection.clone())
    );
    assert!(fake.input.lock().unwrap().is_empty());
    if cfg!(any(windows, target_os = "linux")) {
        assert_eq!(terminal.selection_text(), None);
    } else {
        assert_eq!(terminal.selection_text(), Some(selection));
    }
    visual.simulate_keystrokes("ctrl-c");
    visual.run_until_parked();
    assert_eq!(fake.input.lock().unwrap().last().unwrap().1, b"\x03");
    visual.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("remote paste".into()))
    });
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-v"));
    visual.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().last().unwrap().1,
        b"remote paste"
    );
}

#[test]
fn remote_terminal_ctrl_insert_copies_scrollback_selection_without_scrolling_on_windows() {
    use runner_terminal::{Column, GridPoint as Point, Line, SelectionKind as SelectionType, Side};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        )
    });
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "remote-ctrl-insert");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let terminal = window
        .update(&mut visual, |root, window, cx| {
            window.activate_window();
            root.remote_client.focus_remote_terminal("s", window, cx);
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal
                .clone()
        })
        .unwrap();
    visual.run_until_parked();
    let mut lines = String::new();
    for i in 1..=120 {
        lines.push_str(&format!("remote-{i:03}\r\n"));
    }
    terminal.test_feed(fake.next_seq(), lines.as_bytes());
    terminal.scroll_local(10);
    let offset = terminal.scroll_state().display_offset;
    assert!(
        offset >= 10,
        "expected remote scrollback offset, got {offset}"
    );
    let scroll_line = Line(-(offset as i32));
    terminal.start_selection(
        SelectionType::Simple,
        Point::new(scroll_line, Column(0)),
        Side::Left,
    );
    terminal.update_selection(Point::new(scroll_line, Column(9)), Side::Right);
    let expected = terminal.selection_text().unwrap();
    assert!(
        expected.starts_with("remote-"),
        "unexpected remote selection {expected:?}"
    );

    fake.input.lock().unwrap().clear();
    visual.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into())));
    visual.simulate_keystrokes("ctrl-insert");
    visual.run_until_parked();

    if cfg!(windows) {
        assert_eq!(
            visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some(expected.clone())
        );
        assert_eq!(terminal.scroll_state().display_offset, offset);
        assert_eq!(
            terminal.selection_text().as_deref(),
            Some(expected.as_str())
        );
        assert!(fake.input.lock().unwrap().is_empty());

        // Ctrl+C still copies and clears the selection, then interrupts.
        visual
            .update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("stale".into())));
        visual.simulate_keystrokes("ctrl-c");
        visual.run_until_parked();
        assert_eq!(
            visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some(expected)
        );
        assert_eq!(terminal.selection_text(), None);
        assert_eq!(terminal.scroll_state().display_offset, offset);
        assert!(fake.input.lock().unwrap().is_empty());

        visual.simulate_keystrokes("ctrl-c");
        visual.run_until_parked();
        assert_eq!(fake.input.lock().unwrap().last().unwrap().1, b"\x03");
        assert_eq!(terminal.scroll_state().display_offset, 0);

        // Without a selection, Ctrl+Insert forwards to the remote PTY.
        fake.input.lock().unwrap().clear();
        terminal.scroll_local(10);
        visual
            .update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("keep".into())));
        visual.simulate_keystrokes("ctrl-insert");
        visual.run_until_parked();
        assert_eq!(
            visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some("keep".into())
        );
        assert_eq!(fake.input.lock().unwrap().last().unwrap().1, b"\x1b[2;5~");
        assert_eq!(terminal.scroll_state().display_offset, 0);
    } else {
        assert_eq!(
            visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some("before".into())
        );
        assert_eq!(fake.input.lock().unwrap().last().unwrap().1, b"\x1b[2;5~");
        assert_eq!(terminal.selection_text(), None);
        assert_eq!(terminal.scroll_state().display_offset, 0);
    }
}

#[test]
fn remote_terminal_pane_shortcut_and_sidebar_close_dispatch_without_confirmation() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for entry in ["pane", "shortcut", "sidebar"] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = overview();
        data.sessions.get_mut("s").unwrap().kind = runner_core::companion::SessionKind::Shell;
        data.sessions.get_mut("s").unwrap().runtime = Some("shell".into());
        fake.set_overview(data);
        let window = add_window(&mut cx, &store, temp.path(), "immediate-terminal-close");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, window, cx| {
                let layout = root.front_page_layout().unwrap().clone();
                match entry {
                    "pane" => {
                        root.request_close_terminal_pane(&layout.focused_pane_id, "s", window, cx)
                    }
                    "shortcut" => root.close_remote_front_page(window, cx),
                    "sidebar" => root.request_close_terminal_tab(&layout.id, "s", window, cx),
                    _ => unreachable!(),
                }
                assert!(root.panes.close_confirm.is_none());
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(fake.request_count("close"), 1, "{entry}");
        assert_eq!(fake.request_count("archive"), 0, "{entry}");
        window
            .read_with(&cx, |root, _| assert!(root.panes.close_confirm.is_none()))
            .unwrap();
    }
}

#[test]
fn remote_single_chat_tab_shortcut_archives_only_after_confirmation() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "confirm-chat-tab-close");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    for key in ["escape", "enter"] {
        window
            .update(&mut visual, |root, window, cx| {
                window.activate_window();
                root.remote_client.workspace.as_mut().unwrap().landed_at = None;
                let layout = root.front_page_layout().unwrap();
                assert_eq!(layout.root.leaves().len(), 1);
                assert_eq!(layout.all_session_ids(), ["s"]);
                crate::surfaces::windowing::close_tab(root, window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        window
            .read_with(&visual, |root, _| {
                let Some(crate::surfaces::panes::TerminalCloseTarget::ArchiveChatPane {
                    session_id,
                    close,
                }) = root
                    .panes
                    .close_confirm
                    .as_ref()
                    .map(|confirm| &confirm.target)
                else {
                    panic!("{key}: the shortcut opens the archive confirmation");
                };
                assert_eq!(session_id, "s");
                assert_eq!(close.tab_id, "remote-tab");
            })
            .unwrap();
        assert_eq!(fake.request_count("archive"), 0, "{key}");
        visual.simulate_keystrokes(key);
        visual.run_until_parked();
        window
            .read_with(&visual, |root, _| {
                assert!(root.panes.close_confirm.is_none(), "{key}")
            })
            .unwrap();
        assert_eq!(
            fake.request_count("archive"),
            usize::from(key == "enter"),
            "{key}"
        );
    }
    let archives = action_trace(&fake, "archive");
    assert_eq!(archives[0]["target"]["kind"], "session");
    assert_eq!(archives[0]["target"]["id"], "s");
}

#[cfg(target_os = "macos")]
#[test]
fn remote_library_pages_keep_the_lower_titlebar_band_draggable() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "library-titlebar");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    for item in [
        Item::RoleDetail("host-role-0".into()),
        Item::CrewDetail("host-crew".into()),
    ] {
        window
            .update(&mut visual, |root, _, cx| {
                root.select_remote_item(item.clone(), cx)
            })
            .unwrap();
        visual.run_until_parked();
        let drag = visual.debug_bounds("MAIN_TITLEBAR_DRAG").unwrap();
        let chrome = visual.debug_bounds("APP_CHROME").unwrap();
        let at = gpui::point(drag.right() - px(120.), chrome.top() + px(40.));
        assert!(drag.contains(&at));
        visual.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::default());
        window
            .read_with(&visual, |root, _| assert!(root.titlebar_drag_armed))
            .unwrap();
        visual.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::default());
        visual.run_until_parked();
    }
}

#[test]
fn remote_title_menu_pin_runs_after_the_root_update() {
    use gpui::Focusable;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "title-pin");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(workspace::Item::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    let menu = window
        .read_with(&visual, |root, _| root.panes.action_menus.get("s").cloned())
        .unwrap()
        .expect("the remote chat's title menu");
    visual.update(|window, cx| menu.read(cx).focus_handle(cx).focus(window, cx));
    visual.simulate_keystrokes("down end up enter");
    visual.run_until_parked();
    let pins = action_trace(&fake, "pin");
    assert_eq!(pins.len(), 1, "{pins:?}");
    assert_eq!(
        pins[0]["pinned"], false,
        "the pinned remote tab is unpinned"
    );

    // The trailing Archive item opens the remote archive confirmation dialog cleanly.
    visual.update(|window, cx| menu.read(cx).focus_handle(cx).focus(window, cx));
    visual.simulate_keystrokes("down end enter");
    visual.run_until_parked();
    assert!(
        window
            .read_with(&visual, |root, _| matches!(
                root.panes.close_confirm.as_ref().map(|c| &c.target),
                Some(crate::surfaces::panes::TerminalCloseTarget::ArchiveChatPane { session_id, .. })
                    if session_id == "s"
            ))
            .unwrap(),
        "activating Archive from the remote Title menu must open remote archive confirmation"
    );
}

#[test]
fn reconnecting_to_or_leaving_a_host_restores_a_maximized_split() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "maximize-reconnect");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let mut pushed = overview();
    pushed.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"row","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":null}})).unwrap();
    fake.set_overview(pushed);
    cx.run_until_parked();
    let maximize = |cx: &mut TestAppContext| {
        window
            .update(cx, |root, window, cx| {
                let pane = root.front_page_layout().unwrap().focused_pane_id.clone();
                root.toggle_maximize_pane(&pane, window, cx);
                let layout = root.front_page_layout().unwrap();
                assert_eq!(layout.root.leaves().len(), 2);
                assert_eq!(
                    root.panes
                        .maximized_leaf(layout)
                        .map(|leaf| leaf.id.clone()),
                    Some(pane.clone())
                );
                pane
            })
            .unwrap()
    };
    let pane = maximize(&mut cx);
    window
        .update(&mut cx, |root, _, cx| {
            let clients = root.app_store.read(cx).remote_clients.clone();
            clients.update(cx, |clients, cx| {
                clients.apply_event(ClientEvent {
                    name: "daemon/reconnected".into(),
                    payload: serde_json::json!({}),
                });
                cx.notify();
            });
            root.sync_remote_state(cx);
            let layout = root.front_page_layout().unwrap();
            assert_eq!(layout.root.leaves().len(), 2);
            assert_eq!(
                layout.focused_pane_id, pane,
                "the split and its focus are intact"
            );
            assert!(root.panes.maximized.is_empty());
        })
        .unwrap();
    cx.run_until_parked();

    maximize(&mut cx);
    window
        .update(&mut cx, |root, window, cx| {
            root.return_to_this_computer(window, cx);
            assert!(root.panes.maximized.is_empty());
        })
        .unwrap();
}

fn host_usage() -> serde_json::Value {
    serde_json::json!({"agents":[
        {"name":"claude-code","value":{"windows":[{"name":"Week","usedPercent":41.,"resetsAt":null}],"updatedAt":"2026-11-09T06:00:00Z"},"error":null},
        {"name":"codex","value":{"windows":[{"name":"Week","usedPercent":12.,"resetsAt":null}],"credits":{"balance":"1250.75","hasCredits":true,"unlimited":false},"updatedAt":"2026-11-09T06:00:00Z"},"error":null},
        {"name":"future-agent","value":null,"error":"futureReason"}
    ],"refreshing":false,"activeClaudeAccount":"Host Work"})
}

#[test]
fn remote_footer_and_readonly_popover_use_the_hosts_usage_and_keep_it_while_disconnected() {
    use runner_core::protocol::model::Runtime;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.set_features(&["overview", "usage", "ping"]);
    store.update(&mut cx, |store, _| {
        store.usage.runtimes.insert(
            Runtime::Codex,
            runner_core::protocol::usage::RuntimeUsage {
                value: Some(runner_core::protocol::usage::AgentUsage {
                    credits: Some(runner_core::protocol::UsageCredits {
                        balance: Some("9.5".into()),
                        has_credits: true,
                        unlimited: false,
                    }),
                    windows: vec![runner_core::protocol::usage::UsageWindow {
                        name: "Week".into(),
                        used_percent: 88.,
                        resets_at: None,
                    }],
                    updated_at: chrono::Utc::now(),
                }),
                error: None,
            },
        );
        *fake.local_usage.lock().unwrap() = store.usage.clone();
    });
    let window = add_window(&mut cx, &store, temp.path(), "remote-usage");
    window
        .update(&mut cx, |root, _, cx| {
            root.usage.installed = vec![Runtime::Codex];
            cx.notify();
        })
        .unwrap();
    window
        .read_with(&cx, |root, cx| {
            assert_eq!(
                root.sidebar_usage(cx)
                    .0
                    .get(Runtime::Codex)
                    .unwrap()
                    .windows[0]
                    .used_percent,
                88.
            )
        })
        .unwrap();
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.run_until_parked();
    assert_eq!(fake.request_count("usage"), 1);
    window
        .read_with(&visual, |root, cx| {
            let (snapshot, agents, dimmed) = root.sidebar_usage(cx);
            assert_eq!(agents, vec![Runtime::Codex, Runtime::ClaudeCode]);
            assert_eq!(
                snapshot.get(Runtime::Codex).unwrap().windows[0].used_percent,
                12.
            );
            assert_eq!(
                snapshot.get(Runtime::ClaudeCode).unwrap().windows[0].used_percent,
                41.
            );
            assert_eq!(
                snapshot
                    .get(Runtime::Codex)
                    .unwrap()
                    .credits
                    .as_ref()
                    .unwrap()
                    .balance
                    .as_deref(),
                Some("1250.75")
            );
            assert!(!dimmed);
            assert_eq!(root.remote_client.remote_usage(cx).unwrap().2, "Studio");
        })
        .unwrap();
    let usage = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
    visual.simulate_click(usage.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_some());
    assert!(visual.debug_bounds("USAGE_CREDITS").is_some());
    assert!(visual.debug_bounds("USAGE_AGENT_SETTINGS").is_none());
    assert!(visual.debug_bounds("USAGE_REFRESH").is_none());
    assert!(visual.debug_bounds("USAGE_REMOTE_ACCOUNT").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_claude-code").is_some());
    assert_eq!(fake.request_count("usage"), 2);
    assert_eq!(action_trace(&fake, "usage")[1]["popover"], true);
    for state in ["reconnecting", "unreachable"] {
        fake.emit(
            "remote/connection",
            serde_json::json!({"computer":"host","state":state}),
        );
        visual.run_until_parked();
        window
            .read_with(&visual, |root, cx| {
                let (snapshot, _, dimmed) = root.sidebar_usage(cx);
                assert!(dimmed);
                assert_eq!(
                    snapshot
                        .get(Runtime::Codex)
                        .unwrap()
                        .credits
                        .as_ref()
                        .unwrap()
                        .balance
                        .as_deref(),
                    Some("1250.75")
                );
                assert_eq!(
                    snapshot.get(Runtime::Codex).unwrap().windows[0].used_percent,
                    12.
                );
            })
            .unwrap();
    }
    assert!(clients.read_with(&visual, |clients, _| clients.usage.contains_key("host")));
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(
                root.sidebar_usage(cx)
                    .0
                    .get(Runtime::Codex)
                    .unwrap()
                    .windows[0]
                    .used_percent,
                88.
            )
        })
        .unwrap();
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_none());
}

#[test]
fn usage_requests_are_shared_by_windows_and_follow_the_periodic_and_popover_intervals() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_features(&["overview", "usage"]);
    let first = add_window(&mut cx, &store, temp.path(), "usage-first");
    let second = add_window(&mut cx, &store, temp.path(), "usage-second");
    first.update(&mut cx, choose_host).unwrap();
    second.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("usage"), 1);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(58));
    cx.run_until_parked();
    assert_eq!(fake.request_count("usage"), 1);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(fake.request_count("usage"), 2);
    let mut refreshing = host_usage();
    refreshing["refreshing"] = true.into();
    fake.queue_result("usage", Ok(refreshing));
    let mut visual = VisualTestContext::from_window(first.into(), &cx);
    visual.run_until_parked();
    let trigger = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
    visual.simulate_click(trigger.center(), Default::default());
    visual.run_until_parked();
    assert_eq!(fake.request_count("usage"), 3);
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(2));
    visual.run_until_parked();
    assert_eq!(fake.request_count("usage"), 4);
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(2));
    visual.run_until_parked();
    assert_eq!(fake.request_count("usage"), 4, "refresh completed");
    for window in [first, second] {
        window
            .update(&mut visual, |root, window, cx| {
                root.return_to_this_computer(window, cx)
            })
            .unwrap();
    }
    visual.run_until_parked();
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(60));
    visual.run_until_parked();
    assert_eq!(
        fake.request_count("usage"),
        4,
        "no remote window showing the host"
    );
}

#[test]
fn a_host_without_usage_shows_the_update_hint_and_receives_no_usage_request() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_features(&["overview"]);
    let window = add_window(&mut cx, &store, temp.path(), "no-usage");
    window
        .update(&mut cx, |root, window, cx| {
            root.usage.installed = vec![runner_core::protocol::model::Runtime::Codex];
            choose_host(root, window, cx);
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_USAGE").is_none());
    let hint = visual.debug_bounds("SIDEBAR_USAGE_UPDATE").unwrap();
    visual.simulate_click(hint.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("USAGE_OLDER_HOST").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_codex").is_none());
    assert_eq!(fake.request_count("usage"), 0);
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_USAGE_UPDATE").is_none());
    assert!(visual.debug_bounds("SIDEBAR_USAGE").is_some());
}

#[test]
fn the_update_hint_fits_beside_the_footer_buttons_at_every_width_zoom_and_language() {
    use crate::i18n::{testing::with_locale, Locale};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for width in [
                crate::app_settings::SIDEBAR_MIN,
                crate::app_settings::SIDEBAR_DEFAULT,
            ] {
                for zoom in [1., 1.5, 2.] {
                    let temp = tempfile::tempdir().unwrap();
                    let mut cx = TestAppContext::single();
                    let (store, fake, _) = fixture(&mut cx, temp.path());
                    fake.set_features(&["overview"]);
                    store.update(&mut cx, |store, _| {
                        store.settings.sidebar_width = width;
                        store.settings.app_zoom = zoom;
                    });
                    let window = add_window(&mut cx, &store, temp.path(), "hint-width");
                    window.update(&mut cx, choose_host).unwrap();
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    visual.simulate_resize(size(px(1200.), px(900.)));
                    visual.run_until_parked();
                    let footer = visual.debug_bounds("SIDEBAR_FOOTER").unwrap();
                    let hint = visual.debug_bounds("SIDEBAR_USAGE_UPDATE").unwrap();
                    let text = visual.debug_bounds("SIDEBAR_USAGE_UPDATE_TEXT").unwrap();
                    let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
                    let case = format!("{locale:?} {width} {zoom}");
                    assert!(hint.left() >= footer.left(), "{case}");
                    assert!(hint.right() <= gear.left(), "{case}: {hint:?} {gear:?}");
                    assert!(
                        gear.right() <= footer.right(),
                        "{case}: {gear:?} {footer:?}"
                    );
                    assert!(text.right() <= hint.right(), "{case}: {text:?} {hint:?}");
                    assert!(
                        (hint.size.height - px(28. * zoom)).abs() <= px(1.),
                        "{case}"
                    );
                }
            }
        });
    }
}

#[test]
fn a_host_with_usage_shows_no_update_hint() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_features(&["overview", "usage"]);
    let window = add_window(&mut cx, &store, temp.path(), "with-usage");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_USAGE_UPDATE").is_none());
}

#[test]
fn usage_keeps_the_last_reply_after_failures_and_reentry_but_forget_removes_it() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.set_features(&["overview", "usage"]);
    let window = add_window(&mut cx, &store, temp.path(), "usage-cache");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("usage"), 1);
    fake.queue_result("usage", Err(ClientError::msg("temporary failure")));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(60));
    cx.run_until_parked();
    assert_eq!(fake.request_count("usage"), 2);
    assert!(clients.read_with(&cx, |clients, _| clients.usage.contains_key("host")));
    window
        .update(&mut cx, |root, window, cx| {
            root.return_to_this_computer(window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert!(clients.read_with(&cx, |clients, _| clients.usage.contains_key("host")));
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("usage"), 3);
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"reconnecting"}),
    );
    cx.run_until_parked();
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected"}),
    );
    cx.run_until_parked();
    assert_eq!(
        fake.request_count("usage"),
        4,
        "reconnection requests usage immediately"
    );
    clients.update(&mut cx, |clients, cx| {
        clients.apply(model::Update::Forgotten("host".into(), true));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!clients.read_with(&cx, |clients, _| clients.usage.contains_key("host")));
}

pub(crate) fn update_gate_error() -> ClientError {
    ClientError {
        message: "Codex needs an update".into(),
        version_gate: Some(runner_core::protocol::RuntimeVersionGate {
            runtime: runner_core::protocol::Runtime::Codex,
            installed_version: "0.147.0".into(),
            min_version: "0.149.0".into(),
        }),
        worktree_error: None,
        upload_error: None,
        remote_dispatch: None,
        wsl_settings_hint: false,
    }
}

pub(crate) fn completed_update() -> serde_json::Value {
    serde_json::to_value(runner_core::protocol::RuntimeUpdateTask {
        install_command: None,
        id: "host-update".into(),
        runtime: runner_core::protocol::Runtime::Codex,
        kind: runner_core::protocol::RuntimeTaskKind::Update,
        state: runner_core::protocol::RuntimeUpdateState::Succeeded,
        from_version: Some("0.147.0".into()),
        to_version: Some("0.167.0".into()),
        installed_version: Some("0.167.0".into()),
        step: "Done".into(),
        message: None,
        exit_code: Some(0),
        running_sessions: 0,
    })
    .unwrap()
}

/// Presses and releases where the element is drawn at each step: a frame landing between
/// reading its bounds and the press can move it, and GPUI drops a click whose press or
/// release misses its hitbox.
fn click_drawn(visual: &mut VisualTestContext, selector: &'static str) {
    let center = |visual: &mut VisualTestContext| {
        visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"))
            .center()
    };
    let at = center(visual);
    visual.simulate_mouse_move(at, None, Default::default());
    visual.run_until_parked();
    let at = center(visual);
    visual.simulate_mouse_down(at, MouseButton::Left, Default::default());
    visual.run_until_parked();
    let at = center(visual);
    visual.simulate_mouse_up(at, MouseButton::Left, Default::default());
    visual.run_until_parked();
}

#[test]
fn remote_resume_and_fork_refusals_offer_host_scoped_update_recovery() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for action in ["resume", "fork"] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        fake.features
            .lock()
            .unwrap()
            .extend(["runtimeTaskStart".into(), "runtimeTask".into()]);
        let mut data = overview();
        data.sessions.get_mut("s").unwrap().status.status = runner_core::companion::Status::Stopped;
        fake.set_overview(data);
        fake.queue_result(action, Err(update_gate_error()));
        fake.queue_result("runtimeTaskStart", Ok(completed_update()));
        let window = add_window(&mut cx, &store, temp.path(), action);
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, window, cx| {
                if action == "resume" {
                    let pane = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.resume_chat(&pane, "s", window, cx);
                } else {
                    root.fork_chat("s", window, cx);
                    root.confirm_fork_chat(window, cx);
                }
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        let selector = if action == "resume" {
            "AGENT_RECOVERY_UPDATE:s"
        } else {
            "launcher-update-wait-primary"
        };
        if action == "resume" {
            assert!(
                visual.debug_bounds(selector).is_some(),
                "remote resume must render its update card"
            );
            click_drawn(&mut visual, selector);
        } else {
            // The fork refusal is a launcher card using the same stopped-card action.
            click_drawn(&mut visual, "LAUNCHER_UPDATE_ACTION");
        }
        let chat_error = window
            .read_with(&visual, |root, _| {
                root.toasts
                    .active()
                    .filter(|toast| toast.tone == crate::toast::ToastTone::Error)
                    .map(|toast| toast.message.clone())
            })
            .unwrap();
        assert_eq!(
            fake.request_count("runtimeTaskStart"),
            1,
            "{action}: chat error {chat_error:?}"
        );
        assert_eq!(
            fake.request_count(action),
            2,
            "{action} retries the original host operation"
        );
        window
            .read_with(&visual, |root, _| {
                assert!(
                    root.agent_tasks.tasks.is_empty(),
                    "host tasks never enter the local list"
                );
                assert!(root.agent_update.is_none(), "no automatic dialog");
            })
            .unwrap();
    }
}

#[test]
fn split_close_completion_restores_remote_keyboard_input_without_stealing_navigation() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for kind in ["shell", "chat", "empty"] {
        for navigation in ["stay", "sibling", "tab", "input", "late-tab", "late-input"] {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_front_page(&fake);
            fake.model_session_removal.store(true, Ordering::SeqCst);
            let mut data = overview();
            let mut survivor = data.sessions["s"].clone();
            survivor.runtime = Some("shell".into());
            data.sessions.insert("survivor".into(), survivor);
            if kind == "shell" {
                data.sessions.get_mut("s").unwrap().runtime = Some("shell".into());
            }
            data.tabs[0].panes = serde_json::from_value(serde_json::json!({
                "split":"row","sizes":[0.5,0.5],
                "a":{"id":"closing", "session": if kind == "empty" { None } else { Some("s") }},
                "b":{"id":"surviving", "session":"survivor"}
            }))
            .unwrap();
            let mut other = data.tabs[0].clone();
            other.id = "other-tab".into();
            other.panes =
                serde_json::from_value(serde_json::json!({"id":"other", "session":"survivor"}))
                    .unwrap();
            data.tabs.push(other);
            fake.set_overview(data);
            let window = add_window(&mut cx, &store, temp.path(), "remote-close-focus");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            let (closing, surviving) = window
                .update(&mut visual, |root, _, _| {
                    let leaves = root.front_page_layout().unwrap().root.leaves();
                    (leaves[0].id.clone(), leaves[1].id.clone())
                })
                .unwrap();
            window
                .update(&mut visual, |root, window, cx| {
                    root.focus_pane(
                        if navigation == "sibling" {
                            &surviving
                        } else {
                            &closing
                        },
                        cx,
                    );
                    root.focus_active_terminal(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            let mut input_focus = None;
            window
                .update(&mut visual, |root, window, cx| {
                    match kind {
                        "empty" => root.close_pane(&closing, window, cx),
                        "shell" => root.close_terminal_pane(&closing, "s", window, cx),
                        _ => {
                            root.request_close_chat_pane(&closing, "s", window, cx);
                            root.confirm_terminal_close(window, cx);
                        }
                    }
                    match navigation {
                        "tab" => {
                            root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
                            root.focus_active_terminal(window, cx);
                        }
                        "input" => {
                            let find = root.remote_client.workspace().unwrap().terminals
                                ["survivor"]
                                .attachment
                                .terminal_find
                                .clone();
                            find.update(cx, |find, cx| find.open(window, cx));
                            input_focus = window.focused(cx);
                        }
                        _ => {}
                    }
                })
                .unwrap();
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| match navigation {
                    "late-tab" => {
                        root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
                        root.focus_active_terminal(window, cx);
                    }
                    "late-input" => {
                        let find = root.remote_client.workspace().unwrap().terminals["survivor"]
                            .attachment
                            .terminal_find
                            .clone();
                        find.update(cx, |find, cx| find.open(window, cx));
                        input_focus = window.focused(cx);
                    }
                    _ => {}
                })
                .unwrap();
            visual.run_until_parked();
            let completed_overview = fake.overview.lock().unwrap().clone();
            fake.set_overview(completed_overview);
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| {
                    let layout = root.front_page_layout().unwrap();
                    assert_eq!(
                        layout.id,
                        if matches!(navigation, "tab" | "late-tab") {
                            "other-tab"
                        } else {
                            "remote-tab"
                        }
                    );
                    assert_eq!(layout.root.leaves().len(), 1, "{kind}/{navigation}");
                    if matches!(navigation, "input" | "late-input") {
                        assert_eq!(window.focused(cx), input_focus, "{kind}/{navigation}");
                    } else {
                        assert!(
                            root.remote_client.workspace().unwrap().terminals["survivor"]
                                .attachment
                                .terminal_focus
                                .is_focused(window),
                            "{kind}/{navigation}"
                        );
                    }
                })
                .unwrap();
            if !matches!(navigation, "input" | "late-input") {
                fake.input.lock().unwrap().clear();
                visual.simulate_keystrokes("x");
                visual.run_until_parked();
                assert!(
                    fake.input
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|(address, bytes)| address.contains("survivor") && bytes == b"x"),
                    "{kind}/{navigation}"
                );
            }
        }
    }
}

#[test]
fn remote_archive_intermediate_launcher_waits_for_collapse_without_stealing_find_focus() {
    use crate::surfaces::chat::PaneCloseFocus;
    use crate::surfaces::front_page::actions::{Completion, WorkspaceAction};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for navigation in ["stay", "find-before", "find-after"] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        fake.model_session_removal.store(true, Ordering::SeqCst);
        let mut data = overview();
        let mut survivor = data.sessions["s"].clone();
        survivor.runtime = Some("shell".into());
        data.sessions.insert("survivor".into(), survivor);
        data.tabs[0].panes = serde_json::from_value(serde_json::json!({
            "split":"row","sizes":[0.5,0.5],
            "a":{"session":"s"},"b":{"session":"survivor"}
        }))
        .unwrap();
        fake.set_overview(data);
        let window = add_window(&mut cx, &store, temp.path(), "intermediate-remote-archive");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        let (focus, action, final_layout, mut input_focus) = window
            .update(&mut visual, |root, window, cx| {
                let layout = root.front_page_layout().unwrap().clone();
                let pane = layout.root.leaves()[0].id.clone();
                root.focus_pane(&pane, cx);
                root.focus_active_terminal(window, cx);
                let focus = PaneCloseFocus::capture(root, window, cx).unwrap();
                let (action, _) = WorkspaceAction::archive(
                    root,
                    vec!["s".into()],
                    None,
                    Some(crate::surfaces::panes::PendingPaneClose {
                        tab_id: layout.id.clone(),
                        pane_id: pane,
                    }),
                    cx,
                )
                .unwrap();
                let final_layout =
                    root.remote_client.workspace().unwrap().closing_layouts[&layout.id].clone();
                if navigation == "find-before" {
                    let find = root.remote_client.workspace().unwrap().terminals["survivor"]
                        .attachment
                        .terminal_find
                        .clone();
                    find.update(cx, |find, cx| find.open(window, cx));
                }
                (focus, action, final_layout, window.focused(cx))
            })
            .unwrap();
        action
            .client
            .archive(runner_core::companion::ActionTarget {
                kind: runner_core::companion::ActionKind::Session,
                id: "s".into(),
            })
            .unwrap();
        let intermediate_overview = fake.overview.lock().unwrap().clone();
        fake.set_overview(intermediate_overview);
        visual.run_until_parked();
        window
            .update(&mut visual, |root, window, cx| {
                let layout = root.front_page_layout().unwrap();
                assert_eq!(layout.root.leaves().len(), 2);
                assert_eq!(layout.focused_session_id(), None);
                assert!(
                    !root.launchers.is_empty(),
                    "the intermediate launcher must render"
                );
                assert_eq!(
                    window.focused(cx),
                    input_focus,
                    "intermediate launcher stole focus: {navigation}"
                );
                if navigation == "find-after" {
                    let find = root.remote_client.workspace().unwrap().terminals["survivor"]
                        .attachment
                        .terminal_find
                        .clone();
                    find.update(cx, |find, cx| find.open(window, cx));
                    input_focus = window.focused(cx);
                }
            })
            .unwrap();
        action
            .client
            .layout(&final_layout, final_layout.parent_id.clone())
            .unwrap();
        window
            .update(&mut visual, |root, window, cx| {
                WorkspaceAction::complete_observed(
                    root,
                    action,
                    Ok::<_, String>(Completion {
                        layouts: vec![final_layout],
                        ..Default::default()
                    }),
                    |done| done,
                    |_, _, succeeded, cx| {
                        assert!(succeeded);
                        focus.defer_restore(window, cx);
                    },
                    cx,
                );
            })
            .unwrap();
        visual.run_until_parked();
        window
            .update(&mut visual, |root, window, cx| {
                assert!(root.remote_client.pane_close_pending("remote-tab"));
                assert_eq!(
                    window.focused(cx),
                    input_focus,
                    "acknowledgement focused the interim launcher"
                );
            })
            .unwrap();
        let final_overview = fake.overview.lock().unwrap().clone();
        fake.set_overview(final_overview);
        visual.run_until_parked();
        window
            .update(&mut visual, |root, window, cx| {
                assert!(!root.remote_client.pane_close_pending("remote-tab"));
                assert_eq!(root.front_page_layout().unwrap().root.leaves().len(), 1);
                if navigation == "stay" {
                    assert!(
                        root.remote_client.workspace().unwrap().terminals["survivor"]
                            .attachment
                            .terminal_focus
                            .is_focused(window)
                    );
                } else {
                    assert_eq!(window.focused(cx), input_focus);
                }
            })
            .unwrap();
        fake.input.lock().unwrap().clear();
        visual.simulate_keystrokes("x");
        visual.run_until_parked();
        if navigation == "stay" {
            assert!(fake
                .input
                .lock()
                .unwrap()
                .iter()
                .any(|(address, bytes)| address.contains("survivor") && bytes == b"x"));
        } else {
            assert!(
                fake.input.lock().unwrap().is_empty(),
                "Find input reached the terminal"
            );
        }
    }
}

#[test]
fn remote_chat_archive_prompts_for_linked_missions_and_supports_new_and_legacy_hosts() {
    for legacy_host in [true, false] {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);

        let mut data = fake.overview.lock().unwrap().clone();
        data.missions[0].linked_chat = Some(runner_core::companion::LinkedChat {
            session_id: "s".into(),
            title: "Remote chat".into(),
            archived: false,
            reports: true,
        });
        let mut other = data.missions[0].clone();
        other.id = "other-mission".into();
        other.title = "Other mission".into();
        other.linked_chat = None;
        data.missions.push(other);
        fake.set_overview(data);
        cx.run_until_parked();

        let window = add_window(&mut cx, &store, temp.path(), "remote-linked-archive");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);

        // Sidebar/tab archive on a remote chat with a linked mission opens Option A instead of archiving silently.
        window
            .update(&mut visual, |root, window, cx| {
                window.activate_window();
                root.request_archive_all(
                    Some("remote-tab"),
                    vec!["s".into()],
                    crate::surfaces::panes::ArchiveAllSource::Sidebar,
                    window,
                    cx,
                );
                assert!(
                    root.panes.close_confirm.is_some(),
                    "legacy_host={legacy_host}: linked remote chat opens confirmation"
                );
            })
            .unwrap();
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("CONFIRM_LINKED_MISSION remote-mission")
            .is_some());
        assert!(visual
            .debug_bounds("CONFIRM_LINKED_MISSION other-mission")
            .is_none());

        // Escape cancels with zero archive requests.
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        assert_eq!(fake.request_count("archive"), 0);

        if !legacy_host {
            fake.queue_result(
                "archive",
                Ok(serde_json::json!({"archivedMissions": ["remote-mission"]})),
            );
        }

        window
            .update(&mut visual, |root, window, cx| {
                root.request_archive_all(
                    Some("remote-tab"),
                    vec!["s".into()],
                    crate::surfaces::panes::ArchiveAllSource::Sidebar,
                    window,
                    cx,
                );
            })
            .unwrap();
        visual.run_until_parked();
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();

        let archives = action_trace(&fake, "archive");
        assert_eq!(archives[0]["target"]["kind"], "session");
        assert_eq!(archives[0]["target"]["id"], "s");
        assert_eq!(archives[0]["withMissions"], true);
        if legacy_host {
            assert_eq!(
                archives.len(),
                2,
                "legacy host returning null triggers explicit mission archive fallback"
            );
            assert_eq!(archives[1]["target"]["kind"], "mission");
            assert_eq!(archives[1]["target"]["id"], "remote-mission");
            assert!(archives[1].get("withMissions").is_none());
        } else {
            assert_eq!(
                archives.len(),
                1,
                "withMissions-aware host archives chat and linked missions in one request"
            );
        }
    }
}

#[test]
fn remote_chat_archive_tracks_linked_mission_pending_state_across_hosts_and_errors() {
    use crate::surfaces::sidebar::AttentionState;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let host_a = computers()[1].clone();
    let host_b = Computer {
        id: "host-b".into(),
        name: "Backup".into(),
        online: true,
        paired: true,
        fingerprint: "host-b-key".into(),
        ..Default::default()
    };
    fake.computers.lock().unwrap().push(host_b.clone());

    let mut data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Remote project"}],
        "tabs": [{"id": "remote-tab", "project": "p", "name": "Remote tab", "pinned": true, "panes": {"session": "s"}, "shells": []}],
        "missions": [{"id": "remote-mission", "title": "Remote mission", "project": null, "crew": "Duo", "state": "stopped", "pinned": false, "members": [], "asks": [], "shells": []}],
        "sessions": {"s": {"kind": "chat", "title": "Remote session", "runtime": "codex", "status": "stopped", "unread": false}}
    }))
    .unwrap();
    data.missions[0].linked_chat = Some(runner_core::companion::LinkedChat {
        session_id: "s".into(),
        title: "Remote session".into(),
        archived: false,
        reports: true,
    });
    fake.set_overview(data.clone());
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer": "host-b", "overview": data}),
    );
    cx.run_until_parked();

    let window = add_window(&mut cx, &store, temp.path(), "remote-pending-archive");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    // Case 1: Staying on Host A: in-flight state marks both chat and linked mission and blocks
    // duplicates, then an error clears both marks and surfaces action_error for retry.
    fake.queue_result("archive", Err(ClientError::msg("archive refused")));
    window
        .update(&mut cx, |root, window, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
            assert_eq!(
                attentions.get("remote-mission"),
                Some(&AttentionState::None)
            );
            root.request_archive_all(
                Some("remote-tab"),
                vec!["s".into()],
                crate::surfaces::panes::ArchiveAllSource::Sidebar,
                window,
                cx,
            );
            assert!(root.panes.close_confirm.is_some());
            root.confirm_terminal_close(window, cx);

            assert!(root.sidebar_archiving_session("s", cx));
            assert!(root.sidebar_archiving_mission("remote-mission", cx));
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::Working));
            assert_eq!(
                attentions.get("remote-mission"),
                Some(&AttentionState::Working)
            );
            root.request_archive_all(
                Some("remote-tab"),
                vec!["s".into()],
                crate::surfaces::panes::ArchiveAllSource::Sidebar,
                window,
                cx,
            );
            assert!(root.panes.close_confirm.is_none());
            root.remote_archive_sessions(vec!["s".into()], cx);
        })
        .unwrap();

    cx.run_until_parked();
    assert_eq!(fake.request_count("archive"), 1);
    window
        .read_with(&cx, |root, cx| {
            assert!(root
                .toasts
                .active()
                .is_some_and(|toast| toast.tone == crate::toast::ToastTone::Error));
            assert!(!root.sidebar_archiving_session("s", cx));
            assert!(!root.sidebar_archiving_mission("remote-mission", cx));
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
            assert_eq!(
                attentions.get("remote-mission"),
                Some(&AttentionState::None)
            );
        })
        .unwrap();

    // Case 2: Retry succeeds even across host switches (Host A -> Host B -> Local -> Host A while in
    // flight, and finishing after epoch change).
    fake.queue_result(
        "archive",
        Ok(serde_json::json!({"archivedMissions": ["remote-mission"]})),
    );
    window
        .update(&mut cx, |root, window, cx| {
            root.request_archive_all(
                Some("remote-tab"),
                vec!["s".into()],
                crate::surfaces::panes::ArchiveAllSource::Sidebar,
                window,
                cx,
            );
            assert!(root.panes.close_confirm.is_some());
            root.confirm_terminal_close(window, cx);
            assert!(root.sidebar_archiving_session("s", cx));
            assert!(root.sidebar_archiving_mission("remote-mission", cx));

            // Switching to another computer or This Computer never leaks Host A's pending marks.
            root.visit_computer(host_b.clone(), window, cx);
            assert!(!root.sidebar_archiving_session("s", cx));
            assert!(!root.sidebar_archiving_mission("remote-mission", cx));
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
            assert_eq!(
                attentions.get("remote-mission"),
                Some(&AttentionState::None)
            );

            root.return_to_this_computer(window, cx);
            assert!(!root.sidebar_archiving_session("s", cx));
            assert!(!root.sidebar_archiving_mission("remote-mission", cx));

            // Switching back to Host A while in flight restores the archiving state.
            root.visit_computer(host_a.clone(), window, cx);
            assert!(root.sidebar_archiving_session("s", cx));
            assert!(root.sidebar_archiving_mission("remote-mission", cx));
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::Working));
            assert_eq!(
                attentions.get("remote-mission"),
                Some(&AttentionState::Working)
            );
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("archive"), 2);
    window
        .read_with(&cx, |root, cx| {
            assert!(!root.sidebar_archiving_session("s", cx));
            assert!(!root.sidebar_archiving_mission("remote-mission", cx));
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
            assert_eq!(
                attentions.get("remote-mission"),
                Some(&AttentionState::None)
            );
        })
        .unwrap();

    // Case 3: Completing while viewing Host B cleans up Host A so returning shows no stale marks.
    fake.queue_result(
        "archive",
        Ok(serde_json::json!({"archivedMissions": ["remote-mission"]})),
    );
    window
        .update(&mut cx, |root, window, cx| {
            root.request_archive_all(
                Some("remote-tab"),
                vec!["s".into()],
                crate::surfaces::panes::ArchiveAllSource::Sidebar,
                window,
                cx,
            );
            root.confirm_terminal_close(window, cx);
            assert!(root.sidebar_archiving_session("s", cx));
            assert!(root.sidebar_archiving_mission("remote-mission", cx));
            root.visit_computer(host_b, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("archive"), 3);

    window
        .update(&mut cx, |root, window, cx| {
            root.visit_computer(host_a, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, cx| {
            assert!(!root.sidebar_archiving_session("s", cx));
            assert!(!root.sidebar_archiving_mission("remote-mission", cx));
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
            assert_eq!(
                attentions.get("remote-mission"),
                Some(&AttentionState::None)
            );
        })
        .unwrap();

    // Case 4: Clearing pending archives for a disconnected host clears both marks cleanly.
    fake.queue_result(
        "archive",
        Ok(serde_json::json!({"archivedMissions": ["remote-mission"]})),
    );
    window
        .update(&mut cx, |root, window, cx| {
            root.request_archive_all(
                Some("remote-tab"),
                vec!["s".into()],
                crate::surfaces::panes::ArchiveAllSource::Sidebar,
                window,
                cx,
            );
            root.confirm_terminal_close(window, cx);
            assert!(root.sidebar_archiving_session("s", cx));
            assert!(root.sidebar_archiving_mission("remote-mission", cx));
            root.remote_client.clear_pending_archives_for("host", cx);
            assert!(!root.sidebar_archiving_session("s", cx));
            assert!(!root.sidebar_archiving_mission("remote-mission", cx));
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("archive"), 4);
}

#[test]
fn remote_reading_running_codex_chat_clears_unread_and_survives_switching_and_stale_loads() {
    use crate::surfaces::sidebar::AttentionState;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut features = fake.features.lock().unwrap();
        if !features.iter().any(|feature| feature == "markViewed") {
            features.push("markViewed".into());
        }
    }
    let initial: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Remote project"}],
        "tabs": [
            {"id": "other-tab", "project": "p", "name": "Other tab", "pinned": true, "panes": {"session": "other"}, "shells": []},
            {"id": "remote-tab", "project": "p", "name": "Remote tab", "pinned": true, "panes": {"session": "s"}, "shells": []}
        ],
        "missions": [],
        "sessions": {
            "other": {"kind": "chat", "title": "Other", "runtime": "shell", "status": "idle", "unread": false},
            "s": {"kind": "chat", "title": "Codex chat", "runtime": "codex", "status": "idle", "unread": true}
        }
    }))
    .unwrap();
    fake.set_overview(initial.clone());

    let window = add_window(&mut cx, &store, temp.path(), "remote-unread-running-codex");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    // Initially viewing `other-tab`: running codex session `s` keeps its unread dot.
    window
        .read_with(&cx, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("other-tab"), Some(&AttentionState::None));
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::Unread));
        })
        .unwrap();
    assert_eq!(fake.request_count("markViewed"), 0);

    // Selecting the running unread Codex tab sends `markViewed`, preserves `unread: true`
    // until the host emits its status update, and then clears the dot locally.
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut("s")
        .unwrap()
        .status
        .unread = false;
    window
        .update(&mut cx, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        action_trace(&fake, "markViewed")
            .into_iter()
            .map(|request| request["session"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>(),
        vec!["s".to_owned()]
    );
    // Ordered overview reconciliation clears local unread immediately after `markViewed` settles,
    // without needing an unsolicited `remote/session-status` push.
    assert!(
        !clients.read_with(&cx, |state, _| state.overviews["host"].sessions["s"]
            .status
            .unread)
    );
    window
        .read_with(&cx, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
        })
        .unwrap();

    // Switching away and back preserves the cleared state without spurious acks.
    window
        .update(&mut cx, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 1);
    window
        .read_with(&cx, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
        })
        .unwrap();

    // A later unviewed completion lights the dot again; an in-flight load started before
    // `markViewed` cannot restore `unread: true` after viewing clears it.
    window
        .update(&mut cx, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
        })
        .unwrap();
    cx.run_until_parked();
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut("s")
        .unwrap()
        .status
        .unread = true;
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "s", "status": "idle", "unread": true}
        }),
    );
    cx.run_until_parked();
    window
        .read_with(&cx, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::Unread));
        })
        .unwrap();

    let (release_load, load_gate) = std::sync::mpsc::channel();
    let (load_started_tx, load_started_rx) = std::sync::mpsc::channel();
    fake.overview_gates
        .lock()
        .unwrap()
        .insert("host".into(), load_gate);
    *fake.overview_started.lock().unwrap() = Some(load_started_tx);
    let load_client = fake.client();
    let (load_updates, mut load_responses) = futures::channel::mpsc::unbounded();
    let load_worker =
        std::thread::spawn(move || model::load(&load_client, "host", &load_updates, &mut 1));
    assert_eq!(
        load_started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap(),
        "host"
    );
    let load_started = futures::executor::block_on(load_responses.next()).unwrap();
    clients.update(&mut cx, |state, _| state.apply(load_started));

    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut("s")
        .unwrap()
        .status
        .unread = false;
    window
        .update(&mut cx, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 2);
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "s", "status": "idle", "unread": false}
        }),
    );
    release_load.send(()).unwrap();
    load_worker.join().unwrap();
    while let Ok(update) = load_responses.try_recv() {
        clients.update(&mut cx, |state, _| state.apply(update));
    }
    cx.run_until_parked();
    assert!(
        !clients.read_with(&cx, |state, _| state.overviews["host"].sessions["s"]
            .status
            .unread)
    );
    window
        .read_with(&cx, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
        })
        .unwrap();

    // Staying on `remote-tab` while Runner is unfocused leaves a new completion unread
    // until the window becomes active; once active, passive status pushes auto-ack too.
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.deactivate_window();
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "s", "status": "idle", "unread": true}
        }),
    );
    visual.run_until_parked();
    assert!(
        clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s"]
            .status
            .unread)
    );
    assert_eq!(fake.request_count("markViewed"), 2);

    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 3);
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "s", "status": "idle", "unread": false}
        }),
    );
    visual.run_until_parked();
    assert!(
        !clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s"]
            .status
            .unread)
    );

    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "s", "status": "idle", "unread": true}
        }),
    );
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 4);
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "s", "status": "idle", "unread": false}
        }),
    );
    visual.run_until_parked();
    assert!(
        !clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s"]
            .status
            .unread)
    );

    // Switching away before a later turn completes keeps the green dot lit.
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "s", "status": "idle", "unread": true}
        }),
    );
    visual.run_until_parked();
    window
        .read_with(&visual, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::Unread));
        })
        .unwrap();
}

#[test]
fn remote_focus_pane_and_take_control_mark_viewed_without_sync_spam() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut features = fake.features.lock().unwrap();
        if !features.iter().any(|feature| feature == "markViewed") {
            features.push("markViewed".into());
        }
    }
    let data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Remote project"}],
        "tabs": [{
            "id": "split-tab",
            "project": "p",
            "name": "Split tab",
            "pinned": true,
            "panes": {
                "split": "row",
                "sizes": [0.5, 0.5],
                "a": {"session": "a"},
                "b": {"session": "b"}
            },
            "shells": []
        }],
        "missions": [],
        "sessions": {
            "a": {"kind": "chat", "title": "Pane A", "runtime": "codex", "status": "idle", "unread": false},
            "b": {"kind": "chat", "title": "Pane B", "runtime": "codex", "status": "idle", "unread": false}
        }
    }))
    .unwrap();
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-focus-and-epoch");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    // Unfocused window: `b` completes -> focusing `pane-b` sends `markViewed`.
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "b", "status": "idle", "unread": true}
        }),
    );
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _window, cx| {
            let pane_b = root.front_page_layout().unwrap().root.leaves()[1]
                .id
                .clone();
            root.focus_pane(&pane_b, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 1);
    assert!(
        !clients.read_with(&cx, |state, _| state.overviews["host"].sessions["b"]
            .status
            .unread)
    );

    // Taking remote control while unread on a running chat also sends `markViewed`.
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "a", "status": "idle", "unread": true}
        }),
    );
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _window, cx| {
            root.remote_client.take_remote_control("a", cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 2);
    assert!(
        !clients.read_with(&cx, |state, _| state.overviews["host"].sessions["a"]
            .status
            .unread)
    );

    // After a failed reconciliation, passive `sync_remote_state` deduplicates per `(session,
    // status_epoch)` across `remote/latency` ticks until a newer push arrives.
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    fake.queue_result("markViewed", Err(ClientError::msg("transient failure")));
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "a", "status": "idle", "unread": true}
        }),
    );
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 3);

    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "host", "ms": 25}),
    );
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 3);

    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "a", "status": "idle", "unread": true}
        }),
    );
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 4);
    assert!(
        !clients.read_with(&visual, |state, _| state.overviews["host"].sessions["a"]
            .status
            .unread)
    );
}

#[test]
fn remote_delayed_mark_viewed_preserves_newer_unread_without_intermediate_clear() {
    use crate::surfaces::sidebar::AttentionState;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut features = fake.features.lock().unwrap();
        if !features.iter().any(|feature| feature == "markViewed") {
            features.push("markViewed".into());
        }
    }
    let data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Remote project"}],
        "tabs": [
            {"id": "other-tab", "project": "p", "name": "Other tab", "pinned": true, "panes": {"session": "other"}, "shells": []},
            {"id": "tab-status", "project": "p", "name": "Status tab", "pinned": true, "panes": {"session": "s1"}, "shells": []},
            {"id": "tab-overview", "project": "p", "name": "Overview tab", "pinned": true, "panes": {"session": "s2"}, "shells": []},
            {"id": "tab-load", "project": "p", "name": "Load tab", "pinned": true, "panes": {"session": "s3"}, "shells": []}
        ],
        "missions": [],
        "sessions": {
            "other": {"kind": "chat", "title": "Other", "runtime": "shell", "status": "idle", "unread": false},
            "s1": {"kind": "chat", "title": "Status session", "runtime": "codex", "status": "idle", "unread": true},
            "s2": {"kind": "chat", "title": "Overview event session", "runtime": "codex", "status": "idle", "unread": true},
            "s3": {"kind": "chat", "title": "Load overview session", "runtime": "codex", "status": "idle", "unread": true}
        }
    }))
    .unwrap();
    fake.set_overview(data.clone());

    let window = add_window(&mut cx, &store, temp.path(), "remote-delayed-ack-no-false");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    // 1) Status-push path: user opens `tab-status`, switches away while Turn 1 `markViewed` is in
    // flight, and receives a coalesced Turn 2 `unread: true` status push with NO preceding false.
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("tab-status".into()), cx);
        })
        .unwrap();
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
        })
        .unwrap();
    clients.update(&mut visual, |state, cx| {
        state.apply_event(ClientEvent {
            name: "remote/session-status".into(),
            payload: serde_json::json!({
                "computer": "host",
                "status": {"session": "s1", "status": "idle", "unread": true}
            }),
        });
        cx.notify();
    });
    visual.run_until_parked();
    assert!(
        clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s1"]
            .status
            .unread)
    );
    window
        .read_with(&visual, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("tab-status"), Some(&AttentionState::Unread));
        })
        .unwrap();

    // 2) `remote/overview` event path: user opens `tab-overview`, switches away while Turn 1
    // `markViewed` is in flight, and receives a Turn 2 `unread: true` overview with NO false.
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("tab-overview".into()), cx);
        })
        .unwrap();
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
        })
        .unwrap();
    clients.update(&mut visual, |state, cx| {
        state.apply_event(ClientEvent {
            name: "remote/overview".into(),
            payload: serde_json::json!({"computer": "host", "overview": data}),
        });
        cx.notify();
    });
    visual.run_until_parked();
    assert!(
        clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s2"]
            .status
            .unread)
    );
    window
        .read_with(&visual, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(
                attentions.get("tab-overview"),
                Some(&AttentionState::Unread)
            );
        })
        .unwrap();

    // 3) `Update::Overview` path: user opens `tab-load`, switches away while Turn 1 `markViewed`
    // is in flight, and an initial/reconnect `Update::Overview` arrives with `s3.unread == true`.
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("tab-load".into()), cx);
        })
        .unwrap();
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
        })
        .unwrap();
    clients.update(&mut visual, |state, cx| {
        state.apply(model::Update::LoadStarted("host".into(), 9));
        state.apply(model::Update::Overview("host".into(), 9, data.clone()));
        cx.notify();
    });
    visual.run_until_parked();
    assert!(
        clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s3"]
            .status
            .unread)
    );
    window
        .read_with(&visual, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("tab-load"), Some(&AttentionState::Unread));
        })
        .unwrap();
    assert_eq!(fake.request_count("markViewed"), 3);
}

#[test]
fn remote_coalesced_turn_completion_with_delayed_ack_preserves_unread() {
    use crate::surfaces::sidebar::AttentionState;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut features = fake.features.lock().unwrap();
        if !features.iter().any(|feature| feature == "markViewed") {
            features.push("markViewed".into());
        }
    }
    let data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Remote project"}],
        "tabs": [
            {"id": "other-tab", "project": "p", "name": "Other tab", "pinned": true, "panes": {"session": "other"}, "shells": []},
            {"id": "remote-tab", "project": "p", "name": "Remote Codex", "pinned": true, "panes": {"session": "s"}, "shells": []}
        ],
        "missions": [],
        "sessions": {
            "other": {"kind": "chat", "title": "Other", "runtime": "codex", "status": "idle", "unread": false},
            "s": {"kind": "chat", "title": "Codex", "runtime": "codex", "status": "idle", "unread": false}
        }
    }))
    .unwrap();
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-coalesced-unread");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    let coalesced_calls = Arc::new(AtomicUsize::new(0));
    let hook_calls = coalesced_calls.clone();
    *fake.on_mark_viewed.lock().unwrap() = Some(Box::new(move |fake, session| {
        let cleared = hook_calls.fetch_add(1, Ordering::SeqCst) > 0;
        fake.overview
            .lock()
            .unwrap()
            .sessions
            .get_mut(session)
            .unwrap()
            .status
            .unread = !cleared;
    }));
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut("s")
        .unwrap()
        .status
        .unread = true;
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "s", "status": "idle", "unread": true}
        }),
    );
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 0);

    // User selects `remote-tab` (Turn 1 `markViewed` dispatched) and navigates away to
    // `other-tab` before its ack completes. Zero host status/overview pushes arrive (modeling
    // a fast Turn 1 clear -> busy -> Turn 2 `idle+unread=true` cycle coalesced away on host).
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx);
        })
        .unwrap();
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("other-tab".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();

    assert_eq!(fake.request_count("markViewed"), 1);
    assert!(
        clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s"]
            .status
            .unread)
    );
    window
        .read_with(&visual, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::Unread));
        })
        .unwrap();

    // Switching back to `remote-tab` even with unchanged `status_epoch` still sends a fresh
    // `markViewed`, and post-ack reconciliation clears the dot without an unsolicited push.
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 2);
    assert!(
        !clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s"]
            .status
            .unread)
    );
    window
        .read_with(&visual, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
        })
        .unwrap();
}

#[test]
fn remote_coalesced_turn_completion_while_visible_acknowledges_turn_two() {
    use crate::surfaces::sidebar::AttentionState;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut features = fake.features.lock().unwrap();
        if !features.iter().any(|feature| feature == "markViewed") {
            features.push("markViewed".into());
        }
    }
    let data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Remote project"}],
        "tabs": [
            {"id": "remote-tab", "project": "p", "name": "Remote Codex", "pinned": true, "panes": {"session": "s"}, "shells": []}
        ],
        "missions": [],
        "sessions": {
            "s": {"kind": "chat", "title": "Codex", "runtime": "codex", "status": "idle", "unread": false}
        }
    }))
    .unwrap();
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-coalesced-visible");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 0);

    // Call 1 models Turn 1 clear -> busy -> Turn 2 `idle+unread=true` with zero host pushes;
    // Call 2 clears Turn 2 while the user stays active on `remote-tab`.
    let calls = Arc::new(AtomicUsize::new(0));
    let hook_calls = calls.clone();
    *fake.on_mark_viewed.lock().unwrap() = Some(Box::new(move |fake, session| {
        let cleared = hook_calls.fetch_add(1, Ordering::SeqCst) > 0;
        fake.overview
            .lock()
            .unwrap()
            .sessions
            .get_mut(session)
            .unwrap()
            .status
            .unread = !cleared;
    }));
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut("s")
        .unwrap()
        .status
        .unread = true;
    fake.emit(
        "remote/session-status",
        serde_json::json!({
            "computer": "host",
            "status": {"session": "s", "status": "idle", "unread": true}
        }),
    );
    visual.run_until_parked();

    assert_eq!(fake.request_count("markViewed"), 2);
    assert!(
        !clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s"]
            .status
            .unread)
    );
    window
        .read_with(&visual, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
        })
        .unwrap();
}

#[test]
fn remote_unread_push_while_mark_viewed_pending_retries_after_completion() {
    use crate::surfaces::sidebar::AttentionState;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut features = fake.features.lock().unwrap();
        if !features.iter().any(|feature| feature == "markViewed") {
            features.push("markViewed".into());
        }
    }
    let data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Remote project"}],
        "tabs": [
            {"id": "remote-tab", "project": "p", "name": "Remote Codex", "pinned": true, "panes": {"session": "s"}, "shells": []},
            {"id": "other-tab", "project": "p", "name": "Other tab", "pinned": true, "panes": {"session": "other"}, "shells": []}
        ],
        "missions": [],
        "sessions": {
            "s": {"kind": "chat", "title": "Codex", "runtime": "codex", "status": "idle", "unread": false},
            "other": {"kind": "chat", "title": "Other", "runtime": "codex", "status": "idle", "unread": false}
        }
    }))
    .unwrap();
    fake.set_overview(data.clone());

    let window = add_window(&mut cx, &store, temp.path(), "remote-pending-retry");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    window
        .update(&mut visual, |root, _window, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 0);

    let calls = Arc::new(AtomicUsize::new(0));
    let hook_calls = calls.clone();
    *fake.on_mark_viewed.lock().unwrap() = Some(Box::new(move |fake, session| {
        let cleared = hook_calls.fetch_add(1, Ordering::SeqCst) > 0;
        fake.overview
            .lock()
            .unwrap()
            .sessions
            .get_mut(session)
            .unwrap()
            .status
            .unread = !cleared;
    }));

    // Dispatch Turn 1 `markViewed` so `"mark-viewed:s"` enters `actions_pending`.
    fake.overview
        .lock()
        .unwrap()
        .sessions
        .get_mut("s")
        .unwrap()
        .status
        .unread = true;
    clients.update(&mut visual, |state, cx| {
        state.apply_event(ClientEvent {
            name: "remote/session-status".into(),
            payload: serde_json::json!({
                "computer": "host",
                "status": {"session": "s", "status": "idle", "unread": true}
            }),
        });
        cx.notify();
    });
    window
        .update(&mut visual, |root, _window, cx| {
            root.sync_remote_state(cx);
            assert!(root
                .remote_client
                .workspace
                .as_ref()
                .unwrap()
                .actions_pending
                .contains("mark-viewed:s"));
        })
        .unwrap();

    // While Turn 1 is still pending in `actions_pending`, a newer Turn 2 push arrives and hits
    // the `prepare_action` pending guard. Settling with ZERO extra status/latency events
    // must immediately retry `markViewed` for Turn 2 and clear it.
    clients.update(&mut visual, |state, cx| {
        state.apply_event(ClientEvent {
            name: "remote/session-status".into(),
            payload: serde_json::json!({
                "computer": "host",
                "status": {"session": "s", "status": "idle", "unread": true}
            }),
        });
        cx.notify();
    });
    window
        .update(&mut visual, |root, _window, cx| {
            root.sync_remote_state(cx);
            assert!(root
                .remote_client
                .workspace
                .as_ref()
                .unwrap()
                .actions_pending
                .contains("mark-viewed:s"));
        })
        .unwrap();
    visual.run_until_parked();

    assert_eq!(fake.request_count("markViewed"), 2);
    assert!(
        !clients.read_with(&visual, |state, _| state.overviews["host"].sessions["s"]
            .status
            .unread)
    );
    window
        .read_with(&visual, |root, cx| {
            let attentions = root.front_page_sidebar().read(cx).remote_row_attentions(cx);
            assert_eq!(attentions.get("remote-tab"), Some(&AttentionState::None));
        })
        .unwrap();

    // Direct race check on `reconcile_session_overview`:
    // 1) A pre-Turn-2 `unread: false` overview cannot clobber a push that arrived after overview began.
    clients.update(&mut visual, |state, cx| {
        let epoch_at_start = state.session_status_epoch("host", "s");
        let load_gen = state.begin_reconcile_load("host");
        state.apply_event(ClientEvent {
            name: "remote/session-status".into(),
            payload: serde_json::json!({
                "computer": "host",
                "status": {"session": "s", "status": "idle", "unread": true}
            }),
        });
        state.reconcile_session_overview("host", load_gen, "s", epoch_at_start, data.clone(), cx);
        assert!(state.overviews["host"].sessions["s"].status.unread);
    });

    // 2) An unrelated push for `other` while `s`'s overview is in flight still lets `s` reconcile
    // to `unread: false` without losing `other`'s `unread: true`.
    clients.update(&mut visual, |state, cx| {
        let epoch_s = state.session_status_epoch("host", "s");
        let load_gen = state.begin_reconcile_load("host");
        state.apply_event(ClientEvent {
            name: "remote/session-status".into(),
            payload: serde_json::json!({
                "computer": "host",
                "status": {"session": "other", "status": "idle", "unread": true}
            }),
        });
        state.reconcile_session_overview("host", load_gen, "s", epoch_s, data.clone(), cx);
        assert!(!state.overviews["host"].sessions["s"].status.unread);
        assert!(state.overviews["host"].sessions["other"].status.unread);
    });

    // 3) A competing `LoadStarted` while `R` is in flight forces `R` through the per-session
    // fallback; delivering stale `L` afterward (with no intervening status push) must not
    // overwrite `R`'s reconciled status.
    clients.update(&mut visual, |state, cx| {
        let epoch_s = state.session_status_epoch("host", "s");
        let r_gen = state.begin_reconcile_load("host");
        state.apply(model::Update::LoadStarted("host".into(), 42));
        let mut r_overview = data.clone();
        r_overview.sessions.get_mut("s").unwrap().status.unread = true;
        state.reconcile_session_overview("host", r_gen, "s", epoch_s, r_overview, cx);
        assert!(state.overviews["host"].sessions["s"].status.unread);
        state.apply(model::Update::Overview("host".into(), 42, data.clone()));
        assert!(state.overviews["host"].sessions["s"].status.unread);
    });
}

#[test]
fn free_remote_terminal_auto_takes_once_per_uncontrolled_episode_and_never_steals_when_held() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    *fake.controller.lock().unwrap() = TerminalController::None;
    fake.fail_claim.store(true, Ordering::SeqCst);

    let window = add_window(&mut cx, &store, temp.path(), "free-auto-take");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    // Auto-claim uses `remote_claim_control` (`IfFree`), never force `remote_take_control`.
    // When the claim fails, a control-failed error toast appears (never the retired strip) and
    // passive syncs do not loop.
    assert_eq!(fake.claims.lock().unwrap().len(), 1);
    assert!(fake.takes.lock().unwrap().is_empty());
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual.debug_bounds("CONTROL_BAR").is_none());
    assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
    assert!(visual.debug_bounds("TOAST_ACTION").is_some());
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.workspace().unwrap().terminals["s"].control_failed);
            assert_eq!(
                root.toasts.active().map(|toast| toast.message.as_str()),
                Some(crate::i18n::text("client.take_control_failed"))
            );
        })
        .unwrap();
    window
        .update(&mut visual, |root, _, cx| root.sync_remote_state(cx))
        .unwrap();
    visual.run_until_parked();
    assert_eq!(fake.claims.lock().unwrap().len(), 1);
    assert!(fake.takes.lock().unwrap().is_empty());

    // Manual retry via **Take control** is the only path that sends force `remote_take_control`.
    fake.fail_claim.store(false, Ordering::SeqCst);
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client.take_remote_control("s", cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(fake.takes.lock().unwrap().len(), 1);

    fake.frame_entries.lock().unwrap()[0].recv().unwrap();
    let mirror = window
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal
                .clone()
        })
        .unwrap();
    let (cols, rows) = mirror.size();
    *fake.controller.lock().unwrap() = TerminalController::Desktop;
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        }))
        .unwrap();
    for _ in 0..200 {
        visual.run_until_parked();
        visual
            .executor()
            .advance_clock(std::time::Duration::from_millis(4));
        visual.run_until_parked();
        let settled = mirror.control().desktop()
            && window
                .read_with(&visual, |root, _| {
                    !root.remote_client.workspace().unwrap().terminals["s"].auto_taken
                })
                .unwrap();
        if settled {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(mirror.control().desktop());
    assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    assert!(visual.debug_bounds("CONTROL_BAR").is_none());
    window
        .read_with(&visual, |root, _| {
            assert!(!root.remote_client.workspace().unwrap().terminals["s"].control_failed);
        })
        .unwrap();

    // Deterministic race: client observes `None` and queues automatic `IfFree` claim, but before
    // the request applies on the host, `HostDesktop` or another `Browser` takes ownership.
    for winner in [
        TerminalController::HostDesktop,
        TerminalController::Browser {
            channel: 0,
            name: "Other laptop".into(),
        },
    ] {
        let claims_before = fake.claims.lock().unwrap().len();
        let hook_winner = winner.clone();
        *fake.on_claim.lock().unwrap() = Some(Box::new(move |fake| {
            *fake.controller.lock().unwrap() = hook_winner.clone();
        }));
        *fake.controller.lock().unwrap() = TerminalController::None;
        fake.frame_senders.lock().unwrap()[0]
            .send(Ok(TerminalFrame::Resized {
                seq: fake.next_seq(),
                cols,
                rows,
                cell_width: 0,
                cell_height: 0,
                controller: TerminalController::None,
            }))
            .unwrap();
        for _ in 0..200 {
            visual.run_until_parked();
            visual
                .executor()
                .advance_clock(std::time::Duration::from_millis(4));
            visual.run_until_parked();
            if fake.claims.lock().unwrap().len() > claims_before
                && mirror.control().controller == winner
                && visual.debug_bounds("CONTROL_BAR").is_some()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(fake.claims.lock().unwrap().len(), claims_before + 1);
        assert_eq!(fake.controller.lock().unwrap().clone(), winner);
        assert_eq!(fake.takes.lock().unwrap().len(), 1);
        assert!(visual.debug_bounds("CONTROL_BAR").is_some());
        window
            .read_with(&visual, |root, cx| {
                assert!(!root.session_is_interactive("s", cx));
            })
            .unwrap();
    }

    // Another client disconnecting returns the terminal to `None` with no contender: auto-claim
    // succeeds via `IfFree` without sending force `remote_take_control`.
    let claims_before = fake.claims.lock().unwrap().len();
    *fake.controller.lock().unwrap() = TerminalController::None;
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::None,
        }))
        .unwrap();
    for _ in 0..200 {
        visual.run_until_parked();
        visual
            .executor()
            .advance_clock(std::time::Duration::from_millis(4));
        visual.run_until_parked();
        if fake.claims.lock().unwrap().len() > claims_before
            && mirror.control().desktop()
            && visual.debug_bounds("CONTROL_BAR").is_none()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    visual.run_until_parked();
    assert_eq!(fake.claims.lock().unwrap().len(), claims_before + 1);
    assert_eq!(fake.takes.lock().unwrap().len(), 1);
    assert!(mirror.control().desktop());
    assert!(visual.debug_bounds("CONTROL_BAR").is_none());
}

#[test]
fn duplicate_remote_chat_across_windows_arbitrates_ownership_and_transfers_on_focus() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut features = fake.features.lock().unwrap();
        if !features.iter().any(|feature| feature == "markViewed") {
            features.push("markViewed".into());
        }
    }
    *fake.on_mark_viewed.lock().unwrap() = Some(Box::new(|fake, session| {
        if let Some(entry) = fake.overview.lock().unwrap().sessions.get_mut(session) {
            entry.status.unread = false;
        }
    }));
    fake.computers.lock().unwrap().push(Computer {
        id: "host-b".into(),
        name: "Office".into(),
        online: true,
        paired: true,
        fingerprint: "host-b-key".into(),
        ..Default::default()
    });
    store.update(&mut cx, |store, cx| {
        store
            .remote_clients
            .update(cx, |state, cx| state.refresh(cx));
    });
    cx.run_until_parked();

    let primary = add_window(&mut cx, &store, temp.path(), "remote-dup-primary");
    let secondary = add_window(&mut cx, &store, temp.path(), "remote-dup-secondary");
    let other_host = add_window(&mut cx, &store, temp.path(), "remote-other-host");

    primary.update(&mut cx, choose_host).unwrap();
    secondary.update(&mut cx, choose_host).unwrap();
    other_host
        .update(&mut cx, |root, window, cx| {
            let office = computers()
                .into_iter()
                .chain([Computer {
                    id: "host-b".into(),
                    name: "Office".into(),
                    online: true,
                    paired: true,
                    fingerprint: "host-b-key".into(),
                    ..Default::default()
                }])
                .find(|c| c.id == "host-b")
                .unwrap();
            root.choose_computer(office, false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    let wait_strictly_later_focus =
        |store: &Entity<AppStore>, visual: &VisualTestContext, label: &str| {
            let prev = store.read_with(visual, |store, _| {
                store
                    .test_core
                    .windows
                    .snapshot()
                    .into_iter()
                    .find(|entry| entry.label == label)
                    .map(|entry| entry.focused_at)
            });
            if let Some(prev) = prev {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
                while chrono::Utc::now() <= prev {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "clock failed to advance past previous focus timestamp for {label}"
                    );
                    std::thread::yield_now();
                }
            }
        };
    let wait_interactive_and_focused =
        |handle: gpui::WindowHandle<NativeRoot>, visual: &mut VisualTestContext, label: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                visual.run_until_parked();
                if let Some(terminal) = handle
                    .read_with(visual, |root, _| {
                        root.remote_client
                            .workspace()
                            .and_then(|ws| ws.terminals.get("s"))
                            .map(|pane| pane.attachment.terminal.clone())
                    })
                    .unwrap()
                {
                    terminal.flush();
                }
                visual.run_until_parked();
                visual
                    .executor()
                    .advance_clock(std::time::Duration::from_millis(4));
                visual.run_until_parked();
                let ready = handle
                    .update(visual, |root, window, cx| {
                        root.session_is_interactive("s", cx)
                            && root
                                .remote_client
                                .workspace()
                                .and_then(|ws| ws.terminals.get("s"))
                                .is_some_and(|pane| {
                                    pane.last_label.2.desktop()
                                        && pane.attachment.terminal_focus.is_focused(window)
                                })
                    })
                    .unwrap();
                if ready {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{label} must reach interactive rendered + focused state"
                );
                std::thread::yield_now();
            }
        };

    let mut vis_other = VisualTestContext::from_window(other_host.into(), &cx);
    vis_other.update(|window, _| window.activate_window());
    vis_other.run_until_parked();

    let mut vis_secondary = VisualTestContext::from_window(secondary.into(), &cx);
    vis_secondary.update(|window, _| window.activate_window());
    vis_secondary.run_until_parked();

    wait_strictly_later_focus(&store, &vis_secondary, "remote-dup-secondary");
    let mut vis_primary = VisualTestContext::from_window(primary.into(), &cx);
    vis_primary.update(|window, _| window.activate_window());
    vis_primary.run_until_parked();
    vis_secondary.deactivate_window();
    vis_secondary.run_until_parked();
    vis_other.deactivate_window();
    vis_other.run_until_parked();

    // `primary` owns `("host", "s")`; `secondary` attaches passively and renders `CONTROL_BAR`;
    // `other_host` on `("host-b", "s")` is unaffected and remains primary for its own computer.
    assert!(vis_primary.debug_bounds("CONTROL_BAR").is_none());
    assert!(vis_secondary.debug_bounds("CONTROL_BAR").is_some());
    assert!(vis_secondary
        .debug_bounds("CONTROL_BAR_FOCUS_WINDOW")
        .is_some());
    assert!(vis_other.debug_bounds("CONTROL_BAR").is_none());

    primary
        .update(&mut vis_primary, |root, window, cx| {
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
            assert!(root.session_is_interactive("s", cx));
            root.remote_client.focus_remote_terminal("s", window, cx);
        })
        .unwrap();
    secondary
        .read_with(&vis_secondary, |root, cx| {
            let pane = root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .get("s")
                .expect("secondary keeps live passive mirror attached");
            assert!(pane.transport.is_passive());
            assert!(!root.session_is_interactive("s", cx));
        })
        .unwrap();

    fake.input.lock().unwrap().clear();
    vis_primary.simulate_keystrokes("a");
    vis_primary.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:s".into(), b"a".to_vec())]
    );

    // Secondary actions (`stop_chat`, `fork_chat`, `mark_remote_sessions_viewed`) are no-ops.
    fake.action_requests.lock().unwrap().clear();
    secondary
        .update(&mut vis_secondary, |root, window, cx| {
            root.stop_chat("s", window, cx);
            root.fork_chat("s", window, cx);
            root.remote_client.mark_remote_sessions_viewed(cx);
            assert!(root.chat_lifecycle.fork_confirm.is_none());
        })
        .unwrap();
    vis_secondary.run_until_parked();
    assert!(fake.action_requests.lock().unwrap().is_empty());

    // Merely OS-focusing `secondary` does NOT steal ownership from `primary`.
    wait_strictly_later_focus(&store, &vis_primary, "remote-dup-primary");
    vis_primary.deactivate_window();
    vis_primary.run_until_parked();
    vis_secondary.update(|window, _| window.activate_window());
    vis_secondary.run_until_parked();
    vis_primary.run_until_parked();
    assert!(
        vis_primary.debug_bounds("CONTROL_BAR").is_none(),
        "OS focus must not steal ownership from primary"
    );
    assert!(
        vis_secondary.debug_bounds("CONTROL_BAR").is_some(),
        "secondary stays passive on OS focus alone"
    );

    // Explicitly clicking Take control on `secondary` transfers ownership cleanly and locks out `primary`.
    let take_btn = vis_secondary
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("Take control button");
    vis_secondary.simulate_click(take_btn.center(), Default::default());
    wait_interactive_and_focused(secondary, &mut vis_secondary, "secondary");
    vis_primary.run_until_parked();

    assert!(vis_secondary.debug_bounds("CONTROL_BAR").is_none());
    assert!(vis_primary.debug_bounds("CONTROL_BAR").is_some());
    fake.input.lock().unwrap().clear();
    vis_secondary.simulate_keystrokes("b");
    vis_primary.simulate_keystrokes("x");
    vis_secondary.run_until_parked();
    vis_primary.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:s".into(), b"b".to_vec())]
    );

    // Explicitly clicking Take control on `primary` transfers ownership back cleanly.
    let take_btn = vis_primary
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("Take control button on primary");
    vis_primary.simulate_click(take_btn.center(), Default::default());
    wait_interactive_and_focused(primary, &mut vis_primary, "primary");
    vis_secondary.run_until_parked();
    assert!(vis_primary.debug_bounds("CONTROL_BAR").is_none());
    assert!(vis_secondary.debug_bounds("CONTROL_BAR").is_some());
    fake.input.lock().unwrap().clear();
    vis_primary.simulate_keystrokes("c");
    vis_secondary.simulate_keystrokes("y");
    vis_primary.run_until_parked();
    vis_secondary.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:s".into(), b"c".to_vec())]
    );

    // If another control holds focus in `secondary` when `primary` navigates away to a mission,
    // `secondary` auto-promotes without stealing focus from that control, and `primary` reports
    // `Subject::RemoteMission`.
    let other_control = vis_secondary.update(|window, cx| {
        let handle = cx.focus_handle();
        handle.focus(window, cx);
        handle
    });
    primary
        .update(&mut vis_primary, |root, _, cx| {
            root.select_remote_item(workspace::Item::Mission("remote-mission".into()), cx);
            assert_eq!(
                root.current_subjects(),
                vec![runner_core::protocol::window::Subject::RemoteMission {
                    computer: "host".into(),
                    mission: "remote-mission".into(),
                }]
            );
        })
        .unwrap();
    vis_primary.run_until_parked();
    vis_secondary.run_until_parked();
    assert!(vis_secondary.debug_bounds("CONTROL_BAR").is_none());
    secondary
        .read_with(&vis_secondary, |root, _| {
            let pane = root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .get("s")
                .unwrap();
            assert!(!pane.transport.is_passive());
        })
        .unwrap();
    vis_secondary.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(other_control));
    });
}

#[test]
fn host_split_after_take_back_attaches_new_panes_with_if_free_and_preserves_host_ownership() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let window = add_window(&mut cx, &store, temp.path(), "host-split-after-take-back");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    assert_eq!(fake.attaches.lock().unwrap().len(), 1);
    assert!(fake.attaches.lock().unwrap()[0].take_control);

    fake.frame_entries.lock().unwrap()[0].recv().unwrap();
    let mirror = window
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal
                .clone()
        })
        .unwrap();
    assert!(mirror.control().desktop());
    let (cols, rows) = mirror.size();
    fake.takes.lock().unwrap().clear();
    fake.claims.lock().unwrap().clear();
    fake.input.lock().unwrap().clear();

    // 1. Stale-mirror race (`Host desktop`): `mirror` on `s` STILL says `Desktop`/`You` (its
    // ownership frame has not arrived yet), while the host has already taken control back and
    // pushed a Split Right `Overview` adding `s2`. `s2` must attach with `IfFree` (`take_control:
    // false`) and never steal the tab back.
    let host_owner = TerminalController::HostDesktop;
    *fake.controller.lock().unwrap() = host_owner.clone();
    let mut data = fake.overview.lock().unwrap().clone();
    let mut shell = data.sessions["s"].clone();
    shell.title = "zsh".into();
    shell.runtime = Some("shell".into());
    data.sessions.insert("s2".into(), shell.clone());
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "column",
        "sizes": [0.5, 0.5],
        "a": { "session": "s" },
        "b": { "session": "s2" }
    }))
    .unwrap();
    fake.set_overview(data.clone());
    visual.run_until_parked();

    let s2_attach = fake
        .attaches
        .lock()
        .unwrap()
        .iter()
        .find(|item| item.session == "s2")
        .cloned()
        .expect("s2 should attach with IfFree");
    assert!(!s2_attach.take_control);
    assert!(fake.takes.lock().unwrap().is_empty());
    assert!(fake.claims.lock().unwrap().is_empty());
    assert_eq!(fake.controller.lock().unwrap().clone(), host_owner);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.session_is_interactive("s2", cx));
        })
        .unwrap();

    // Delayed ownership frame for `s` now arrives: both panes show taken-back and reject input.
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: host_owner.clone(),
        }))
        .unwrap();
    for _ in 0..200 {
        visual.run_until_parked();
        visual
            .executor()
            .advance_clock(std::time::Duration::from_millis(4));
        visual.run_until_parked();
        if mirror.control().controller == host_owner && visual.debug_bounds("CONTROL_BAR").is_some()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.session_is_interactive("s", cx));
            assert!(!root.session_is_interactive("s2", cx));
        })
        .unwrap();
    visual.simulate_keystrokes("x");
    visual.run_until_parked();
    assert!(fake.input.lock().unwrap().is_empty());

    // 2. Stale-mirror race (`Other laptop` Browser): make `s` report `Desktop` locally while the
    // host has already transferred control to another Browser client and split down (`s3`).
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        }))
        .unwrap();
    for _ in 0..200 {
        visual.run_until_parked();
        visual
            .executor()
            .advance_clock(std::time::Duration::from_millis(4));
        visual.run_until_parked();
        if mirror.control().desktop() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let other_browser = TerminalController::Browser {
        channel: 0,
        name: "Other laptop".into(),
    };
    *fake.controller.lock().unwrap() = other_browser.clone();
    data.sessions.insert("s3".into(), shell.clone());
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "column",
        "sizes": [0.5, 0.5],
        "a": {
            "split": "row",
            "sizes": [0.5, 0.5],
            "a": { "session": "s" },
            "b": { "session": "s3" }
        },
        "b": { "session": "s2" }
    }))
    .unwrap();
    fake.set_overview(data.clone());
    visual.run_until_parked();

    let s3_attach = fake
        .attaches
        .lock()
        .unwrap()
        .iter()
        .find(|item| item.session == "s3")
        .cloned()
        .expect("s3 should attach with IfFree");
    assert!(!s3_attach.take_control);
    assert!(fake.takes.lock().unwrap().is_empty());
    assert!(fake.claims.lock().unwrap().is_empty());
    assert_eq!(fake.controller.lock().unwrap().clone(), other_browser);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.session_is_interactive("s3", cx));
        })
        .unwrap();

    // 3. Passive split growth when THIS client owns the tab (`Desktop`/`You`) stays usable with `IfFree`.
    *fake.controller.lock().unwrap() = TerminalController::Desktop;
    data.sessions.insert("s4".into(), shell.clone());
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "column",
        "sizes": [0.5, 0.5],
        "a": {
            "split": "row",
            "sizes": [0.5, 0.5],
            "a": { "session": "s" },
            "b": { "session": "s3" }
        },
        "b": {
            "split": "row",
            "sizes": [0.5, 0.5],
            "a": { "session": "s2" },
            "b": { "session": "s4" }
        }
    }))
    .unwrap();
    fake.set_overview(data.clone());
    visual.run_until_parked();

    let s4_attach = fake
        .attaches
        .lock()
        .unwrap()
        .iter()
        .find(|item| item.session == "s4")
        .cloned()
        .expect("s4 should attach with IfFree");
    assert!(!s4_attach.take_control);
    assert!(fake.takes.lock().unwrap().is_empty());
    window
        .read_with(&visual, |root, cx| {
            assert!(root.session_is_interactive("s4", cx));
        })
        .unwrap();

    // 4. Passive split growth when free (`Controller::None`) attaches with `IfFree` and auto-claims.
    *fake.controller.lock().unwrap() = TerminalController::None;
    let claims_before = fake.claims.lock().unwrap().len();
    data.sessions.insert("s5".into(), shell);
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "column",
        "sizes": [0.5, 0.5],
        "a": { "session": "s" },
        "b": { "session": "s5" }
    }))
    .unwrap();
    fake.set_overview(data);
    for _ in 0..200 {
        visual.run_until_parked();
        visual
            .executor()
            .advance_clock(std::time::Duration::from_millis(4));
        visual.run_until_parked();
        let ready = window
            .read_with(&visual, |root, cx| root.session_is_interactive("s5", cx))
            .unwrap();
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let s5_attach = fake
        .attaches
        .lock()
        .unwrap()
        .iter()
        .find(|item| item.session == "s5")
        .cloned()
        .expect("s5 should attach with IfFree");
    assert!(!s5_attach.take_control);
    assert_eq!(fake.claims.lock().unwrap().len(), claims_before + 1);
    assert!(fake.takes.lock().unwrap().is_empty());
    window
        .read_with(&visual, |root, cx| {
            assert!(root.session_is_interactive("s5", cx));
        })
        .unwrap();
}

fn wait_until(
    visual: &mut VisualTestContext,
    label: &str,
    mut pred: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        visual.run_until_parked();
        if pred(visual) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {label}"
        );
        std::thread::yield_now();
    }
}

#[test]
fn settings_visit_keeps_remote_control_unread_and_restores_focus() {
    use gpui::FocusHandle;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.features.lock().unwrap().push("markViewed".into());
    *fake.on_mark_viewed.lock().unwrap() = Some(Box::new(|fake, session| {
        fake.overview
            .lock()
            .unwrap()
            .sessions
            .get_mut(session)
            .unwrap()
            .status
            .unread = false;
    }));

    let mut data = overview();
    let mut shell = data.sessions["s"].clone();
    shell.title = "zsh".into();
    shell.runtime = Some("shell".into());
    shell.status.status = Status::Working;
    shell.status.unread = false;
    data.sessions.get_mut("s").unwrap().status.status = Status::Working;
    data.sessions.get_mut("s").unwrap().status.unread = false;
    data.sessions.insert("s2".into(), shell);
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": { "session": "s" },
        "b": { "session": "s2" }
    }))
    .unwrap();
    fake.set_overview(data.clone());

    let window = add_window(&mut cx, &store, temp.path(), "settings-keep-control");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());

    wait_until(
        &mut visual,
        "split panes attached with desktop control",
        |visual| {
            window
                .read_with(visual, |root, _| {
                    root.remote_client.workspace().is_some_and(|remote| {
                        remote.terminals.contains_key("s")
                            && remote.terminals.contains_key("s2")
                            && remote.terminals["s"]
                                .attachment
                                .terminal
                                .control()
                                .desktop()
                            && remote.terminals["s2"]
                                .attachment
                                .terminal
                                .control()
                                .desktop()
                    })
                })
                .unwrap()
        },
    );
    wait_until(
        &mut visual,
        "focused pane s holds focus initially",
        |visual| {
            let focus = window
                .read_with(visual, |root, _| {
                    root.remote_client.workspace().unwrap().terminals["s"]
                        .attachment
                        .terminal_focus
                        .clone()
                })
                .unwrap();
            visual.update(|w, _| focus.is_focused(w))
        },
    );
    // Switch split selection away from the default first pane (`s`) to `s2` before Settings.
    let focus_s2: FocusHandle = window
        .update(&mut visual, |root, window, cx| {
            let pane_b = root.front_page_layout().unwrap().root.leaves()[1]
                .id
                .clone();
            root.focus_pane(&pane_b, cx);
            assert!(root.remote_client.focus_remote_terminal("s2", window, cx));
            root.remote_client.workspace().unwrap().terminals["s2"]
                .attachment
                .terminal_focus
                .clone()
        })
        .unwrap();
    wait_until(
        &mut visual,
        "non-default split pane s2 holds focus",
        |visual| visual.update(|w, _| focus_s2.is_focused(w)),
    );

    let (mirror_s, mirror_s2, sidebar_collapsed_before, sidebar_view_before) = window
        .read_with(&visual, |root, cx| {
            let remote = root.remote_client.workspace().unwrap();
            let sidebar = remote.sidebar.read(cx);
            (
                remote.terminals["s"].attachment.terminal.clone(),
                remote.terminals["s2"].attachment.terminal.clone(),
                remote.sidebar_collapsed,
                sidebar.sidebar_selection(cx),
            )
        })
        .unwrap();
    let attaches_before = fake.attaches.lock().unwrap().len();
    let takes_before = fake.takes.lock().unwrap().len();
    let claims_before = fake.claims.lock().unwrap().len();
    let cancels_before = fake.cancels.load(Ordering::SeqCst);
    let mark_viewed_before = fake.request_count("markViewed");

    let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
    visual.simulate_click(gear.center(), Default::default());
    visual.run_until_parked();

    assert!(visual.debug_bounds("SETTINGS_CHROME").is_some());
    assert!(visual.debug_bounds("SIDEBAR_HOST_BUTTON").is_none());

    window
        .update(&mut visual, |root, w, cx| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, crate::AppRoute::Settings);
            assert!(!root.remote_unobstructed());
            assert!(!root.front_page_has_islands());
            assert!(!root.front_page_is_chat());
            assert!(!root.launcher_page_visible());
            assert!(!root.can_auto_focus_remote_terminal(w, cx));
            let remote = root.remote_client.workspace().unwrap();
            assert!(Arc::ptr_eq(
                &mirror_s,
                &remote.terminals["s"].attachment.terminal
            ));
            assert!(Arc::ptr_eq(
                &mirror_s2,
                &remote.terminals["s2"].attachment.terminal
            ));
            assert!(!focus_s2.is_focused(w));
        })
        .unwrap();

    // Unread arrival while Settings covers the remote window must not acknowledge viewed.
    data.sessions.get_mut("s2").unwrap().status.unread = true;
    fake.set_overview(data.clone());
    visual.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), mark_viewed_before);

    // Keys and workspace actions inside Settings must not leak into the hidden remote panes.
    fake.input.lock().unwrap().clear();
    let action_requests_before = fake.action_requests.lock().unwrap().len();
    visual.simulate_keystrokes("hello");
    visual.dispatch_action(crate::ToggleSidebar);
    visual.dispatch_action(crate::SwitchSidebarView);
    visual.dispatch_action(crate::CommandPalette);
    visual.dispatch_action(crate::NewTab);
    visual.dispatch_action(crate::NewTerminal);
    visual.dispatch_action(crate::NewMission);
    visual.dispatch_action(crate::SelectTab1);
    visual.dispatch_action(crate::SplitPaneRight);
    visual.dispatch_action(crate::ToggleTerminalDrawer);
    visual.dispatch_action(crate::CloseTab);
    visual.run_until_parked();

    assert!(fake.input.lock().unwrap().is_empty());
    assert_eq!(
        fake.action_requests.lock().unwrap().len(),
        action_requests_before
    );
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(root.route, crate::AppRoute::Settings);
            assert!(!root.command_palette.read(cx).is_open());
            let remote = root.remote_client.workspace().unwrap();
            assert!(matches!(remote.active, Some(Item::Tab(ref id)) if id == "remote-tab"));
            let leaves = remote.layouts["remote-tab"].root.leaves();
            assert_eq!(leaves.len(), 2);
            assert_eq!(remote.sidebar_collapsed, sidebar_collapsed_before);
            assert_eq!(
                remote.sidebar.read(cx).sidebar_selection(cx),
                sidebar_view_before
            );
        })
        .unwrap();

    // Back returns directly to the live split tab, restores non-default `s2` focus, and marks viewed.
    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    wait_until(
        &mut visual,
        "return from settings restores non-default split pane focus",
        |visual| visual.update(|window, _| focus_s2.is_focused(window)),
    );

    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);
    assert_eq!(fake.attaches.lock().unwrap().len(), attaches_before);
    assert_eq!(fake.takes.lock().unwrap().len(), takes_before);
    assert_eq!(fake.claims.lock().unwrap().len(), claims_before);
    let mark_viewed = action_trace(&fake, "markViewed");
    assert_eq!(mark_viewed.len(), mark_viewed_before + 1);
    assert_eq!(mark_viewed.last().unwrap()["session"], "s2");
    window
        .read_with(&visual, |root, cx| {
            assert!(root.remote_client.is_active());
            assert_ne!(root.route, crate::AppRoute::Settings);
            assert_eq!(root.active_focused_session_id().as_deref(), Some("s2"));
            assert!(root.session_is_interactive("s", cx));
            assert!(root.session_is_interactive("s2", cx));
            let remote = root.remote_client.workspace().unwrap();
            assert!(Arc::ptr_eq(
                &mirror_s,
                &remote.terminals["s"].attachment.terminal
            ));
            assert!(Arc::ptr_eq(
                &mirror_s2,
                &remote.terminals["s2"].attachment.terminal
            ));
        })
        .unwrap();

    visual.simulate_keystrokes("z");
    visual.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:s2".into(), b"z".to_vec())]
    );

    // Command Palette on the remote workspace remains free of Settings (REMOTE-WS-04),
    // while Cmd+, / OpenSettings opens this computer's Settings and Escape returns directly to s2.
    visual.dispatch_action(crate::CommandPalette);
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            root.command_palette.update(cx, |palette, cx| {
                assert!(palette.is_open());
                assert!(!palette.contains_item("settings"));
                palette.dismiss_without_focus(cx);
            });
            root.focus_active_terminal(window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    visual.dispatch_action(crate::OpenSettings);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, crate::AppRoute::Settings);
        })
        .unwrap();
    fake.input.lock().unwrap().clear();
    visual.simulate_keystrokes("escape");
    wait_until(
        &mut visual,
        "escape from OpenSettings restores non-default split pane focus",
        |visual| visual.update(|window, _| focus_s2.is_focused(window)),
    );
    visual.simulate_keystrokes("x");
    visual.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:s2".into(), b"x".to_vec())]
    );
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);
    assert_eq!(fake.attaches.lock().unwrap().len(), attaches_before);
    assert_eq!(fake.takes.lock().unwrap().len(), takes_before);
    assert_eq!(fake.claims.lock().unwrap().len(), claims_before);

    // Host popup's "Remote access settings" opens this computer's Remote pane without dropping control.
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    visual.run_until_parked();
    let remote_settings = visual.debug_bounds("COMPUTER_PICKER_SETTINGS").unwrap();
    visual.simulate_click(remote_settings.center(), Default::default());
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, crate::AppRoute::Settings);
            assert_eq!(
                root.settings_page.pane,
                crate::surfaces::settings::page::SettingsPane::Remote
            );
            let remote = root.remote_client.workspace().unwrap();
            assert!(Arc::ptr_eq(
                &mirror_s,
                &remote.terminals["s"].attachment.terminal
            ));
            assert!(Arc::ptr_eq(
                &mirror_s2,
                &remote.terminals["s2"].attachment.terminal
            ));
        })
        .unwrap();
    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    wait_until(
        &mut visual,
        "return after Remote access settings restores s2 focus",
        |visual| visual.update(|window, _| focus_s2.is_focused(window)),
    );
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);
    assert_eq!(fake.attaches.lock().unwrap().len(), attaches_before);
    assert_eq!(fake.takes.lock().unwrap().len(), takes_before);
    assert_eq!(fake.claims.lock().unwrap().len(), claims_before);
}

#[test]
fn settings_visit_from_remote_mission_keeps_attachments_and_restores_focus() {
    use gpui::FocusHandle;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_missions(&fake);
    fake.features.lock().unwrap().push("markViewed".into());
    *fake.on_mark_viewed.lock().unwrap() = Some(Box::new(|fake, session| {
        fake.overview
            .lock()
            .unwrap()
            .sessions
            .get_mut(session)
            .unwrap()
            .status
            .unread = false;
    }));

    let mut data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [],
        "tabs": [{"id": "remote-tab", "project": null, "name": "Remote tab", "pinned": false, "panes": {"session": null}, "shells": []}],
        "missions": [{
            "id": "remote-mission",
            "project": null,
            "title": "Host mission",
            "crew": "Duo",
            "state": "running",
            "pinned": false,
            "members": [{"handle": "slot-0", "session": "member", "lead": true}],
            "asks": [],
            "shells": ["drawer-shell"]
        }],
        "sessions": {
            "member": {"kind": "missionSlot", "title": "Host member", "runtime": "codex", "cwd": "C:\\host\\work", "status": "working", "unread": false},
            "drawer-shell": {"kind": "shell", "title": "Host shell", "runtime": null, "cwd": "C:\\host\\work", "status": "working", "unread": false}
        }
    }))
    .unwrap();
    fake.set_overview(data.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !clients.read_with(&cx, |state, _| {
        state
            .overviews
            .get("host")
            .is_some_and(|overview| overview.sessions.contains_key("member"))
    }) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for host mission overview"
        );
        std::thread::yield_now();
        cx.run_until_parked();
    }

    let window = add_window(&mut cx, &store, temp.path(), "settings-remote-mission");
    window
        .update(&mut cx, |root, window, cx| {
            // Preserve a non-Chat local route in the background across the remote Settings visit.
            root.open_role_detail("role".into(), window, cx);
            assert_eq!(root.route, crate::AppRoute::RoleDetail("role".into()));
            choose_host(root, window, cx);
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();

    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Mission("remote-mission".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| ws.select_mission_session("member", window, cx));
        })
        .unwrap();

    wait_until(
        &mut visual,
        "remote mission session attached and focused",
        |visual| {
            let ready = window
                .read_with(visual, |root, _| {
                    root.remote_client.workspace().and_then(|remote| {
                        remote
                            .terminals
                            .get("member")
                            .filter(|pane| pane.attachment.terminal.control().desktop())
                            .map(|pane| pane.attachment.terminal_focus.clone())
                    })
                })
                .unwrap();
            ready.is_some_and(|focus| visual.update(|w, _| focus.is_focused(w)))
        },
    );

    let (mirror, focus_s): (_, FocusHandle) = window
        .read_with(&visual, |root, _| {
            let pane = &root.remote_client.workspace().unwrap().terminals["member"];
            (
                pane.attachment.terminal.clone(),
                pane.attachment.terminal_focus.clone(),
            )
        })
        .unwrap();
    let attaches_before = fake.attaches.lock().unwrap().len();
    let takes_before = fake.takes.lock().unwrap().len();
    let claims_before = fake.claims.lock().unwrap().len();
    let cancels_before = fake.cancels.load(Ordering::SeqCst);
    let mark_viewed_before = fake.request_count("markViewed");

    let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
    visual.simulate_click(gear.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SETTINGS_CHROME").is_some());

    // Unread mission update and deferred mission focus attempts must not leak while in Settings.
    data.sessions.get_mut("member").unwrap().status.unread = true;
    fake.set_overview(data.clone());
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| ws.focus_active_mission_terminal(window, cx));
        })
        .unwrap();
    visual.run_until_parked();

    fake.input.lock().unwrap().clear();
    visual.dispatch_action(crate::ToggleTerminalDrawer);
    visual.dispatch_action(crate::CloseTab);
    visual.dispatch_action(crate::ToggleSidebar);
    visual.simulate_keystrokes("q");
    visual.run_until_parked();

    assert!(fake.input.lock().unwrap().is_empty());
    assert_eq!(fake.request_count("markViewed"), mark_viewed_before);
    assert!(!visual.update(|window, _| focus_s.is_focused(window)));
    assert!(visual.debug_bounds("MISSION_TERMINAL_DRAWER").is_none());
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(root.route, crate::AppRoute::Settings);
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert_eq!(ws.read(cx).remote_visible_sessions(), ["member"]);
        })
        .unwrap();

    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    wait_until(
        &mut visual,
        "back returns directly to remote mission session",
        |visual| visual.update(|window, _| focus_s.is_focused(window)),
    );

    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);
    assert_eq!(fake.attaches.lock().unwrap().len(), attaches_before);
    assert_eq!(fake.takes.lock().unwrap().len(), takes_before);
    assert_eq!(fake.claims.lock().unwrap().len(), claims_before);
    assert_eq!(fake.request_count("markViewed"), mark_viewed_before + 1);
    window
        .read_with(&visual, |root, cx| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, crate::AppRoute::RoleDetail("role".into()));
            assert!(matches!(
                root.remote_client.workspace().unwrap().active,
                Some(Item::Mission(ref id)) if id == "remote-mission"
            ));
            assert!(Arc::ptr_eq(
                &mirror,
                &root.remote_client.workspace().unwrap().terminals["member"]
                    .attachment
                    .terminal
            ));
            assert!(root.session_is_interactive("member", cx));
        })
        .unwrap();

    visual.simulate_keystrokes("m");
    visual.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:member".into(), b"m".to_vec())]
    );

    // Open the mission drawer shell while the member tab remains selected, focus the drawer
    // shell, then visit Settings with Cmd+, and verify Back and Escape both keep the drawer
    // shell focused instead of misdirecting typing to the center member tab.
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| ws.toggle_terminal_drawer(window, cx));
        })
        .unwrap();
    wait_until(
        &mut visual,
        "remote mission drawer shell attached and focused",
        |visual| {
            let ready = window
                .read_with(visual, |root, _| {
                    root.remote_client.workspace().and_then(|remote| {
                        remote
                            .terminals
                            .get("drawer-shell")
                            .filter(|pane| pane.attachment.terminal.control().desktop())
                            .map(|pane| pane.attachment.terminal_focus.clone())
                    })
                })
                .unwrap();
            ready.is_some_and(|focus| visual.update(|w, _| focus.is_focused(w)))
        },
    );
    let (mirror_drawer, focus_drawer): (_, FocusHandle) = window
        .update(&mut visual, |root, w, cx| {
            assert!(root
                .remote_client
                .remote_mission_workspace()
                .unwrap()
                .read(cx)
                .drawer_focused(w, cx));
            let pane = &root.remote_client.workspace().unwrap().terminals["drawer-shell"];
            (
                pane.attachment.terminal.clone(),
                pane.attachment.terminal_focus.clone(),
            )
        })
        .unwrap();
    let attaches_with_drawer = fake.attaches.lock().unwrap().len();
    let takes_with_drawer = fake.takes.lock().unwrap().len();
    let claims_with_drawer = fake.claims.lock().unwrap().len();
    let cancels_with_drawer = fake.cancels.load(Ordering::SeqCst);

    visual.dispatch_action(crate::OpenSettings);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(root.route, crate::AppRoute::Settings);
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert_eq!(
                ws.read(cx).remote_visible_sessions(),
                ["member", "drawer-shell"]
            );
            let remote = root.remote_client.workspace().unwrap();
            assert!(Arc::ptr_eq(
                &mirror,
                &remote.terminals["member"].attachment.terminal
            ));
            assert!(Arc::ptr_eq(
                &mirror_drawer,
                &remote.terminals["drawer-shell"].attachment.terminal
            ));
        })
        .unwrap();

    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    wait_until(
        &mut visual,
        "back restores remote mission drawer shell focus",
        |visual| visual.update(|window, _| focus_drawer.is_focused(window)),
    );
    assert!(!visual.update(|window, _| focus_s.is_focused(window)));
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_with_drawer);
    assert_eq!(fake.attaches.lock().unwrap().len(), attaches_with_drawer);
    assert_eq!(fake.takes.lock().unwrap().len(), takes_with_drawer);
    assert_eq!(fake.claims.lock().unwrap().len(), claims_with_drawer);

    fake.input.lock().unwrap().clear();
    visual.simulate_keystrokes("d");
    visual.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:drawer-shell".into(), b"d".to_vec())]
    );

    // Repeat via host popup -> Remote access settings (which focuses picker before Settings) -> Back.
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    visual.run_until_parked();
    let remote_settings = visual.debug_bounds("COMPUTER_PICKER_SETTINGS").unwrap();
    visual.simulate_click(remote_settings.center(), Default::default());
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.route, crate::AppRoute::Settings);
            assert_eq!(
                root.settings_page.pane,
                crate::surfaces::settings::page::SettingsPane::Remote
            );
        })
        .unwrap();
    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    wait_until(
        &mut visual,
        "host popup Settings Back restores remote mission drawer shell focus",
        |visual| visual.update(|window, _| focus_drawer.is_focused(window)),
    );
    assert!(!visual.update(|window, _| focus_s.is_focused(window)));
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_with_drawer);
    assert_eq!(fake.attaches.lock().unwrap().len(), attaches_with_drawer);
    assert_eq!(fake.takes.lock().unwrap().len(), takes_with_drawer);
    assert_eq!(fake.claims.lock().unwrap().len(), claims_with_drawer);
    fake.input.lock().unwrap().clear();
    visual.simulate_keystrokes("p");
    visual.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:drawer-shell".into(), b"p".to_vec())]
    );

    // Repeat with Escape exit.
    visual.dispatch_action(crate::OpenSettings);
    visual.run_until_parked();
    visual.simulate_keystrokes("escape");
    wait_until(
        &mut visual,
        "escape restores remote mission drawer shell focus",
        |visual| visual.update(|window, _| focus_drawer.is_focused(window)),
    );
    fake.input.lock().unwrap().clear();
    visual.simulate_keystrokes("e");
    visual.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:drawer-shell".into(), b"e".to_vec())]
    );

    // Moving focus back to the center member clears drawer focus memory before host-popup Settings.
    window
        .update(&mut visual, |root, window, cx| {
            assert!(root
                .remote_client
                .focus_remote_terminal("member", window, cx));
        })
        .unwrap();
    wait_until(&mut visual, "member regains focus", |visual| {
        visual.update(|window, _| focus_s.is_focused(window))
    });
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    visual.run_until_parked();
    let remote_settings = visual.debug_bounds("COMPUTER_PICKER_SETTINGS").unwrap();
    visual.simulate_click(remote_settings.center(), Default::default());
    visual.run_until_parked();
    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    wait_until(
        &mut visual,
        "host popup Back keeps member focus after focusing member",
        |visual| visual.update(|window, _| focus_s.is_focused(window)),
    );
    assert!(!visual.update(|window, _| focus_drawer.is_focused(window)));

    // Re-focus drawer, then if the drawer shell ends while Settings is open, Back falls back to the member tab.
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| {
                ws.focus_mission_drawer_terminal("drawer-shell", window, cx)
            });
        })
        .unwrap();
    wait_until(
        &mut visual,
        "drawer regains focus before stop fallback",
        |visual| visual.update(|window, _| focus_drawer.is_focused(window)),
    );
    visual.dispatch_action(crate::OpenSettings);
    visual.run_until_parked();
    data.sessions.get_mut("drawer-shell").unwrap().status.status = Status::Stopped;
    fake.set_overview(data.clone());
    visual.run_until_parked();
    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    wait_until(
        &mut visual,
        "ended drawer shell falls back to active mission member focus",
        |visual| visual.update(|window, _| focus_s.is_focused(window)),
    );
    fake.input.lock().unwrap().clear();
    visual.simulate_keystrokes("f");
    visual.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:member".into(), b"f".to_vec())]
    );

    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_local());
            assert_eq!(root.route, crate::AppRoute::RoleDetail("role".into()));
        })
        .unwrap();
}

#[test]
fn settings_teardown_on_sign_out_reset_and_forget_lands_local() {
    use super::model::{Command, Connection};

    let _theme = crate::theme_snapshot::ThemeGuard::new();

    // 1. Signing out (or resetting remote access) while inside Settings from a remote window
    // tears down the remote workspace in place and Back lands locally (REMOTE-LOCAL-05).
    for reset in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        *fake.status.lock().unwrap() = RemoteStatus {
            state: RemoteState::Paused,
            account: Some(runner_core::remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            }),
            host_name: Some("Laptop".into()),
            ..Default::default()
        };
        store.update(&mut cx, |store, _| {
            store.remote_status = Some(fake.status.lock().unwrap().clone());
        });
        enable_front_page(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "settings-signout-reset");
        let local_route = window.read_with(&cx, |root, _| root.route.clone()).unwrap();
        window.update(&mut cx, choose_host).unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        wait_until(&mut visual, "remote attached before settings", |visual| {
            window
                .read_with(visual, |root, _| {
                    root.remote_client
                        .workspace()
                        .is_some_and(|r| r.terminals.contains_key("s"))
                })
                .unwrap()
        });

        let cancels_before = fake.cancels.load(Ordering::SeqCst);
        let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
        visual.simulate_click(gear.center(), Default::default());
        visual.run_until_parked();
        assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);

        let nav_selector = if reset {
            "SETTINGS_NAV_remote"
        } else {
            "SETTINGS_NAV_account"
        };
        let nav = visual.debug_bounds(nav_selector).unwrap();
        visual.simulate_click(nav.center(), Default::default());
        wait_until(
            &mut visual,
            "remote settings initial refresh settled",
            |visual| {
                window
                    .read_with(visual, |root, _| !root.remote_settings_busy())
                    .unwrap()
            },
        );

        let action_selector = if reset {
            window
                .update(&mut visual, |root, _, cx| {
                    root.settings_page
                        .content_scroll
                        .set_offset(point(px(0.), px(-400.)));
                    cx.notify();
                })
                .unwrap();
            visual.run_until_parked();
            "REMOTE_RESET_IDENTITY"
        } else {
            "ACCOUNT_SIGN_OUT"
        };
        let trigger = visual.debug_bounds(action_selector).unwrap();
        visual.simulate_click(trigger.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some());
        window
            .read_with(&visual, |root, _| {
                assert!(root.remote_client.is_active());
                assert_eq!(root.route, crate::AppRoute::Settings);
            })
            .unwrap();

        let confirm = visual.debug_bounds("confirm-submit").unwrap();
        visual.simulate_click(confirm.center(), Default::default());
        let expected_call = if reset { "reset" } else { "logout" };
        wait_until(
            &mut visual,
            "fake local transport handled sign out or reset",
            |visual| {
                fake.local_auth_calls
                    .lock()
                    .unwrap()
                    .contains(&expected_call)
                    && window
                        .read_with(visual, |root, _| !root.remote_settings_busy())
                        .unwrap()
            },
        );
        assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());

        // Propagate the resulting RemoteState::Off snapshot from the fake local transport to store.
        let status_off = fake.status.lock().unwrap().clone();
        store.update(&mut visual, |store, cx| {
            store.remote_status = Some(status_off);
            store.revisions.shell_settings += 1;
            if reset {
                store.remote_trust = Some(Default::default());
            }
            cx.notify();
        });
        wait_until(
            &mut visual,
            "remote client torn down in Settings",
            |visual| {
                window
                    .read_with(visual, |root, _| root.remote_client.is_local())
                    .unwrap()
            },
        );
        assert!(fake.cancels.load(Ordering::SeqCst) > cancels_before);
        assert!(visual.debug_bounds("SETTINGS_CHROME").is_some());
        window
            .read_with(&visual, |root, _| {
                assert_eq!(root.route, crate::AppRoute::Settings);
            })
            .unwrap();

        let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
        visual.simulate_click(back.center(), Default::default());
        visual.run_until_parked();
        window
            .read_with(&visual, |root, _| {
                assert!(root.remote_client.is_local());
                assert_eq!(root.route, local_route);
            })
            .unwrap();
    }

    // 2. Forgetting another computer keeps the active detour alive; forgetting the shown
    // computer while in Settings tears down the remote workspace and Back lands locally.
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut list = fake.computers.lock().unwrap();
        let mut other = list[1].clone();
        other.id = "other".into();
        other.name = "Mini".into();
        other.fingerprint = "other-key".into();
        other.relay_host_id = Some("43".into());
        list.push(other);
    }
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();

    let window = add_window(&mut cx, &store, temp.path(), "settings-forget");
    let local_route = window.read_with(&cx, |root, _| root.route.clone()).unwrap();
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_until(&mut visual, "host attached before forget", |visual| {
        window
            .read_with(visual, |root, _| {
                root.remote_client
                    .workspace()
                    .is_some_and(|r| r.terminals.contains_key("s"))
            })
            .unwrap()
    });
    let cancels_before = fake.cancels.load(Ordering::SeqCst);
    window
        .update(&mut visual, |root, window, cx| {
            root.open_this_computer_settings(Some("remote"), window, cx)
        })
        .unwrap();
    visual.run_until_parked();

    clients.read_with(&visual, |clients, _| {
        clients.send(Command::Forget("other".into()))
    });
    wait_until(&mut visual, "unrelated computer forgotten", |visual| {
        clients.read_with(visual, |clients, _| {
            clients.connection("other") == Connection::Forgotten
        })
    });
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, crate::AppRoute::Settings);
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);

    clients.read_with(&visual, |clients, _| {
        clients.send(Command::Forget("host".into()))
    });
    wait_until(
        &mut visual,
        "shown computer forgotten tears down remote",
        |visual| {
            window
                .read_with(visual, |root, _| root.remote_client.is_local())
                .unwrap()
        },
    );
    assert!(fake.cancels.load(Ordering::SeqCst) > cancels_before);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.route, crate::AppRoute::Settings);
        })
        .unwrap();

    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_local());
            assert_eq!(root.route, local_route);
        })
        .unwrap();
}

#[test]
fn settings_archived_returns_to_this_computer_and_local_notification_keeps_remote_window() {
    use gpui::{px, Point, SystemNotificationResponse};
    use runner_app::notifications;
    use runner_app::pane_layout::{PaneLayout, TabSet};
    use runner_core::protocol::node::{NodeRow, NodeType};
    use runner_core::protocol::status::{
        AgentObservation, AgentStatus, HumanInteraction, Lifecycle, WaitReason,
    };

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let proj = runner_daemon::repo::project::create(
            &conn,
            "LocalProj",
            Some(temp.path().to_string_lossy().as_ref()),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions(id,title,status,agent_runtime,agent_command,project_id,cwd,archived_at)
             VALUES ('arch-chat','Local Archived Chat','stopped','codex','codex',?1,?2,'2026-11-17T00:01:00Z')",
            [proj.id.as_str(), temp.path().to_string_lossy().as_ref()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions(id,title,status,agent_runtime,agent_command,project_id,cwd)
             VALUES ('local-notif','Local Working Chat','running','codex','codex',?1,?2)",
            [proj.id.as_str(), temp.path().to_string_lossy().as_ref()],
        )
        .unwrap();
        store.refresh_sessions(cx);
    });
    let tab_row = NodeRow {
        id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
        parent_id: None,
        position: 0,
        node_type: NodeType::Tab,
        name: None,
        ref_id: None,
        layout: Some(
            PaneLayout::single(Some("local-notif"), &[])
                .serialize()
                .unwrap(),
        ),
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: String::new(),
    };
    let client = store.read_with(&cx, |store, _| store.client.clone());
    client
        .node_tab_upsert(runner_core::protocol::node::NodeTabUpsertInput {
            id: tab_row.id.clone(),
            parent_id: None,
            name: String::new(),
            layout: tab_row.layout.clone().unwrap(),
        })
        .unwrap();
    store.update(&mut cx, |store, _| store.nodes = vec![tab_row.clone()]);
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        notifications::install(cx);
    });

    let window = add_window(&mut cx, &store, temp.path(), "settings-exit-local");
    window
        .update(&mut cx, |root, window, cx| {
            root.tabs = TabSet::from_rows(&[tab_row]);
            root.tabs.activate("01ARZ3NDEKTSV4RRFFQ69G5FAV");
            choose_host(root, window, cx);
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    // Part A: opening an archived local item from Settings -> Archived returns to this computer.
    wait_until(
        &mut visual,
        "remote attached before archived check",
        |visual| {
            window
                .read_with(visual, |root, _| {
                    root.remote_client
                        .workspace()
                        .is_some_and(|r| r.terminals.contains_key("s"))
                })
                .unwrap()
        },
    );
    let cancels_a = fake.cancels.load(Ordering::SeqCst);
    window
        .update(&mut visual, |root, window, cx| {
            root.open_this_computer_settings(Some("archived"), window, cx)
        })
        .unwrap();
    wait_until(&mut visual, "archived row visible in Settings", |visual| {
        visual.debug_bounds("ARCHIVED_ROW:arch-chat").is_some()
    });
    let row = visual.debug_bounds("ARCHIVED_ROW:arch-chat").unwrap();
    visual.simulate_click(
        Point::new(row.left() + px(24.), row.center().y),
        Default::default(),
    );
    wait_until(
        &mut visual,
        "archived item returned window locally",
        |visual| {
            window
                .read_with(visual, |root, _| {
                    root.remote_client.is_local() && root.route == crate::AppRoute::ArchivedChat
                })
                .unwrap()
        },
    );
    assert!(fake.cancels.load(Ordering::SeqCst) > cancels_a);

    // Part B: clicking a local notification while Settings covers a remote window opens a new
    // local window instead of disconnecting the remote window.
    window.update(&mut visual, choose_host).unwrap();
    wait_until(
        &mut visual,
        "remote reattached before notif check",
        |visual| {
            window
                .read_with(visual, |root, _| {
                    root.remote_client
                        .workspace()
                        .is_some_and(|r| r.terminals.contains_key("s"))
                })
                .unwrap()
        },
    );
    let cancels_b = fake.cancels.load(Ordering::SeqCst);
    let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
    visual.simulate_click(gear.center(), Default::default());
    visual.run_until_parked();

    visual.update(|_, cx| {
        store.update(cx, |store, cx| {
            store.session_statuses.insert(
                "local-notif".into(),
                AgentStatus {
                    lifecycle: Lifecycle::Running,
                    observation: AgentObservation {
                        interactions: vec![HumanInteraction {
                            id: "notif-1".into(),
                            reason: WaitReason::Approval,
                            owners: Vec::new(),
                            since: 1,
                        }],
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            store.revisions.activity += 1;
            cx.notify();
        });
    });
    wait_until(&mut visual, "local notification delivered", |_| {
        cx.delivered_system_notifications()
            .iter()
            .any(|notice| notice.tag == "local-notif")
    });
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "local-notif".into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "notification click opened a new local window on local chat",
        |cx| {
            let local = cx.update(|cx| {
                cx.windows()
                    .into_iter()
                    .filter_map(|handle| handle.downcast::<NativeRoot>())
                    .find(|handle| handle.window_id() != window.window_id())
            });
            local.is_some_and(|local| {
                local
                    .read_with(cx, |root, _| {
                        root.remote_client.is_local()
                            && root.route == crate::AppRoute::Chat
                            && root.tabs.active_tab_id() == Some("01ARZ3NDEKTSV4RRFFQ69G5FAV")
                            && root.tabs.active().and_then(|tab| tab.focused_session_id())
                                == Some("local-notif")
                    })
                    .unwrap()
            })
        },
    );
    let local_window = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|handle| handle.downcast::<NativeRoot>())
            .find(|handle| handle.window_id() != window.window_id())
            .unwrap()
    });
    assert_ne!(
        local_window
            .read_with(&cx, |root, _| root.window_label.clone())
            .unwrap(),
        window
            .read_with(&cx, |root, _| root.window_label.clone())
            .unwrap()
    );
    window
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, crate::AppRoute::Settings);
            assert!(root
                .remote_client
                .workspace()
                .is_some_and(|r| r.terminals.contains_key("s")));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_b);

    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    wait_until(
        &mut visual,
        "remote window returns from Settings back to live remote view",
        |visual| {
            window
                .read_with(visual, |root, _| {
                    root.remote_client.is_active()
                        && root.route != crate::AppRoute::Settings
                        && root
                            .remote_client
                            .workspace()
                            .is_some_and(|r| r.terminals.contains_key("s"))
                })
                .unwrap()
        },
    );
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_b);
}

#[test]
fn settings_escape_lets_dialogs_editors_and_recordings_consume_first() {
    use gpui::FocusHandle;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let window = add_window(&mut cx, &store, temp.path(), "settings-escape-order");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());

    wait_until(
        &mut visual,
        "remote session s attached and focused",
        |visual| {
            let ready = window
                .read_with(visual, |root, _| {
                    root.remote_client.workspace().and_then(|remote| {
                        remote
                            .terminals
                            .get("s")
                            .filter(|pane| pane.attachment.terminal.control().desktop())
                            .map(|pane| pane.attachment.terminal_focus.clone())
                    })
                })
                .unwrap();
            ready.is_some_and(|focus| visual.update(|w, _| focus.is_focused(w)))
        },
    );
    let focus_s: FocusHandle = window
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal_focus
                .clone()
        })
        .unwrap();

    visual.dispatch_action(crate::OpenSettings);
    visual.run_until_parked();

    // 1. Active shortcut recording consumes Escape first without exiting Settings.
    let shortcuts_nav = visual.debug_bounds("SETTINGS_NAV_shortcuts").unwrap();
    visual.simulate_click(shortcuts_nav.center(), Default::default());
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            root.start_shortcut_recording("new-chat", window, cx);
            assert!(root.shortcut_recording_active());
        })
        .unwrap();
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.route, crate::AppRoute::Settings);
            assert!(!root.shortcut_recording_active());
        })
        .unwrap();

    // 2. Active Agents custom-flags editor consumes Escape first without exiting Settings.
    let agents_nav = visual.debug_bounds("SETTINGS_NAV_agents").unwrap();
    visual.simulate_click(agents_nav.center(), Default::default());
    wait_until(&mut visual, "agents cards loaded", |visual| {
        visual.debug_bounds("AGENT_CARD_codex").is_some()
    });
    let codex_card = visual.debug_bounds("AGENT_CARD_codex").unwrap();
    visual.simulate_click(
        gpui::point(codex_card.left() + gpui::px(24.), codex_card.center().y),
        Default::default(),
    );
    visual.run_until_parked();
    let agents_pane = window
        .update(&mut visual, |root, window, cx| {
            let pane = root.agents_pane_for_test().unwrap();
            pane.update(cx, |pane, pane_cx| {
                pane.edit_custom_flags_for_test(
                    runner_core::Runtime::Codex,
                    "--unsaved-draft",
                    window,
                    pane_cx,
                );
            });
            pane
        })
        .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(root.route, crate::AppRoute::Settings);
            assert!(agents_pane
                .read(cx)
                .custom_flags_matches_saved(runner_core::Runtime::Codex, cx));
        })
        .unwrap();

    // 3. Open remote confirmation dialog consumes Escape first without exiting Settings.
    let remote_nav = visual.debug_bounds("SETTINGS_NAV_remote").unwrap();
    visual.simulate_click(remote_nav.center(), Default::default());
    wait_until(&mut visual, "remote settings loaded", |visual| {
        window
            .read_with(visual, |root, _| !root.remote_settings_busy())
            .unwrap()
    });
    window
        .update(&mut visual, |root, _, cx| {
            root.settings_page
                .content_scroll
                .set_offset(point(px(0.), px(-400.)));
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    let reset_btn = visual.debug_bounds("REMOTE_RESET_IDENTITY").unwrap();
    visual.simulate_click(reset_btn.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.route, crate::AppRoute::Settings);
        })
        .unwrap();

    // 4. With no active dialog, editor, or recording, Escape leaves Settings to the remote terminal.
    visual.simulate_keystrokes("escape");
    wait_until(
        &mut visual,
        "clean escape exits Settings to live remote session",
        |visual| visual.update(|window, _| focus_s.is_focused(window)),
    );
    fake.input.lock().unwrap().clear();
    visual.simulate_keystrokes("k");
    visual.run_until_parked();
    assert_eq!(
        fake.input.lock().unwrap().as_slice(),
        &[("remote:host:s".into(), b"k".to_vec())]
    );
}

fn wait_app(
    cx: &mut TestAppContext,
    label: &str,
    mut pred: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if pred(cx) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {label}"
        );
        std::thread::yield_now();
    }
}

#[cfg(unix)]
fn focus_window_and_wait(
    cx: &mut TestAppContext,
    store: &Entity<AppStore>,
    window: gpui::WindowHandle<NativeRoot>,
    label: &str,
    after: Option<chrono::DateTime<chrono::Utc>>,
) -> chrono::DateTime<chrono::Utc> {
    if let Some(after) = after {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while chrono::Utc::now() <= after {
            assert!(
                std::time::Instant::now() < deadline,
                "clock did not advance past {after}"
            );
            std::thread::yield_now();
        }
    }
    window
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    let mut focused_at = None;
    wait_app(
        cx,
        &format!("window {label} focused in window_entries"),
        |cx| {
            let active =
                cx.read(|cx| cx.active_window().map(|w| w.window_id())) == Some(window.window_id());
            if !active {
                return false;
            }
            let recorded = store.read_with(cx, |store, _| {
                store
                    .window_entries
                    .iter()
                    .find(|entry| entry.label == label && entry.focused)
                    .map(|entry| entry.focused_at)
            });
            if let Some(ts) = recorded.filter(|ts| after.is_none_or(|after| *ts > after)) {
                focused_at = Some(ts);
                true
            } else {
                false
            }
        },
    );
    focused_at.unwrap()
}

#[cfg(unix)]
#[test]
fn local_chat_notification_skips_remote_main_and_picks_most_recently_focused_local_window() {
    use gpui::SystemNotificationResponse;
    use runner_core::protocol::node::{NodeRow, NodeType};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
    });
    let target_row = NodeRow {
        id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
        parent_id: None,
        position: 0,
        node_type: NodeType::Tab,
        name: Some("Target tab".into()),
        ref_id: None,
        layout: Some(
            PaneLayout::single(Some("direct-agent"), &[])
                .serialize()
                .unwrap(),
        ),
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: String::new(),
    };
    let other_row = NodeRow {
        id: "01ARZ3NDEKTSV4RRFFQ69G5FAW".into(),
        parent_id: None,
        position: 1,
        node_type: NodeType::Tab,
        name: Some("Other tab".into()),
        ref_id: None,
        layout: Some(
            PaneLayout::single(Some("busy-shell"), &[])
                .serialize()
                .unwrap(),
        ),
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: String::new(),
    };
    let client = store.read_with(&cx, |store, _| store.client.clone());
    for row in [&target_row, &other_row] {
        client
            .node_tab_upsert(runner_core::protocol::node::NodeTabUpsertInput {
                id: row.id.clone(),
                parent_id: None,
                name: row.name.clone().unwrap_or_default(),
                layout: row.layout.clone().unwrap(),
            })
            .unwrap();
    }
    store.update(&mut cx, |store, _| {
        store.nodes = vec![target_row.clone(), other_row.clone()];
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });

    let remote_main = add_window(&mut cx, &store, temp.path(), "main");
    let local_older = add_window(&mut cx, &store, temp.path(), "local-older");
    let local_newer = add_window(&mut cx, &store, temp.path(), "local-newer");
    for window in [local_older, local_newer] {
        window
            .update(&mut cx, |root, _, _| {
                root.tabs = TabSet::from_rows(&[target_row.clone(), other_row.clone()]);
                root.tabs.activate(&other_row.id);
                root.route = AppRoute::Chat;
            })
            .unwrap();
    }
    remote_main
        .update(&mut cx, |root, window, cx| {
            root.tabs = TabSet::from_rows(&[target_row.clone(), other_row.clone()]);
            root.tabs.activate(&target_row.id);
            root.route = AppRoute::Chat;
            choose_host(root, window, cx);
        })
        .unwrap();
    wait_app(
        &mut cx,
        "remote main attached before chat notification",
        |cx| {
            remote_main
                .read_with(cx, |root, _| {
                    root.remote_client
                        .workspace()
                        .is_some_and(|r| r.terminals.contains_key("s"))
                })
                .unwrap()
        },
    );
    let older_ts = focus_window_and_wait(&mut cx, &store, local_older, "local-older", None);
    let newer_ts =
        focus_window_and_wait(&mut cx, &store, local_newer, "local-newer", Some(older_ts));
    let _remote_ts = focus_window_and_wait(&mut cx, &store, remote_main, "main", Some(newer_ts));
    let cancels_before = fake.cancels.load(Ordering::SeqCst);

    // 1. Both local windows hold the chat in tabs; remote "main" is active and even had the chat
    // active locally before going remote. The most recently focused local window must be used.
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "direct-agent".into(),
        action_id: None,
    });
    wait_app(&mut cx, "chat notification opened in local-newer", |cx| {
        local_newer
            .read_with(cx, |root, _| {
                root.remote_client.is_local()
                    && root.route == AppRoute::Chat
                    && root.tabs.active_tab_id() == Some(target_row.id.as_str())
                    && root.tabs.active().and_then(|tab| tab.focused_session_id())
                        == Some("direct-agent")
            })
            .unwrap()
    });
    assert_eq!(
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .count()
        }),
        3
    );
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        local_newer.window_id()
    );
    local_older
        .read_with(&cx, |root, _| {
            assert_eq!(root.tabs.active_tab_id(), Some(other_row.id.as_str()));
        })
        .unwrap();
    remote_main
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);

    // 2. Neither local window holds the chat yet (reaches the "main"/fallback branch); remote
    // "main" must still be excluded and local-newer reloads tabs to open the chat.
    for window in [local_older, local_newer] {
        window
            .update(&mut cx, |root, _, _| {
                root.tabs = TabSet::from_rows(std::slice::from_ref(&other_row));
                root.tabs.activate(&other_row.id);
            })
            .unwrap();
    }
    let older_ts = focus_window_and_wait(&mut cx, &store, local_older, "local-older", None);
    let newer_ts =
        focus_window_and_wait(&mut cx, &store, local_newer, "local-newer", Some(older_ts));
    let _remote_ts = focus_window_and_wait(&mut cx, &store, remote_main, "main", Some(newer_ts));
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "direct-agent".into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "fallback chat notification reloaded tabs in local-newer",
        |cx| {
            local_newer
                .read_with(cx, |root, _| {
                    root.remote_client.is_local()
                        && root.route == AppRoute::Chat
                        && root.tabs.active_tab_id() == Some(target_row.id.as_str())
                        && root.tabs.active().and_then(|tab| tab.focused_session_id())
                            == Some("direct-agent")
                })
                .unwrap()
        },
    );
    assert_eq!(
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .count()
        }),
        3
    );
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        local_newer.window_id()
    );
    remote_main
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);
}

#[cfg(unix)]
#[test]
fn mission_notifications_skip_active_remote_window_and_use_most_recently_focused_local_window() {
    use crate::surfaces::mission_workspace::MissionTab;
    use gpui::SystemNotificationResponse;
    use runner_core::protocol::mission::MissionActivityState;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.settings.notifications.missions = crate::app_settings::MissionNotifications {
            question: true,
            input: true,
            idle: true,
            failed: true,
        };
        store.missions[0].activity = Some(MissionActivityState::Busy);
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });

    let remote_active = add_window(&mut cx, &store, temp.path(), "remote-active");
    let local_older = add_window(&mut cx, &store, temp.path(), "local-older");
    let local_newer = add_window(&mut cx, &store, temp.path(), "local-newer");
    for window in [local_older, local_newer] {
        window
            .update(&mut cx, |root, _, _| {
                root.route = AppRoute::RoleDetail("role".into())
            })
            .unwrap();
    }
    remote_active
        .update(&mut cx, |root, window, cx| {
            root.route = AppRoute::RoleDetail("role".into());
            choose_host(root, window, cx);
        })
        .unwrap();
    wait_app(
        &mut cx,
        "remote window attached before mission notifications",
        |cx| {
            remote_active
                .read_with(cx, |root, _| {
                    root.remote_client
                        .workspace()
                        .is_some_and(|r| r.terminals.contains_key("s"))
                })
                .unwrap()
        },
    );
    let older_ts = focus_window_and_wait(&mut cx, &store, local_older, "local-older", None);
    let newer_ts =
        focus_window_and_wait(&mut cx, &store, local_newer, "local-newer", Some(older_ts));
    let remote_ts = focus_window_and_wait(
        &mut cx,
        &store,
        remote_active,
        "remote-active",
        Some(newer_ts),
    );
    let cancels_before = fake.cancels.load(Ordering::SeqCst);

    // 1. Slot notification skips active remote window and opens in local-newer.
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "mission-agent".into(),
        action_id: None,
    });
    wait_app(&mut cx, "slot notification opened in local-newer", |cx| {
        local_newer
            .read_with(cx, |root, cx| {
                root.remote_client.is_local()
                    && root.route == AppRoute::Mission("test-mission".into())
                    && root
                        .mission_workspace
                        .read(cx)
                        .notification_tab("test-mission")
                        == Some(&MissionTab::Session("mission-agent".into()))
            })
            .unwrap()
    });
    assert_eq!(
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .count()
        }),
        3
    );
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        local_newer.window_id()
    );
    local_older
        .read_with(&cx, |root, _| {
            assert_eq!(root.route, AppRoute::RoleDetail("role".into()))
        })
        .unwrap();
    remote_active
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);

    // 2. Question notification skips active remote window and focuses Feed in local-newer.
    let remote_ts = focus_window_and_wait(
        &mut cx,
        &store,
        remote_active,
        "remote-active",
        Some(remote_ts),
    );
    let ask = store.read_with(&cx, |store, _| {
        crate::notifications::logged_question(&store.test_core, "agent")
    });
    let tag = format!("question:{}", ask.id);
    fake.emit(
        "event/appended",
        serde_json::json!({
            "mission_id": "test-mission",
            "event":ask,
            "next_offset": 1
        }),
    );
    wait_app(&mut cx, "question notification delivered", |cx| {
        cx.delivered_system_notifications()
            .iter()
            .any(|notice| notice.tag.as_ref() == tag)
    });
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: tag.into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "question notification focused Feed in local-newer",
        |cx| {
            local_newer
                .read_with(cx, |root, cx| {
                    root.route == AppRoute::Mission("test-mission".into())
                        && root
                            .mission_workspace
                            .read(cx)
                            .notification_tab("test-mission")
                            == Some(&MissionTab::Feed)
                })
                .unwrap()
        },
    );
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        local_newer.window_id()
    );
    remote_active
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);

    // 3. Mission-idle notification skips active remote window and focuses Feed in local-newer.
    local_newer
        .update(&mut cx, |root, window, cx| {
            root.mission_workspace.update(cx, |workspace, cx| {
                workspace.focus_status_session("test-mission", "mission-agent", window, cx);
            });
        })
        .unwrap();
    let _remote_ts = focus_window_and_wait(
        &mut cx,
        &store,
        remote_active,
        "remote-active",
        Some(remote_ts),
    );
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "mission:test-mission:idle".into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "idle notification focused Feed in local-newer",
        |cx| {
            local_newer
                .read_with(cx, |root, cx| {
                    root.route == AppRoute::Mission("test-mission".into())
                        && root
                            .mission_workspace
                            .read(cx)
                            .notification_tab("test-mission")
                            == Some(&MissionTab::Feed)
                })
                .unwrap()
        },
    );
    assert_eq!(
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .count()
        }),
        3
    );
    remote_active
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);
}

#[test]
fn usage_pairing_and_missing_notifications_never_disconnect_a_remote_window() {
    use crate::surfaces::settings::page::SettingsPane;
    use gpui::SystemNotificationResponse;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });

    let remote = add_window(&mut cx, &store, temp.path(), "main");
    remote
        .update(&mut cx, |root, window, cx| {
            window.activate_window();
            root.route = AppRoute::RoleDetail("role".into());
            choose_host(root, window, cx);
        })
        .unwrap();
    wait_app(&mut cx, "remote attached before usage check", |cx| {
        remote
            .read_with(cx, |root, _| {
                root.remote_client
                    .workspace()
                    .is_some_and(|r| r.terminals.contains_key("s"))
            })
            .unwrap()
    });
    let cancels_before = fake.cancels.load(Ordering::SeqCst);

    // 1. Stale/missing target notification does nothing harmful and opens no window.
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "deleted-session".into(),
        action_id: None,
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .count()
        }),
        1
    );
    remote
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, AppRoute::RoleDetail("role".into()));
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);

    // 2. Usage alert while only a remote "main" window is open opens a new local window with a
    // distinct label on Settings -> Usage.
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "usage:codex::Week:0".into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "usage notification opened Settings -> Usage in a new local window",
        |cx| {
            let local = cx.update(|cx| {
                cx.windows()
                    .into_iter()
                    .filter_map(|handle| handle.downcast::<NativeRoot>())
                    .find(|handle| handle.window_id() != remote.window_id())
            });
            local.is_some_and(|local| {
                local
                    .read_with(cx, |root, _| {
                        root.remote_client.is_local()
                            && root.route == AppRoute::Settings
                            && root.settings_page.pane == SettingsPane::Usage
                    })
                    .unwrap()
            })
        },
    );
    let local = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|handle| handle.downcast::<NativeRoot>())
            .find(|handle| handle.window_id() != remote.window_id())
            .unwrap()
    });
    assert_ne!(
        local
            .read_with(&cx, |root, _| root.window_label.clone())
            .unwrap(),
        remote
            .read_with(&cx, |root, _| root.window_label.clone())
            .unwrap()
    );
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        local.window_id()
    );
    remote
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, AppRoute::RoleDetail("role".into()));
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);

    // 3. Remote-paired notification while the remote window is active reuses the local window
    // on Settings -> Remote without touching the remote window.
    remote
        .update(&mut cx, |_, window, _| window.activate_window())
        .unwrap();
    wait_app(
        &mut cx,
        "remote reactivated before pairing notification",
        |cx| cx.read(|cx| cx.active_window().map(|w| w.window_id()) == Some(remote.window_id())),
    );
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "remote-paired:device-fp".into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "pairing notification opened Settings -> Remote in local window",
        |cx| {
            local
                .read_with(cx, |root, _| {
                    root.remote_client.is_local()
                        && root.route == AppRoute::Settings
                        && root.settings_page.pane == SettingsPane::Remote
                })
                .unwrap()
        },
    );
    assert_eq!(
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .count()
        }),
        2
    );
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        local.window_id()
    );
    remote
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, AppRoute::RoleDetail("role".into()));
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);

    // 4. Remote-paired notification when only a remote "main" window is open opens a new local
    // window with a distinct label on Settings -> Remote without touching the remote window.
    local
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
    wait_app(&mut cx, "local window removed", |cx| {
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .count()
                == 1
        })
    });
    remote
        .update(&mut cx, |_, window, _| window.activate_window())
        .unwrap();
    wait_app(
        &mut cx,
        "remote reactivated before solo pairing click",
        |cx| cx.read(|cx| cx.active_window().map(|w| w.window_id()) == Some(remote.window_id())),
    );
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "remote-paired:device-fp-2".into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "pairing notification opened Settings -> Remote in a new local window",
        |cx| {
            let local = cx.update(|cx| {
                cx.windows()
                    .into_iter()
                    .filter_map(|handle| handle.downcast::<NativeRoot>())
                    .find(|handle| handle.window_id() != remote.window_id())
            });
            local.is_some_and(|local| {
                local
                    .read_with(cx, |root, _| {
                        root.remote_client.is_local()
                            && root.route == AppRoute::Settings
                            && root.settings_page.pane == SettingsPane::Remote
                    })
                    .unwrap()
            })
        },
    );
    let second_local = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|handle| handle.downcast::<NativeRoot>())
            .find(|handle| handle.window_id() != remote.window_id())
            .unwrap()
    });
    assert_ne!(
        second_local
            .read_with(&cx, |root, _| root.window_label.clone())
            .unwrap(),
        remote
            .read_with(&cx, |root, _| root.window_label.clone())
            .unwrap()
    );
    remote
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, AppRoute::RoleDetail("role".into()));
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("s"));
        })
        .unwrap();
    assert_eq!(fake.cancels.load(Ordering::SeqCst), cancels_before);
}

#[test]
fn remote_terminal_file_uris_preserve_chosen_editor_for_html_and_pdf() {
    use crate::app_settings::{FileLinkEditor, FileLinkOpenIn};
    use crate::file_links::{FileLinkDecision, FileLinkLaunch, FileLinkTarget, LAUNCHED};
    use gpui::{Modifiers, MouseButton};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    *fake.snapshot.lock().unwrap() = b"file:///tmp/report.html\r\nfile:///tmp/spec.pdf".to_vec();
    store.update(&mut cx, |store, cx| {
        let mut found = HashMap::new();
        found.insert("zed".into(), true);
        store.file_link_environment = (String::new(), found);
        store.update_settings(
            |settings| {
                settings.file_link_open_in = FileLinkOpenIn::Preview;
                settings.file_link_editor = FileLinkEditor::Zed;
                true
            },
            false,
            cx,
        );
    });
    let window = add_window(&mut cx, &store, temp.path(), "remote-file-links");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(800.)));
    window.update(&mut visual, choose_host).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while visual.debug_bounds("REMOTE_TERMINAL_SURFACE").is_none()
        || !window
            .read_with(&visual, |root, _| {
                root.remote_client
                    .workspace()
                    .and_then(|ws| ws.terminals.get("s"))
                    .is_some()
            })
            .unwrap()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for remote terminal surface"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        visual.run_until_parked();
    }

    let interaction = window
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal_interaction
                .clone()
        })
        .unwrap();
    window
        .update(&mut visual, |_, window, cx| {
            window.activate_window();
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();

    let bounds = visual.debug_bounds("REMOTE_TERMINAL_SURFACE").unwrap();
    let control = Modifiers {
        control: true,
        ..Default::default()
    };
    let expected_prefix = format!(
        "{}-click to open in Zed",
        crate::platform_ui::PRIMARY_MODIFIER
    );

    // TerminalSurface uses 4 px top padding and 12 px left padding; compute row
    // centers from the active font size and line height.
    let line_height = store.read_with(&visual, |store, _| {
        store.settings.terminal_font_size as f32 * store.settings.terminal_line_height
    });
    for (row, expected_path) in [
        (0, PathBuf::from("/tmp/report.html")),
        (1, PathBuf::from("/tmp/spec.pdf")),
    ] {
        let on_uri = bounds.origin
            + gpui::point(
                px(60.),
                px(crate::surfaces::panes::TERMINAL_SURFACE_PADDING_TOP
                    + (row as f32 + 0.5) * line_height),
            );
        // Hover over the remote file URI past the tooltip delay and verify the
        // tooltip stays on Editor (Zed), never local browser or default app.
        visual.simulate_mouse_move(on_uri, None, Modifiers::default());
        visual.run_until_parked();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while interaction
            .read_with(&visual, |interaction, _| interaction.cached_link_tooltip())
            .is_none()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for remote link tooltip on row {row}"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
            window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
            visual.run_until_parked();
        }
        let (decision, text) = interaction
            .read_with(&visual, |interaction, _| interaction.cached_link_tooltip())
            .unwrap();
        assert_eq!(decision, FileLinkDecision::Editor);
        assert_eq!(text.as_ref(), expected_prefix);

        // ⌘-click / Ctrl-click launches Zed, never Browser or DefaultApp.
        LAUNCHED.with(|l| l.borrow_mut().clear());
        visual.simulate_mouse_move(on_uri, None, control);
        visual.simulate_mouse_down(on_uri, MouseButton::Left, control);
        visual.simulate_mouse_up(on_uri, MouseButton::Left, control);
        visual.run_until_parked();
        assert_eq!(
            LAUNCHED.with(|l| l.borrow().clone()),
            [(
                FileLinkLaunch::Editor(FileLinkEditor::Zed),
                FileLinkTarget {
                    path: expected_path,
                    line: None,
                    column: None,
                }
            )],
            "remote URI on row {row} must preserve Editor(Zed)"
        );
        visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, Modifiers::default());
        visual.run_until_parked();
    }
}

#[test]
fn remote_terminal_wake_coalesces_bursts_and_only_notifies_root_on_label_or_control_change() {
    use crate::render_counts::RenderCounts;
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "remote-wake-coalesce");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_until(&mut visual, "remote pane attached and viewed", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        window
            .read_with(visual, |root, _| {
                root.remote_client
                    .workspace()
                    .and_then(|ws| ws.terminals.get("s"))
                    .is_some_and(|pane| pane.attachment.terminal.viewer_count() > 0)
            })
            .unwrap()
    });
    fake.frame_entries.lock().unwrap()[0].recv().unwrap();

    let (mirror, transport, address) = window
        .read_with(&visual, |root, _| {
            let pane = &root.remote_client.workspace().unwrap().terminals["s"];
            (
                pane.attachment.terminal.clone(),
                pane.transport.clone(),
                pane.attachment.terminal.session_id().to_owned(),
            )
        })
        .unwrap();
    let terminal_key = format!("terminal:{address}");

    let counts = RenderCounts::default();
    visual.update(|_, cx| cx.set_global(counts.clone()));
    let root_notifies = Arc::new(AtomicUsize::new(0));
    let emitted = Arc::new(Mutex::new(Vec::<String>::new()));
    let root_entity = window.entity(&visual).unwrap();
    let updates_entity = store.read_with(&visual, |store, _| store.terminal_updates.clone());
    let _subs = visual.update(|_, cx| {
        let notifies = root_notifies.clone();
        let emitted_sink = emitted.clone();
        let obs = cx.observe(&root_entity, move |_, _| {
            notifies.fetch_add(1, Ordering::SeqCst);
        });
        let sub = cx.subscribe(&updates_entity, move |_, id: &String, _| {
            emitted_sink.lock().unwrap().push(id.clone());
        });
        (obs, sub)
    });

    // Seed counters with one real frame and settle any pending timers.
    window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
    for _ in 0..5 {
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(10));
        visual.run_until_parked();
    }
    {
        let initial = counts.0.borrow();
        assert!(
            initial.get("sidebar").copied().unwrap_or_default() > 0,
            "sidebar counter must be seeded: {initial:?}"
        );
        assert!(
            initial.get(&terminal_key).copied().unwrap_or_default() > 0,
            "terminal counter must be seeded: {initial:?}"
        );
    }

    // 1. Burst remote output with unchanged (title, live_cwd, control) coalesces over 4 ms,
    // emits one `terminal_updates` notification, paints the terminal once, and never notifies
    // `NativeRoot` or busts cached regions.
    counts.0.borrow_mut().clear();
    root_notifies.store(0, Ordering::SeqCst);
    emitted.lock().unwrap().clear();
    for i in 0..20 {
        let seq = fake.next_seq();
        mirror.test_feed(seq, format!("\rburst-{i}").as_bytes());
    }
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(3));
    visual.run_until_parked();
    assert!(
        emitted.lock().unwrap().is_empty(),
        "wakes should stay buffered before 4 ms elapses"
    );
    visual.executor().advance_clock(Duration::from_millis(1));
    visual.run_until_parked();
    assert_eq!(
        emitted.lock().unwrap().as_slice(),
        std::slice::from_ref(&address)
    );
    assert_eq!(root_notifies.load(Ordering::SeqCst), 0);
    {
        let rendered = counts.0.borrow();
        assert_eq!(
            rendered.get(&terminal_key),
            Some(&1),
            "burst should repaint terminal once: {rendered:?}"
        );
        assert_eq!(
            rendered.get("sidebar").copied().unwrap_or_default(),
            0,
            "steady burst must not invalidate sidebar cached region: {rendered:?}"
        );
    }

    // 2. Title change on wake notifies `NativeRoot`, and subsequent unchanged output stays silent.
    counts.0.borrow_mut().clear();
    root_notifies.store(0, Ordering::SeqCst);
    emitted.lock().unwrap().clear();
    transport.set_test_metadata("Updated remote title".into(), None);
    mirror.refresh_metadata();
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\r\ntitle-update".to_vec().into(),
        }))
        .unwrap();
    wait_until(&mut visual, "title wake notifies root", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        mirror.title() == "Updated remote title"
            && root_notifies.load(Ordering::SeqCst) > 0
            && emitted.lock().unwrap().contains(&address)
    });

    counts.0.borrow_mut().clear();
    root_notifies.store(0, Ordering::SeqCst);
    emitted.lock().unwrap().clear();
    mirror.test_feed(fake.next_seq(), b"\r\nunchanged-after-title");
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(4));
    visual.run_until_parked();
    assert_eq!(
        emitted.lock().unwrap().as_slice(),
        std::slice::from_ref(&address)
    );
    assert_eq!(root_notifies.load(Ordering::SeqCst), 0);

    // 3. Live cwd change on wake notifies `NativeRoot`, and unchanged follow-up output stays silent.
    let live_dir = temp.path().to_path_buf();
    counts.0.borrow_mut().clear();
    root_notifies.store(0, Ordering::SeqCst);
    emitted.lock().unwrap().clear();
    transport.set_test_metadata("Updated remote title".into(), Some(live_dir.clone()));
    mirror.refresh_metadata();
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\r\ncwd-update".to_vec().into(),
        }))
        .unwrap();
    wait_until(&mut visual, "live_cwd wake notifies root", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        mirror.live_cwd().as_ref() == Some(&live_dir)
            && root_notifies.load(Ordering::SeqCst) > 0
            && emitted.lock().unwrap().contains(&address)
    });

    counts.0.borrow_mut().clear();
    root_notifies.store(0, Ordering::SeqCst);
    emitted.lock().unwrap().clear();
    mirror.test_feed(fake.next_seq(), b"\r\nunchanged-after-cwd");
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(4));
    visual.run_until_parked();
    assert_eq!(
        emitted.lock().unwrap().as_slice(),
        std::slice::from_ref(&address)
    );
    assert_eq!(root_notifies.load(Ordering::SeqCst), 0);

    // 4. Control change notifies `NativeRoot` and controller release triggers auto-take.
    let (cols, rows) = mirror.size();
    let other_controller = TerminalController::HostDesktop;
    root_notifies.store(0, Ordering::SeqCst);
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: other_controller.clone(),
        }))
        .unwrap();
    wait_until(&mut visual, "control loss shows ControlBar", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        mirror.control().controller == other_controller
            && root_notifies.load(Ordering::SeqCst) > 0
            && visual.debug_bounds("CONTROL_BAR").is_some()
    });

    let claims_before = fake.claims.lock().unwrap().len();
    root_notifies.store(0, Ordering::SeqCst);
    *fake.controller.lock().unwrap() = TerminalController::None;
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::None,
        }))
        .unwrap();
    wait_until(
        &mut visual,
        "controller release auto-takes back",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            fake.claims.lock().unwrap().len() == claims_before + 1
                && mirror.control().desktop()
                && visual.debug_bounds("CONTROL_BAR").is_none()
                && window
                    .read_with(visual, |root, _| {
                        !root.remote_client.workspace().unwrap().terminals["s"].auto_taken
                    })
                    .unwrap()
        },
    );
    assert!(root_notifies.load(Ordering::SeqCst) > 0);
}

#[test]
fn remote_latency_ticks_skip_sync_and_root_notify_unless_link_quality_changes_or_picker_is_open() {
    use crate::render_counts::RenderCounts;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.set_features(&["overview", "ping"]);
    let host_b = Computer {
        id: "host-b".into(),
        name: "Office".into(),
        online: true,
        paired: true,
        fingerprint: "host-b-key".into(),
        ..Default::default()
    };
    fake.computers.lock().unwrap().push(host_b.clone());
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();

    let host_win = add_window(&mut cx, &store, temp.path(), "latency-host");
    let other_win = add_window(&mut cx, &store, temp.path(), "latency-other");
    let local_win = add_window(&mut cx, &store, temp.path(), "latency-local");
    host_win.update(&mut cx, choose_host).unwrap();
    other_win
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(host_b.clone(), false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(host_win.into(), &cx);
    wait_until(&mut visual, "both remote hosts connected", |visual| {
        clients.read_with(visual, |clients, _| {
            clients.connection("host") == Connection::Connected
                && clients.connection("host-b") == Connection::Connected
        }) && host_win
            .read_with(visual, |root, _| {
                root.remote_client
                    .workspace()
                    .is_some_and(|ws| ws.connection == Connection::Connected)
            })
            .unwrap()
            && other_win
                .read_with(visual, |root, _| {
                    root.remote_client
                        .workspace()
                        .is_some_and(|ws| ws.connection == Connection::Connected)
                })
                .unwrap()
    });

    let counts = RenderCounts::default();
    visual.update(|_, cx| cx.set_global(counts.clone()));
    let host_root_notifies = Arc::new(AtomicUsize::new(0));
    let other_root_notifies = Arc::new(AtomicUsize::new(0));
    let local_root_notifies = Arc::new(AtomicUsize::new(0));
    let host_sidebar_notifies = Arc::new(AtomicUsize::new(0));
    let client_state_notifies = Arc::new(AtomicUsize::new(0));

    let host_entity = host_win.entity(&visual).unwrap();
    let other_entity = other_win.entity(&visual).unwrap();
    let local_entity = local_win.entity(&visual).unwrap();
    let host_sidebar = host_win
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().sidebar.clone()
        })
        .unwrap();
    let _subs = visual.update(|_, cx| {
        let h = host_root_notifies.clone();
        let o = other_root_notifies.clone();
        let l = local_root_notifies.clone();
        let s = host_sidebar_notifies.clone();
        let c = client_state_notifies.clone();
        [
            cx.observe(&host_entity, move |_, _| {
                h.fetch_add(1, Ordering::SeqCst);
            }),
            cx.observe(&other_entity, move |_, _| {
                o.fetch_add(1, Ordering::SeqCst);
            }),
            cx.observe(&local_entity, move |_, _| {
                l.fetch_add(1, Ordering::SeqCst);
            }),
            cx.observe(&host_sidebar, move |_, _| {
                s.fetch_add(1, Ordering::SeqCst);
            }),
            cx.observe(&clients, move |_, _| {
                c.fetch_add(1, Ordering::SeqCst);
            }),
        ]
    });

    // Seed a frame and settle counters.
    host_win
        .update(&mut visual, |_, _, cx| cx.notify())
        .unwrap();
    visual.run_until_parked();
    assert!(
        counts
            .0
            .borrow()
            .get("sidebar")
            .copied()
            .unwrap_or_default()
            > 0,
        "sidebar counter must be seeded"
    );

    let reset = || {
        counts.0.borrow_mut().clear();
        host_root_notifies.store(0, Ordering::SeqCst);
        other_root_notifies.store(0, Ordering::SeqCst);
        local_root_notifies.store(0, Ordering::SeqCst);
        host_sidebar_notifies.store(0, Ordering::SeqCst);
        client_state_notifies.store(0, Ordering::SeqCst);
    };

    // 1. Steady-state same-host latency ticks (picker closed) skip sync and root notify.
    reset();
    for ms in [42, 48, 199] {
        fake.emit(
            "remote/latency",
            serde_json::json!({"computer": "host", "ms": ms}),
        );
    }
    wait_until(&mut visual, "steady same-host latency stored", |visual| {
        clients.read_with(visual, |clients, _| clients.latency("host") == Some(199))
    });
    assert_eq!(
        clients.read_with(&visual, |clients, _| clients.link_quality("host")),
        LinkQuality::Good
    );
    assert_eq!(client_state_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(host_sidebar_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(host_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(other_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(local_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(
        counts
            .0
            .borrow()
            .get("sidebar")
            .copied()
            .unwrap_or_default(),
        0
    );

    // 2. Other-host latency ticks (even changing link quality) leave `host` and local unaffected,
    // while notifying only the window viewing `host-b`.
    reset();
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "host-b", "ms": 250}),
    );
    wait_until(
        &mut visual,
        "other-host slow flip notifies other window",
        |visual| {
            clients.read_with(visual, |clients, _| clients.link_quality("host-b"))
                == LinkQuality::Slow
                && other_root_notifies.load(Ordering::SeqCst) > 0
        },
    );
    assert_eq!(client_state_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(host_sidebar_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(host_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(local_root_notifies.load(Ordering::SeqCst), 0);

    // 3. Same-host link-quality transitions (amber >= 200 and < 180, red >= 500 and < 450) notify
    // the viewed window without running `sync_remote_state`, while hysteresis ticks stay silent.
    reset();
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "host", "ms": 200}),
    );
    wait_until(
        &mut visual,
        "same-host slow flip notifies host window",
        |visual| {
            clients.read_with(visual, |clients, _| clients.link_quality("host"))
                == LinkQuality::Slow
                && host_root_notifies.load(Ordering::SeqCst) > 0
        },
    );
    assert_eq!(client_state_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(host_sidebar_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(other_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(local_root_notifies.load(Ordering::SeqCst), 0);

    for (ms, quality, step) in [
        (
            500,
            LinkQuality::Poor,
            "same-host red flip notifies host window",
        ),
        (
            300,
            LinkQuality::Slow,
            "same-host red clear notifies host window",
        ),
    ] {
        reset();
        fake.emit(
            "remote/latency",
            serde_json::json!({"computer": "host", "ms": ms}),
        );
        wait_until(&mut visual, step, |visual| {
            clients.read_with(visual, |clients, _| clients.link_quality("host")) == quality
                && host_root_notifies.load(Ordering::SeqCst) > 0
        });
        assert_eq!(client_state_notifies.load(Ordering::SeqCst), 0);
        assert_eq!(host_sidebar_notifies.load(Ordering::SeqCst), 0);
        assert_eq!(other_root_notifies.load(Ordering::SeqCst), 0);
        assert_eq!(local_root_notifies.load(Ordering::SeqCst), 0);
    }

    reset();
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "host", "ms": 185}),
    );
    wait_until(&mut visual, "hysteresis sample stored", |visual| {
        clients.read_with(visual, |clients, _| clients.latency("host") == Some(185))
    });
    assert_eq!(
        clients.read_with(&visual, |clients, _| clients.link_quality("host")),
        LinkQuality::Slow
    );
    assert_eq!(host_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(host_sidebar_notifies.load(Ordering::SeqCst), 0);

    reset();
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "host", "ms": 179}),
    );
    wait_until(&mut visual, "slow clear notifies host window", |visual| {
        clients.read_with(visual, |clients, _| clients.link_quality("host")) == LinkQuality::Good
            && host_root_notifies.load(Ordering::SeqCst) > 0
    });
    assert_eq!(client_state_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(host_sidebar_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(other_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(local_root_notifies.load(Ordering::SeqCst), 0);

    // 4. With the computer picker open, same-host latency changes refresh the picker without
    // running `sync_remote_state`, while other-host and duplicate ticks stay silent.
    host_win
        .update(&mut visual, |root, _, cx| {
            root.remote_client.ui.picker_open = true;
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("COMPUTER_PICKER_LATENCY_BARS")
        .is_some());

    reset();
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "host-b", "ms": 240}),
    );
    wait_until(
        &mut visual,
        "other-host latency ignored by open picker",
        |visual| clients.read_with(visual, |clients, _| clients.latency("host-b") == Some(240)),
    );
    assert_eq!(host_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(other_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(local_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(host_sidebar_notifies.load(Ordering::SeqCst), 0);

    reset();
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "host", "ms": 65}),
    );
    wait_until(
        &mut visual,
        "open picker refreshes on same-host latency",
        |visual| {
            clients.read_with(visual, |clients, _| clients.latency("host") == Some(65))
                && host_root_notifies.load(Ordering::SeqCst) > 0
        },
    );
    assert_eq!(client_state_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(host_sidebar_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(other_root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(local_root_notifies.load(Ordering::SeqCst), 0);
    assert!(visual
        .debug_bounds("COMPUTER_PICKER_LATENCY_BARS")
        .is_some());

    reset();
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "host", "ms": 65}),
    );
    visual.run_until_parked();
    assert_eq!(host_root_notifies.load(Ordering::SeqCst), 0);

    // 5. Non-`apply()` `ClientState` notifications (such as `refresh`) still notify observers
    // and drive `sync_remote_state`.
    reset();
    clients.update(&mut visual, |clients, cx| clients.refresh(cx));
    wait_until(
        &mut visual,
        "non-apply ClientState refresh syncs remote",
        |visual| {
            client_state_notifies.load(Ordering::SeqCst) > 0
                && host_sidebar_notifies.load(Ordering::SeqCst) > 0
                && host_root_notifies.load(Ordering::SeqCst) > 0
                && !clients.read_with(visual, |clients, _| clients.loading)
        },
    );
}

#[test]
fn remote_auto_take_recovers_after_occupied_and_release_frames_coalesced_in_same_wake_window() {
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    *fake.controller.lock().unwrap() = TerminalController::None;
    fake.fail_claim.store(true, Ordering::SeqCst);

    let window = add_window(&mut cx, &store, temp.path(), "coalesced-auto-take-recovery");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    wait_until(&mut visual, "initial free claim fails once", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        fake.claims.lock().unwrap().len() == 1
            && visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none()
            && visual.debug_bounds("GLOBAL_TOAST").is_some()
            && window
                .read_with(visual, |root, _| {
                    root.remote_client
                        .workspace()
                        .and_then(|ws| ws.terminals.get("s"))
                        .is_some_and(|pane| pane.auto_taken && pane.control_failed)
                })
                .unwrap()
    });
    fake.frame_entries.lock().unwrap()[0]
        .recv_timeout(Duration::from_secs(5))
        .unwrap();

    let mirror = window
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal
                .clone()
        })
        .unwrap();
    let (cols, rows) = mirror.size();
    fn wait_mirror(label: &str, mut pred: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !pred() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {label}"
            );
            std::thread::yield_now();
        }
    }

    // 1. An uninterrupted free episode must not retry `IfFree` across subsequent output wakes.
    for i in 0..5 {
        fake.frame_senders.lock().unwrap()[0]
            .send(Ok(TerminalFrame::Output {
                seq: fake.next_seq(),
                bytes: format!("\r\nstill-free-{i}").into_bytes().into(),
            }))
            .unwrap();
        fake.frame_entries.lock().unwrap()[0]
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
    }
    for _ in 0..2 {
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
    }
    assert_eq!(fake.claims.lock().unwrap().len(), 1);
    assert!(fake.takes.lock().unwrap().is_empty());
    assert_eq!(mirror.control().controller, TerminalController::None);
    assert!(window
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"].auto_taken
        })
        .unwrap());

    // 2. Deliver occupied (`Desktop`) and then release (`None`) frames BEFORE advancing the 4 ms
    // test clock: the next `IfFree` fires, returns `Ok` while `Other laptop` wins the race
    // (leaving `auto_taken=true` and `control_failed=false` with no manual take button).
    fake.fail_claim.store(false, Ordering::SeqCst);
    let contender = TerminalController::Browser {
        channel: 0,
        name: "Other laptop".into(),
    };
    let hook_contender = contender.clone();
    *fake.on_claim.lock().unwrap() = Some(Box::new(move |fake| {
        *fake.controller.lock().unwrap() = hook_contender.clone();
    }));

    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        }))
        .unwrap();
    fake.frame_entries.lock().unwrap()[0]
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    wait_mirror("mirror applies coalesced occupied frame", || {
        mirror.control().desktop()
    });

    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::None,
        }))
        .unwrap();
    fake.frame_entries.lock().unwrap()[0]
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    wait_mirror("mirror applies coalesced release frame", || {
        mirror.control().controller == TerminalController::None
    });

    // Advance the clock once to process the coalesced wake: triggers claim #2 (`Ok`, `contender`
    // wins and sends `Resized(contender)`), without advancing the clock again.
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(4));
    visual.run_until_parked();
    assert_eq!(fake.claims.lock().unwrap().len(), 2);
    assert!(fake.takes.lock().unwrap().is_empty());

    // 3. Now `auto_taken=true` and `control_failed=false` (prior claim returned `Ok`). Deliver
    // the occupied `Browser` frame and a subsequent `None` release frame BEFORE advancing the
    // 4 ms test clock so `reconcile_auto_take` never observes the occupied state.
    fake.frame_entries.lock().unwrap()[0]
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    wait_mirror("mirror applies contender occupied frame", || {
        mirror.control().controller == contender
    });

    *fake.controller.lock().unwrap() = TerminalController::None;
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::None,
        }))
        .unwrap();
    fake.frame_entries.lock().unwrap()[0]
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    wait_mirror("mirror applies release after contender", || {
        mirror.control().controller == TerminalController::None
    });

    // Repaint without advancing the 4 ms wake timer so debug bounds reflect the
    // settled `None` controller rather than a transient render from claim #2's `cx.notify()`.
    window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
    visual.run_until_parked();

    // Prove the pre-wake state: `auto_taken` is still true, `control_failed` is false (no manual
    // take button), and the mirror is already back at `None`.
    assert_eq!(fake.claims.lock().unwrap().len(), 2);
    assert!(window
        .read_with(&visual, |root, _| {
            let pane = &root.remote_client.workspace().unwrap().terminals["s"];
            pane.auto_taken && !pane.control_failed
        })
        .unwrap());
    assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    assert!(visual.debug_bounds("CONTROL_BAR").is_none());

    // Advancing the 4 ms wake timer must recognize the intervening occupied episode, issue
    // exactly one new `IfFree` claim, never force-take, and restore interactive keyboard input.
    wait_until(
        &mut visual,
        "coalesced occupied-then-release recovers via one IfFree claim",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            fake.claims.lock().unwrap().len() == 3
                && mirror.control().desktop()
                && visual.debug_bounds("CONTROL_BAR").is_none()
                && visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none()
                && visual.debug_bounds("GLOBAL_TOAST").is_none()
                && window
                    .read_with(visual, |root, cx| {
                        let pane = &root.remote_client.workspace().unwrap().terminals["s"];
                        !pane.auto_taken
                            && !pane.control_failed
                            && root.session_is_interactive("s", cx)
                    })
                    .unwrap()
        },
    );
    fake.frame_entries.lock().unwrap()[0]
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert_eq!(fake.claims.lock().unwrap().len(), 3);
    assert!(fake.takes.lock().unwrap().is_empty());

    fake.input.lock().unwrap().clear();
    window
        .update(&mut visual, |root, window, cx| {
            assert!(root.remote_client.focus_remote_terminal("s", window, cx));
        })
        .unwrap();
    visual.simulate_keystrokes("ok");
    visual.run_until_parked();
    let typed: Vec<u8> = fake
        .input
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(_, bytes)| bytes.iter().copied())
        .collect();
    assert_eq!(typed, b"ok");
    assert_eq!(fake.claims.lock().unwrap().len(), 3);
    assert!(fake.takes.lock().unwrap().is_empty());
}

#[test]
fn load_maps_sleep_suspended_overview_after_follow_to_reconnecting_and_recovers_on_wake() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_store, fake, clients) = fixture(&mut cx, temp.path());

    // Part 1: remote_follow succeeds (parked route seeded from cache) while remote_overview fails
    // with the daemon's sleep-suspended error -> stays Reconnecting (not Unreachable), then
    // recovers to Connected + fresh overview when Wake emits remote/connection and remote/overview.
    // Use a computer id not already attention-followed by `fixture()` so `Acquire` triggers `load()`.
    fake.follows.lock().unwrap().clear();
    let overview_before = fake.overview_calls.load(Ordering::SeqCst);
    *fake.fail_overview_error.lock().unwrap() =
        Some("Remote access is suspended while this computer is sleeping.".into());
    let lease = clients.read_with(&cx, |clients, _| clients.follow("sleep-host".into()));
    cx.run_until_parked();
    assert_eq!(
        *fake.follows.lock().unwrap(),
        vec![("sleep-host".into(), true)]
    );
    assert_eq!(
        fake.overview_calls.load(Ordering::SeqCst),
        overview_before + 1
    );
    assert!(
        clients.read_with(&cx, |clients, _| clients.connection("sleep-host"))
            == Connection::Reconnecting,
        "follow succeeded + overview sleep error must report Reconnecting, not Unreachable"
    );

    // Wake pushes remote/connection connected + fresh overview.
    *fake.fail_overview_error.lock().unwrap() = None;
    let mut fresh = fake.overview.lock().unwrap().clone();
    fresh.sessions.get_mut("s").unwrap().title = "After Wake".into();
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "sleep-host", "state": "connected"}),
    );
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer": "sleep-host", "overview": fresh}),
    );
    cx.run_until_parked();
    assert!(
        clients.read_with(&cx, |clients, _| clients.connection("sleep-host"))
            == Connection::Connected
    );
    assert_eq!(
        clients.read_with(&cx, |clients, _| clients.overviews["sleep-host"].sessions
            ["s"]
            .title
            .clone()),
        "After Wake"
    );
    drop(lease);
    cx.run_until_parked();

    // Part 2: remote_follow itself fails (cold with no cached route while sleeping) -> Unreachable.
    *fake.fail_follow_error.lock().unwrap() =
        Some("Remote access is suspended while this computer is sleeping.".into());
    let cold_lease = clients.read_with(&cx, |clients, _| clients.follow("cold".into()));
    cx.run_until_parked();
    assert!(
        clients.read_with(&cx, |clients, _| clients.connection("cold")) == Connection::Unreachable,
        "failed remote_follow while sleeping must map to Unreachable"
    );
    drop(cold_lease);
}

#[test]
fn remote_lightweight_projects_capability_gating_and_keep_members() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());

    // 1. Older host (lacks optionalProjectPath, updateProject, keepProjectMembers).
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "remote-proj-compat");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let plus = visual.debug_bounds("SIDEBAR_NEW_PROJECT").unwrap();
    visual.simulate_click(plus.center(), Default::default());
    visual.run_until_parked();
    visual.simulate_input("RequiresDir");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert!(
        action_trace(&fake, "createProject").is_empty(),
        "older host lacking optionalProjectPath must not send createProject without path"
    );
    assert!(
        visual.debug_bounds("HOST_FOLDER_MENU").is_some(),
        "pressing Enter without a directory on an older host opens FolderPicker"
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // Older host delete popup omits Archive tabs secondary button (legacy 2-action dialog).
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .open_delete_project("p".into(), window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some());
    assert!(visual.debug_bounds("confirm-archive-tabs").is_none());
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client.cancel_delete_project(window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // 2. Modern host with optionalProjectPath, updateProject, and keepProjectMembers.
    let temp2 = tempfile::tempdir().unwrap();
    let mut cx2 = TestAppContext::single();
    let (store2, fake2, _) = fixture(&mut cx2, temp2.path());
    enable_front_page(&fake2);
    {
        let mut features = fake2.features.lock().unwrap();
        features.push("optionalProjectPath".into());
        features.push("updateProject".into());
        features.push("keepProjectMembers".into());
    }
    let window2 = add_window(&mut cx2, &store2, temp2.path(), "remote-proj-modern");
    let modern_catalog = || {
        serde_json::json!({
            "roles": [],
            "runtimes": [],
            "accounts": [],
            "activeAccount": "",
            "crews": [],
            "projects": [{"id": "p", "name": "Remote project", "path": "C:\\work"}],
            "recentFolders": ["C:\\work"]
        })
    };
    fake2.queue_result("catalog", Ok(modern_catalog()));
    fake2.queue_result("catalog", Ok(modern_catalog()));
    fake2.queue_result("catalog", Ok(modern_catalog()));
    window2.update(&mut cx2, choose_host).unwrap();
    cx2.run_until_parked();
    let mut visual2 = VisualTestContext::from_window(window2.into(), &cx2);
    visual2.simulate_resize(size(px(1440.), px(900.)));
    visual2.run_until_parked();

    // Unbound inline create sends createProject with path: null.
    let plus = visual2.debug_bounds("SIDEBAR_NEW_PROJECT").unwrap();
    visual2.simulate_click(plus.center(), Default::default());
    visual2.run_until_parked();
    visual2.simulate_input("Remote Notes");
    visual2.simulate_keystrokes("enter");
    wait_until(&mut visual2, "remote createProject sent", |_| {
        !action_trace(&fake2, "createProject").is_empty()
    });
    let create_req = action_trace(&fake2, "createProject").pop().unwrap();
    assert_eq!(create_req["name"], "Remote Notes");
    assert!(create_req.get("path").is_none() || create_req["path"].is_null());

    // Inline edit sends updateProject with cleared path: null.
    let sidebar2 = window2
        .read_with(&visual2, |root, _| root.front_page_sidebar())
        .unwrap();
    visual2.update(|window, cx| {
        sidebar2.update(cx, |sidebar, cx| {
            sidebar.start_edit_project(
                "p".into(),
                "Remote project".into(),
                Some("C:\\work".into()),
                window,
                cx,
            );
        });
    });
    visual2.run_until_parked();
    let clear = visual2
        .debug_bounds("SIDEBAR_PROJECT_EDITOR_CLEAR")
        .unwrap();
    visual2.simulate_click(clear.center(), Default::default());
    visual2.run_until_parked();
    visual2.simulate_keystrokes("tab");
    visual2.simulate_keystrokes("enter");
    wait_until(&mut visual2, "remote updateProject sent", |_| {
        !action_trace(&fake2, "updateProject").is_empty()
    });
    let update_req = action_trace(&fake2, "updateProject").pop().unwrap();
    assert_eq!(update_req["project"], "p");
    assert!(
        update_req.get("name").is_none(),
        "path-only edit omits unchanged name: {update_req}"
    );
    assert!(update_req["path"].is_null());

    // 3-action delete popup -> Keep in Recents sends keepMembers: true, force: false.
    window2
        .update(&mut visual2, |root, window, cx| {
            root.remote_client
                .open_delete_project("p".into(), window, cx);
        })
        .unwrap();
    visual2.run_until_parked();
    assert!(visual2.debug_bounds("confirm-archive-tabs").is_some());
    let keep = visual2.debug_bounds("confirm-submit").unwrap();
    visual2.simulate_click(keep.center(), Default::default());
    wait_until(&mut visual2, "remote deleteProject sent", |_| {
        !action_trace(&fake2, "deleteProject").is_empty()
    });
    let delete_req = action_trace(&fake2, "deleteProject").pop().unwrap();
    assert_eq!(delete_req["project"], "p");
    assert_eq!(delete_req["force"], false);
    assert_eq!(delete_req["keepMembers"], true);
}

#[test]
fn remote_edit_fetches_live_catalog_for_delayed_and_host_updated_projects_without_wiping_path() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut features = fake.features.lock().unwrap();
        features.push("optionalProjectPath".into());
        features.push("updateProject".into());
        features.push("keepProjectMembers".into());
    }
    // Initial connection: simulate delayed/unavailable catalog so overview arrives with "p"
    // missing from cached catalog paths.
    fake.queue_result("catalog", Err(ClientError::msg("catalog delayed")));
    let window = add_window(&mut cx, &store, temp.path(), "remote-edit-fresh-catalog");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let sidebar = window
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();

    // 1. Delayed catalog: opening Edit fetches fresh catalog revealing C:\host-bound,
    // and renaming without touching directory omits `path` (never clears it).
    fake.queue_result(
        "catalog",
        Ok(serde_json::json!({
            "roles": [],
            "runtimes": [],
            "accounts": [],
            "activeAccount": "",
            "crews": [],
            "projects": [{"id": "p", "name": "Remote project", "path": "C:\\host-bound"}],
            "recentFolders": ["C:\\host-bound"]
        })),
    );
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_edit_project("p".into(), "Remote project".into(), None, window, cx);
        });
    });
    wait_until(
        &mut visual,
        "fresh catalog resolved into editor",
        |visual| {
            visual.read(|cx| sidebar.read(cx).project_editor_cwd() == Some(Some("C:\\host-bound")))
        },
    );
    visual.simulate_input("Renamed Remote");
    visual.simulate_keystrokes("enter");
    wait_until(&mut visual, "name-only remote updateProject sent", |_| {
        !action_trace(&fake, "updateProject").is_empty()
    });
    let req1 = action_trace(&fake, "updateProject").pop().unwrap();
    assert_eq!(req1["project"], "p");
    assert_eq!(req1["name"], "Renamed Remote");
    assert!(
        req1.get("path").is_none(),
        "name-only remote edit must omit path so host cwd is preserved: {req1}"
    );

    // 2. Host-side update: host changes project's directory out-of-band to C:\host-rebound.
    // Opening Edit again refreshes catalog and shows the new path instead of the stale one.
    fake.queue_result(
        "catalog",
        Ok(serde_json::json!({
            "roles": [],
            "runtimes": [],
            "accounts": [],
            "activeAccount": "",
            "crews": [],
            "projects": [{"id": "p", "name": "Renamed Remote", "path": "C:\\host-rebound"}],
            "recentFolders": ["C:\\host-rebound"]
        })),
    );
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_edit_project("p".into(), "Renamed Remote".into(), None, window, cx);
        });
    });
    wait_until(
        &mut visual,
        "host-side path update reflected in editor",
        |visual| {
            visual
                .read(|cx| sidebar.read(cx).project_editor_cwd() == Some(Some("C:\\host-rebound")))
        },
    );
}

#[test]
fn remote_delete_prompts_for_unhydrated_tab_and_unknown_older_host_emptiness() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    // Older archive-only host (no keepProjectMembers).
    let window = add_window(&mut cx, &store, temp.path(), "remote-delete-conservative");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let sidebar = window
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();

    // Case A: Overview has a real child tab under "p", but UI presentation is unhydrated.
    let mut with_unhydrated = fake.overview.lock().unwrap().clone();
    with_unhydrated.tabs.push(runner_core::companion::Tab {
        id: "unhydrated-tab".into(),
        project: Some("p".into()),
        name: "Stopped tab".into(),
        pinned: false,
        panes: runner_core::companion::Pane::Leaf {
            session: Some("unhydrated-session".into()),
        },
        shells: Vec::new(),
        has_local_files: false,
    });
    with_unhydrated.sidebar = Some(vec![
        runner_core::companion::SidebarNode {
            kind: runner_core::companion::SidebarNodeKind::Project,
            id: "p".into(),
            parent: None,
            position: 0,
            pinned_position: None,
        },
        runner_core::companion::SidebarNode {
            kind: runner_core::companion::SidebarNodeKind::Tab,
            id: "unhydrated-tab".into(),
            parent: Some("p".into()),
            position: 0,
            pinned_position: None,
        },
    ]);
    *fake.overview.lock().unwrap() = with_unhydrated.clone();
    visual.update(|_, cx| {
        let remote_clients = store.read(cx).remote_clients.clone();
        remote_clients.update(cx, |clients, cx| {
            clients.overviews.insert("host".into(), with_unhydrated);
            cx.notify();
        });
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_remote_presentation(HashMap::new(), HashMap::new(), None, cx);
        });
    });
    visual.run_until_parked();

    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.test_delete_project_menu_action("p".into(), window, cx);
        });
    });
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some(),
        "unhydrated remote child tab must open confirmation instead of immediate delete"
    );
    assert!(action_trace(&fake, "deleteProject").is_empty());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());

    // Case B: Older archive-only host with sidebar == None cannot prove emptiness safely.
    let mut no_sidebar = fake.overview.lock().unwrap().clone();
    no_sidebar.tabs.clear();
    no_sidebar.missions.clear();
    no_sidebar.sidebar = None;
    *fake.overview.lock().unwrap() = no_sidebar.clone();
    visual.update(|_, cx| {
        let remote_clients = store.read(cx).remote_clients.clone();
        remote_clients.update(cx, |clients, cx| {
            clients.overviews.insert("host".into(), no_sidebar);
            cx.notify();
        });
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.test_delete_project_menu_action("p".into(), window, cx);
        });
    });
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some(),
        "older archive-only host without sidebar tree must keep confirmation dialog"
    );
    assert!(action_trace(&fake, "deleteProject").is_empty());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());

    // Case C: Older archive-only host WITH a fully populated zero-child sidebar snapshot must
    // still open Archive confirmation (a stale empty snapshot could otherwise silently archive
    // a newly-filed stopped tab on the host).
    let mut populated_empty = fake.overview.lock().unwrap().clone();
    populated_empty.tabs.clear();
    populated_empty.missions.clear();
    populated_empty.sidebar = Some(vec![runner_core::companion::SidebarNode {
        kind: runner_core::companion::SidebarNodeKind::Project,
        id: "p".into(),
        parent: None,
        position: 0,
        pinned_position: None,
    }]);
    *fake.overview.lock().unwrap() = populated_empty.clone();
    visual.update(|_, cx| {
        let remote_clients = store.read(cx).remote_clients.clone();
        remote_clients.update(cx, |clients, cx| {
            clients.overviews.insert("host".into(), populated_empty);
            cx.notify();
        });
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.test_delete_project_menu_action("p".into(), window, cx);
        });
    });
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some(),
        "older archive-only host must confirm even when cached sidebar shows zero children"
    );
    assert!(visual.debug_bounds("confirm-archive-tabs").is_none());
    assert!(
        action_trace(&fake, "deleteProject").is_empty(),
        "no deleteProject action may be sent before confirmation on archive-only host"
    );
}

#[test]
fn remote_project_menu_and_hover_refresh_path_across_host_side_updates_without_edit() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let mut features = fake.features.lock().unwrap();
        features.push("optionalProjectPath".into());
        features.push("updateProject".into());
        features.push("keepProjectMembers".into());
    }
    let catalog_for_path = |path: &str| {
        serde_json::json!({
            "roles": [],
            "runtimes": [],
            "accounts": [],
            "activeAccount": "",
            "crews": [],
            "projects": [{"id": "p", "name": "Remote project", "path": path}],
            "recentFolders": []
        })
    };
    // Initial connection loads C:\work-a.
    fake.queue_result("catalog", Ok(catalog_for_path("C:\\work-a")));
    let window = add_window(&mut cx, &store, temp.path(), "remote-menu-path-refresh");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let sidebar = window
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();

    // 1. First menu opening reflects C:\work-a.
    fake.queue_result("catalog", Ok(catalog_for_path("C:\\work-a")));
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.test_open_project_menu("p", "Remote project", window, cx);
        });
    });
    wait_until(
        &mut visual,
        "first menu header shows C:\\work-a",
        |visual| {
            visual.read(|cx| {
                sidebar
                    .read(cx)
                    .test_context_menu_items(cx)
                    .is_some_and(|items| {
                        items.first().is_some_and(|item| {
                            item.is_header() && item.tooltip.as_deref() == Some("C:\\work-a")
                        })
                    })
            })
        },
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.read(|cx| sidebar.read(cx).test_context_menu_items(cx).is_none()));

    // 2. Host replaces project's directory out-of-band (same project ID, no Overview change,
    //    no Edit opened). Opening the menu again refreshes catalog and shows C:\work-b.
    fake.queue_result("catalog", Ok(catalog_for_path("C:\\work-b")));
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.test_open_project_menu("p", "Remote project", window, cx);
        });
    });
    wait_until(
        &mut visual,
        "second menu header refreshes to C:\\work-b",
        |visual| {
            visual.read(|cx| {
                sidebar
                    .read(cx)
                    .test_context_menu_items(cx)
                    .is_some_and(|items| {
                        items.first().is_some_and(|item| {
                            item.is_header() && item.tooltip.as_deref() == Some("C:\\work-b")
                        })
                    })
                    && sidebar.read(cx).test_remote_project_path("p") == Some(Some("C:\\work-b"))
            })
        },
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // 3. Host clears project's directory out-of-band to unbound (""). Hovering the project row
    //    refreshes cached hover metadata to None, and a subsequent menu opening omits the header.
    fake.queue_result("catalog", Ok(catalog_for_path("")));
    let project_bounds = visual
        .debug_bounds("SIDEBAR_PROJECT:p")
        .expect("remote project row rendered");
    visual.simulate_mouse_move(project_bounds.center(), None, Default::default());
    wait_until(
        &mut visual,
        "hover refreshes cleared remote path",
        |visual| visual.read(|cx| sidebar.read(cx).test_remote_project_path("p") == Some(None)),
    );

    fake.queue_result("catalog", Ok(catalog_for_path("")));
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.test_open_project_menu("p", "Remote project", window, cx);
        });
    });
    wait_until(
        &mut visual,
        "menu omits path header after remote clear",
        |visual| {
            visual.read(|cx| {
                sidebar
                    .read(cx)
                    .test_context_menu_items(cx)
                    .is_some_and(|items| items.first().is_some_and(|item| !item.is_header()))
            })
        },
    );
}

#[test]
fn remote_shell_placement_and_control_failures_emit_actionable_toasts_without_bottom_bars() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    *fake.controller.lock().unwrap() = TerminalController::Browser {
        channel: 0,
        name: "Mac Studio".into(),
    };
    let window = add_window(&mut cx, &store, temp.path(), "remote-feedback-toasts");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1280.), px(800.)));
    visual.run_until_parked();

    // 1. ControlBar renders as a quiet 34px themed pane strip.
    let taken_back = visual
        .debug_bounds("CONTROL_BAR")
        .expect("ControlBar strip must render when host holds control");
    assert_eq!(taken_back.size.height, px(34.));
    assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());

    // 2. Shell placement refusal emits a bottom-right Error toast with inline Retry (no bottom bar
    //    or orphaned Retry sibling), and clicking TOAST_ACTION retries layout without spawning a second shell.
    fake.queue_result("layout", Err(ClientError::msg("Placement refused")));
    window
        .update(&mut visual, |root, _, cx| {
            let draft = root.front_page_layout().unwrap().clone();
            root.remote_start_shell(draft, None, (80, 24), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_ACTION_ERROR").is_none());
    let toast = visual
        .debug_bounds("GLOBAL_TOAST")
        .expect("shell placement refusal must emit bottom-right toast");
    let viewport = visual.update(|window, _| window.viewport_size());
    assert!((viewport.width - toast.right() - px(20.)).abs() <= px(1.5));
    assert!((viewport.height - toast.bottom() - px(20.)).abs() <= px(1.5));
    let retry_action = visual
        .debug_bounds("TOAST_ACTION")
        .expect("shell placement refusal toast must carry inline Retry action");
    assert_eq!(fake.request_count("startShell"), 1);
    assert_eq!(fake.request_count("layout"), 1);

    visual.simulate_click(retry_action.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        fake.request_count("startShell"),
        1,
        "inline Retry must reuse the already-started remote shell"
    );
    assert_eq!(
        fake.request_count("layout"),
        2,
        "inline Retry must re-issue the layout placement call"
    );
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());

    // 3. Failed take-control emits a bottom-right Error toast with inline Retry (never REMOTE_CONTROL_FAILED),
    //    clicking TOAST_ACTION retries take_remote_control, and dismissing clears pane.control_failed.
    fake.fail_take.store(true, Ordering::SeqCst);
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client.take_remote_control("s", cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());
    assert!(
        visual.debug_bounds("TOAST_ACTION").is_some(),
        "failed take-control toast must expose inline Retry action"
    );
    assert_eq!(fake.takes.lock().unwrap().len(), 1);

    // Dismissing via × clears control_failed cleanly.
    let close = visual.debug_bounds("GLOBAL_TOAST_CLOSE").unwrap();
    visual.simulate_click(close.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    window
        .read_with(&visual, |root, _| {
            assert!(!root.remote_client.workspace().unwrap().terminals["s"].control_failed);
        })
        .unwrap();

    // Failing again and clicking inline Retry triggers take_remote_control and clears on success.
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client.take_remote_control("s", cx);
        })
        .unwrap();
    visual.run_until_parked();
    let retry_control = visual.debug_bounds("TOAST_ACTION").unwrap();
    fake.fail_take.store(false, Ordering::SeqCst);
    visual.simulate_click(retry_control.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(fake.takes.lock().unwrap().len(), 3);
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    assert!(visual.debug_bounds("REMOTE_CONTROL_FAILED").is_none());
    window
        .read_with(&visual, |root, _| {
            assert!(!root.remote_client.workspace().unwrap().terminals["s"].control_failed);
        })
        .unwrap();

    // 4. Stale RetryRemoteShell after disconnect/reconnect: first confirm the previous layout via
    //    overview push so a new shell start can run, queue a layout failure, then disconnect.
    //    Disconnect clears shell_placement and must invalidate the RetryRemoteShell toast immediately;
    //    clicking a stale RetryRemoteShell button after reconnect must NEVER start a second shell
    //    or write a stale layout.
    let mut confirmed = overview();
    confirmed.tabs[0].shells.push("started-session".into());
    fake.set_overview(confirmed);
    visual.run_until_parked();
    fake.queue_result("layout", Err(ClientError::msg("Placement refused again")));
    window
        .update(&mut visual, |root, _, cx| {
            let draft = root.front_page_layout().unwrap().clone();
            root.remote_start_shell(draft, None, (80, 24), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(fake.request_count("startShell"), 2);
    assert_eq!(fake.request_count("layout"), 3);
    assert!(visual.debug_bounds("TOAST_ACTION").is_some());

    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"reconnecting","error":"route dropped"}),
    );
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("GLOBAL_TOAST").is_none(),
        "disconnect clearing shell_placement must invalidate the RetryRemoteShell toast"
    );

    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected"}),
    );
    visual.run_until_parked();
    // Even if a stale RetryRemoteShell toast is present after reconnect, render suppresses its
    // action button and invoking it directly must be a safe no-op.
    window
        .update(&mut visual, |root, _, cx| {
            root.show_remote_action_error(
                "host".into(),
                "layout:remote-tab".into(),
                "Stale placement error".into(),
                Some(("host".into(), "started-session".into(), "remote-tab".into())),
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("TOAST_ACTION").is_none(),
        "stale RetryRemoteShell must not render an actionable Retry button"
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.invoke_toast_action(
                crate::toast::ToastActionKind::RetryRemoteShell {
                    computer_id: "host".into(),
                    session_id: "started-session".into(),
                    tab_id: "remote-tab".into(),
                },
                window,
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        fake.request_count("startShell"),
        2,
        "stale RetryRemoteShell must never take the fresh startShell branch"
    );
    assert_eq!(
        fake.request_count("layout"),
        3,
        "stale RetryRemoteShell must never write an obsolete layout"
    );

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_two_pane_control_failures_isolate_ownership_replacement_and_hidden_retry() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let mut data = overview();
    data.sessions
        .insert("s2".into(), data.sessions["s"].clone());
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "column",
        "sizes": [0.5, 0.5],
        "a": {"session": "s"},
        "b": {"session": "s2"}
    }))
    .unwrap();
    fake.set_overview(data);
    *fake.controller.lock().unwrap() = TerminalController::Browser {
        channel: 0,
        name: "Mac Studio".into(),
    };

    let window = add_window(&mut cx, &store, temp.path(), "two-pane-control-failures");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1280.), px(800.)));
    visual.run_until_parked();

    // 1. Pane A ("s") fails, then Pane B ("s2") fails: replacing A's toast clears ONLY A's
    //    control_failed so A's flag never outlives its toast while B's stays active.
    fake.fail_take.store(true, Ordering::SeqCst);
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client.take_remote_control("s", cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            let ws = root.remote_client.workspace().unwrap();
            assert!(ws.terminals["s"].control_failed);
            assert!(!ws.terminals["s2"].control_failed);
        })
        .unwrap();

    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client.take_remote_control("s2", cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            let ws = root.remote_client.workspace().unwrap();
            assert!(
                !ws.terminals["s"].control_failed,
                "replacing pane A's toast must clear pane A's control_failed"
            );
            assert!(ws.terminals["s2"].control_failed);
            let toast = root.toasts.active().expect("pane B toast active");
            assert_eq!(
                toast.owner,
                Some(crate::toast::ToastOwner::RemoteControl {
                    computer_id: "host".into(),
                    session_id: "s2".into(),
                })
            );
        })
        .unwrap();

    // 2. Pane A ("s") retries and SUCCEEDS while Pane B's error toast is active:
    //    it must NOT dismiss Pane B's error toast or Retry action.
    fake.fail_take.store(false, Ordering::SeqCst);
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client.take_remote_control("s", cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("TOAST_ACTION").is_some(),
        "pane A succeeding must not dismiss pane B's failure toast or Retry button"
    );
    window
        .read_with(&visual, |root, _| {
            let ws = root.remote_client.workspace().unwrap();
            assert!(ws.terminals["s2"].control_failed);
            assert_eq!(
                root.toasts.active().and_then(|toast| toast.owner.clone()),
                Some(crate::toast::ToastOwner::RemoteControl {
                    computer_id: "host".into(),
                    session_id: "s2".into(),
                })
            );
        })
        .unwrap();

    // 3. Closing an actionless failure toast for Pane B clears ONLY Pane B's control_failed,
    //    leaving Pane A's flag untouched.
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client
                .workspace_mut()
                .unwrap()
                .terminals
                .get_mut("s")
                .unwrap()
                .control_failed = true;
            root.remote_client
                .workspace_mut()
                .unwrap()
                .terminals
                .get_mut("s2")
                .unwrap()
                .control_failed = true;
            root.show_remote_control_failed("host".into(), "s2".into(), false, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("TOAST_ACTION").is_none());
    let close = visual.debug_bounds("GLOBAL_TOAST_CLOSE").unwrap();
    visual.simulate_click(close.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            let ws = root.remote_client.workspace().unwrap();
            assert!(!ws.terminals["s2"].control_failed);
            assert!(
                ws.terminals["s"].control_failed,
                "closing pane B's actionless failure must not clear pane A's flag"
            );
        })
        .unwrap();

    // 4. Hidden terminal guard: navigating to a mission on the same host invalidates the
    //    global RetryRemoteControl toast, and clicking a Retry button for a hidden terminal
    //    never takes control.
    fake.fail_take.store(true, Ordering::SeqCst);
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client.take_remote_control("s", cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("TOAST_ACTION").is_some());

    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Mission("remote-mission".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("GLOBAL_TOAST").is_none(),
        "navigating away from the tab must invalidate its RetryRemoteControl toast"
    );

    let takes_before = fake.takes.lock().unwrap().len();
    window
        .update(&mut visual, |root, _, cx| {
            root.show_remote_control_failed("host".into(), "s".into(), true, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("TOAST_ACTION").is_none(),
        "RetryRemoteControl must not render while its terminal is hidden behind a mission"
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.invoke_toast_action(
                crate::toast::ToastActionKind::RetryRemoteControl {
                    computer_id: "host".into(),
                    session_id: "s".into(),
                },
                window,
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        fake.takes.lock().unwrap().len(),
        takes_before,
        "invoking RetryRemoteControl while the terminal is hidden behind a mission must not take control"
    );
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());

    // 5. Maximized-neighbor guard: return to the split tab, fail take-control on pane A ("s"),
    //    then maximize pane B ("s2"). Maximizing B hides A, so A's Retry toast must immediately
    //    invalidate, subsequent failures while B is maximized must omit Retry, and invoking
    //    RetryRemoteControl for hidden A must never take control from its current controller.
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Tab("remote-tab".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    fake.fail_take.store(true, Ordering::SeqCst);
    window
        .update(&mut visual, |root, _, cx| {
            root.remote_client.take_remote_control("s", cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("TOAST_ACTION").is_some());

    let pane_b = window
        .read_with(&visual, |root, _| {
            root.front_page_layout()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("s2"))
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_maximize_pane(&pane_b, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("GLOBAL_TOAST").is_none(),
        "maximizing neighbor pane B must immediately invalidate hidden pane A's Retry toast"
    );
    window
        .read_with(&visual, |root, _| {
            assert!(!root.remote_client.workspace().unwrap().terminals["s"].control_failed);
        })
        .unwrap();

    // Even if a RetryRemoteControl toast is mounted while pane A is hidden behind maximized pane B,
    // render hides its Retry button and direct invocation sends zero take requests.
    let takes_while_maximized = fake.takes.lock().unwrap().len();
    window
        .update(&mut visual, |root, _, cx| {
            root.show_remote_control_failed("host".into(), "s".into(), true, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("TOAST_ACTION").is_none(),
        "RetryRemoteControl must not render while pane A is hidden behind maximized pane B"
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.invoke_toast_action(
                crate::toast::ToastActionKind::RetryRemoteControl {
                    computer_id: "host".into(),
                    session_id: "s".into(),
                },
                window,
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        fake.takes.lock().unwrap().len(),
        takes_while_maximized,
        "invoking RetryRemoteControl while pane A is hidden behind maximized pane B must not take control"
    );
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_launcher_shell_failures_render_exactly_one_feedback_tier() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let window = add_window(&mut cx, &store, temp.path(), "remote-launcher-single-tier");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1280.), px(800.)));
    visual.run_until_parked();

    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Launcher, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // Case 1: startShell fails before creating a shell (e.g. missing host folder).
    // Only the launcher's Tier 3 InlineAlert renders; zero duplicate global toast.
    fake.queue_result(
        "startShell",
        Err(ClientError::msg("Choose an accessible folder on the host.")),
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.test_start_launcher_terminal(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("INLINE_ALERT").is_some(),
        "pre-placement remote shell failure must render InlineAlert inside the launcher"
    );
    assert!(
        visual.debug_bounds("GLOBAL_TOAST").is_none(),
        "pre-placement remote shell failure must not emit a duplicate bottom-right toast"
    );
    window
        .read_with(&visual, |root, _| {
            assert!(root.toasts.active().is_none());
        })
        .unwrap();

    // Case 2: startShell succeeds, then layout placement fails (shell staged for Retry).
    // Only the Tier 1 bottom-right toast with inline Retry renders; zero duplicate InlineAlert.
    fake.queue_result("layout", Err(ClientError::msg("Placement refused")));
    window
        .update(&mut visual, |root, window, cx| {
            root.test_start_launcher_terminal(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(fake.request_count("startShell"), 2);
    assert_eq!(fake.request_count("layout"), 1);
    assert!(
        visual.debug_bounds("INLINE_ALERT").is_none(),
        "retryable shell placement failure owned by global toast must not duplicate InlineAlert"
    );
    let retry_btn = visual
        .debug_bounds("TOAST_ACTION")
        .expect("retryable shell placement failure must expose inline Retry in toast");

    // Clicking the toast Retry retries ONLY layout without starting a second shell.
    visual.simulate_click(retry_btn.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(fake.request_count("startShell"), 2);
    assert_eq!(fake.request_count("layout"), 2);
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());

    // Case 3: Settings round trip with a held startShell failure.
    // Start Terminal from the explicit remote Launcher, open Settings before the relay replies,
    // let startShell fail while Settings hides the launcher, then return within the 6s toast
    // window. Only the global toast may appear; the retained launcher must not also show InlineAlert.
    let mut confirmed = overview();
    confirmed.tabs[0].shells.push("started-session".into());
    fake.set_overview(confirmed);
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Launcher, cx);
        })
        .unwrap();
    visual.run_until_parked();

    let (release_start, start_gate) = mpsc::channel();
    let (start_entered_tx, start_entered_rx) = mpsc::channel();
    fake.action_gates
        .lock()
        .unwrap()
        .insert("startShell".into(), start_gate);
    *fake.action_started.lock().unwrap() = Some(start_entered_tx);
    fake.queue_result(
        "startShell",
        Err(ClientError::msg("Choose an accessible folder on the host.")),
    );

    window
        .update(&mut visual, |root, window, cx| {
            root.test_start_launcher_terminal(window, cx);
            root.open_this_computer_settings(None, window, cx);
        })
        .unwrap();
    let releaser = std::thread::spawn(move || {
        assert_eq!(
            start_entered_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            "startShell"
        );
        release_start.send(()).unwrap();
    });
    visual.run_until_parked();
    releaser.join().unwrap();

    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.route, crate::AppRoute::Settings);
            assert_eq!(
                root.toasts.active().map(|toast| toast.message.as_str()),
                Some("Choose an accessible folder on the host.")
            );
        })
        .unwrap();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());

    // Return to the retained remote Launcher within the 6s error toast window:
    // the toast stays visible while the retained launcher has no duplicate InlineAlert.
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(1));
    window
        .update(&mut visual, |root, window, cx| {
            root.leave_settings(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
    assert!(
        visual.debug_bounds("INLINE_ALERT").is_none(),
        "returning from Settings must not show a duplicate InlineAlert alongside the error toast"
    );

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_role_chat_renders_role_avatar_across_sidebar_pane_info_and_link_picker_with_legacy_fallback(
) {
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1619-remote-role-chat-")
        .tempdir()
        .unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    // Overview carries one renamed role chat with `roleHandle` and one older-host chat
    // omitting `roleHandle` entirely, plus a mission so link-picker chat choices are populated.
    let data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Remote project"}],
        "tabs": [
            {"id": "tab-legacy", "project": "p", "name": "Legacy host chat", "pinned": false, "panes": {"session": "s-legacy"}, "shells": []},
            {"id": "tab-role", "project": "p", "name": "Renamed design thread", "pinned": true, "panes": {"session": "s-role"}, "shells": []},
            {"id": "tab-role-shell", "project": "p", "name": "Ops shell", "pinned": true, "panes": {"session": "s-role-shell"}, "shells": []},
            {"id": "tab-shell", "project": "p", "name": "Plain shell", "pinned": true, "panes": {"session": "s-shell"}, "shells": []}
        ],
        "missions": [
            {"id": "m1", "title": "Remote mission", "project": "p", "crew": "Duo", "state": "running", "pinned": false, "members": [], "asks": [], "shells": []}
        ],
        "sessions": {
            "s-legacy": {
                "kind": "chat",
                "title": "Legacy host chat",
                "runtime": "codex",
                "status": "idle",
                "unread": false
            },
            "s-role": {
                "kind": "chat",
                "title": "Renamed design thread",
                "runtime": "claude-code",
                "roleHandle": "architect",
                "status": "idle",
                "unread": false
            },
            "s-role-shell": {
                "kind": "shell",
                "title": "Ops shell",
                "roleHandle": "shell-ops",
                "status": "idle",
                "unread": false
            },
            "s-shell": {
                "kind": "shell",
                "title": "Plain shell",
                "status": "idle",
                "unread": false
            }
        }
    }))
    .unwrap();
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-role-chat-avatar");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1400.), px(900.)));

    fn wait(
        visual: &mut VisualTestContext,
        what: &str,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            visual.run_until_parked();
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            visual.refresh().unwrap();
            visual.run_until_parked();
            if ready(visual) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
        }
    }

    wait(&mut visual, "remote overview applied", |v| {
        v.debug_bounds("SIDEBAR_MARK sidebar-tab-tab-role")
            .is_some()
    });

    // 1. Activate legacy (no `roleHandle`) chat while sidebar is expanded:
    //    - Remote sidebar renders `CHAT_ROLE_AVATAR:architect` at 12×12 inside `tab-role`'s mark.
    //    - Legacy chat pane header shows no role avatar; its S2 Info popover shows runtime mark.
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Tab("tab-legacy".into()), cx);
        })
        .unwrap();
    wait(
        &mut visual,
        "remote sidebar role avatar and legacy pane",
        |v| {
            v.debug_bounds("SIDEBAR_MARK sidebar-tab-tab-role")
                .is_some()
                && v.debug_bounds("CHAT_ROLE_AVATAR:architect").is_some()
                && v.debug_bounds("PANE_HEADER:s-legacy").is_some()
                && v.debug_bounds("PANE_RUNTIME_MARK:p1").is_some()
        },
    );
    let sidebar_mark = visual
        .debug_bounds("SIDEBAR_MARK sidebar-tab-tab-role")
        .unwrap();
    let sidebar_avatar = visual.debug_bounds("CHAT_ROLE_AVATAR:architect").unwrap();
    let legacy_pane_mark = visual.debug_bounds("PANE_RUNTIME_MARK:p1").unwrap();
    assert_eq!(sidebar_avatar.size, gpui::size(px(12.), px(12.)));
    assert!(
        sidebar_avatar.left() >= sidebar_mark.left() - px(0.5)
            && sidebar_avatar.right() <= sidebar_mark.right() + px(0.5),
        "remote sidebar avatar {sidebar_avatar:?} should sit inside {sidebar_mark:?}"
    );
    assert!(
        sidebar_avatar.right() < legacy_pane_mark.left(),
        "legacy pane mark {legacy_pane_mark:?} must not show role avatar {sidebar_avatar:?}"
    );
    let role_shell_mark = visual
        .debug_bounds("SIDEBAR_MARK sidebar-tab-tab-role-shell")
        .unwrap();
    let role_shell_avatar = visual.debug_bounds("CHAT_ROLE_AVATAR:shell-ops").unwrap();
    assert_eq!(role_shell_avatar.size, gpui::size(px(12.), px(12.)));
    assert!(
        role_shell_avatar.left() >= role_shell_mark.left() - px(0.5)
            && role_shell_avatar.right() <= role_shell_mark.right() + px(0.5),
        "legacy role-backed shell sidebar avatar {role_shell_avatar:?} should sit inside {role_shell_mark:?}"
    );
    assert!(
        visual
            .debug_bounds("SIDEBAR_MARK sidebar-tab-tab-shell")
            .is_some(),
        "plain remote shell tab should stay rendered in sidebar"
    );

    window
        .update(&mut visual, |root, window, cx| {
            root.chat_focus.focus(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleSessionInfo);
    wait(
        &mut visual,
        "legacy remote S2 info shows runtime mark",
        |v| {
            v.debug_bounds("S2_CHAT_INFO_CARD").is_some()
                && v.debug_bounds("CHAT_PANEL_MARK codex").is_some()
        },
    );
    assert!(visual.debug_bounds("CHAT_PANEL_AVATAR architect").is_none());
    visual.dispatch_action(crate::ToggleSessionInfo);
    wait(&mut visual, "legacy remote S2 info closes", |v| {
        v.debug_bounds("S2_CHAT_INFO_CARD").is_none()
    });

    // 2. Collapse sidebar and activate renamed role chat:
    //    - Pane header renders `CHAT_ROLE_AVATAR:architect` at 15×15 inside `PANE_RUNTIME_MARK:p1`.
    //    - Remote S2 Info popover renders `CHAT_PANEL_AVATAR architect` at 28×28.
    window
        .update(&mut visual, |root, _, cx| {
            root.set_sidebar_collapsed(true, false, cx);
            root.select_remote_item(Item::Tab("tab-role".into()), cx);
        })
        .unwrap();
    wait(&mut visual, "remote role chat avatar in pane header", |v| {
        v.debug_bounds("SIDEBAR_MARK sidebar-tab-tab-role")
            .is_none()
            && v.debug_bounds("PANE_RUNTIME_MARK:p1").is_some()
            && v.debug_bounds("CHAT_ROLE_AVATAR:architect")
                .is_some_and(|b| (f32::from(b.size.width) - 15.).abs() < 0.5)
    });
    let role_pane_mark = visual.debug_bounds("PANE_RUNTIME_MARK:p1").unwrap();
    let role_pane_avatar = visual.debug_bounds("CHAT_ROLE_AVATAR:architect").unwrap();
    assert_eq!(role_pane_avatar.size, gpui::size(px(15.), px(15.)));
    assert!(
        role_pane_avatar.left() >= role_pane_mark.left() - px(0.5)
            && role_pane_avatar.right() <= role_pane_mark.right() + px(0.5),
        "remote pane avatar {role_pane_avatar:?} should sit inside {role_pane_mark:?}"
    );

    window
        .update(&mut visual, |root, window, cx| {
            root.chat_focus.focus(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleSessionInfo);
    wait(&mut visual, "remote role S2 info shows role avatar", |v| {
        v.debug_bounds("S2_CHAT_INFO_CARD").is_some()
            && v.debug_bounds("CHAT_PANEL_AVATAR architect").is_some()
    });
    assert_eq!(
        visual
            .debug_bounds("CHAT_PANEL_AVATAR architect")
            .unwrap()
            .size,
        gpui::size(px(28.), px(28.))
    );

    // 3. Legacy role-backed shell pane renders its role avatar in the pane header while
    //    keeping terminal close/action behavior; plain shell keeps the shell icon.
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Tab("tab-role-shell".into()), cx);
        })
        .unwrap();
    wait(
        &mut visual,
        "legacy role-backed remote shell pane header shows role avatar",
        |v| {
            v.debug_bounds("PANE_HEADER:s-role-shell").is_some()
                && v.debug_bounds("CHAT_ROLE_AVATAR:shell-ops")
                    .is_some_and(|b| (f32::from(b.size.width) - 15.).abs() < 0.5)
        },
    );
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Tab("tab-shell".into()), cx);
        })
        .unwrap();
    wait(
        &mut visual,
        "plain remote shell pane header shows shell mark without role avatar",
        |v| {
            v.debug_bounds("PANE_HEADER:s-shell").is_some()
                && v.debug_bounds("CHAT_ROLE_AVATAR:shell-ops").is_none()
                && v.debug_bounds("PANE_RUNTIME_MARK:p1").is_some()
        },
    );

    // 4. Remote link-to-chat picker choices preserve role_handle for renamed role chats,
    //    fall back to runtime icon for older hosts without roleHandle, and keep shells out.
    let choices = window
        .read_with(&visual, |root, cx| {
            root.front_page_sidebar()
                .read(cx)
                .chat_choices(Some("p"), None, cx)
        })
        .unwrap();
    assert!(!choices
        .iter()
        .any(|choice| choice.session_id == "s-role-shell" || choice.session_id == "s-shell"));
    let role_choice = choices
        .iter()
        .find(|choice| choice.session_id == "s-role")
        .unwrap();
    assert_eq!(role_choice.title, "Renamed design thread");
    assert_eq!(role_choice.icon().role_avatar_seed(), Some("architect"));
    let legacy_choice = choices
        .iter()
        .find(|choice| choice.session_id == "s-legacy")
        .unwrap();
    assert_eq!(legacy_choice.icon().role_avatar_seed(), None);
    assert_eq!(legacy_choice.icon().asset_path(), "openai.svg");

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_split_close_and_rollback_drive_pane_transitions_cleanly() {
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let mut data = overview();
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({"session":"s"})).unwrap();
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-pane-transitions");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // 1. Remote chat split arms pending transition, then promotes once overview arrives.
    let first_pane = window
        .update(&mut visual, |root, window, cx| {
            let pane = root.front_page_layout().unwrap().focused_pane_id.clone();
            root.split_pane(&pane, SplitOrientation::Row, window, cx);
            assert!(root.panes.pending_transition.is_some());
            pane
        })
        .unwrap();
    visual.run_until_parked();
    let mut split_overview = fake.overview.lock().unwrap().clone();
    split_overview.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": {"session": "s"},
        "b": {"session": null}
    }))
    .unwrap();
    fake.set_overview(split_overview);
    visual.run_until_parked();
    let second_pane = window
        .read_with(&visual, |root, _| {
            assert!(
                matches!(
                    root.panes.transition.as_ref().map(|t| &t.kind),
                    Some(crate::surfaces::panes::PaneTransitionKind::Split {
                        orientation: SplitOrientation::Row,
                        ..
                    })
                ),
                "remote split overview should promote pending Split transition"
            );
            root.front_page_layout()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.id != first_pane)
                .unwrap()
                .id
                .clone()
        })
        .unwrap();

    // Settle split transition.
    visual.executor().advance_clock(Duration::from_millis(
        crate::surfaces::panes::PANE_SPLIT_TRANSITION_MS,
    ));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| assert!(root.panes.transition.is_none()))
        .unwrap();

    // 2. Remote failure rolls back pending transition without leaving a ghost.
    fake.action_results
        .lock()
        .unwrap()
        .entry("layout".into())
        .or_default()
        .push_back(Err(ClientError::msg("layout rejected")));
    window
        .update(&mut visual, |root, window, cx| {
            root.close_pane(&second_pane, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.panes.transition.is_none() && root.panes.pending_transition.is_none(),
                "failed remote layout must clear pending and active transitions"
            );
        })
        .unwrap();

    // 3. Successful remote close promotes Close transition with ghost and settles cleanly.
    window
        .update(&mut visual, |root, window, cx| {
            root.close_pane(&second_pane, window, cx);
            assert!(root.panes.pending_transition.is_some());
        })
        .unwrap();
    visual.run_until_parked();
    let mut closed_overview = fake.overview.lock().unwrap().clone();
    closed_overview.tabs[0].panes =
        serde_json::from_value(serde_json::json!({"session": "s"})).unwrap();
    fake.set_overview(closed_overview);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(matches!(
                root.panes.transition.as_ref().map(|t| &t.kind),
                Some(crate::surfaces::panes::PaneTransitionKind::Close {
                    orientation: SplitOrientation::Row,
                    ..
                })
            ));
        })
        .unwrap();
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_some());

    visual.executor().advance_clock(Duration::from_millis(
        crate::surfaces::panes::PANE_SPLIT_TRANSITION_MS,
    ));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_none());
    window
        .read_with(&visual, |root, _| assert!(root.panes.transition.is_none()))
        .unwrap();

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_ended_session_overlay_archive_collapses_split_pane_with_ghost() {
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.model_session_removal.store(true, Ordering::SeqCst);
    let mut data = overview();
    data.sessions.get_mut("s").unwrap().status.status = runner_core::companion::Status::Stopped;
    let mut survivor = data.sessions["s"].clone();
    survivor.runtime = Some("shell".into());
    survivor.status.status = runner_core::companion::Status::Idle;
    data.sessions.insert("survivor".into(), survivor);
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": {"session": "s"},
        "b": {"session": "survivor"}
    }))
    .unwrap();
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-ended-overlay-archive");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    let (tab_id, closing_pane) = window
        .update(&mut visual, |root, window, cx| {
            let layout = root.front_page_layout().unwrap().clone();
            let closing = layout
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("s"))
                .unwrap()
                .id
                .clone();
            root.focus_pane(&closing, cx);
            root.focus_active_terminal(window, cx);
            (layout.id.clone(), closing)
        })
        .unwrap();
    visual.run_until_parked();

    fake.action_requests.lock().unwrap().clear();
    window
        .update(&mut visual, |root, window, cx| {
            root.archive_ended_chat_pane(&tab_id, &closing_pane, "s", window, cx);
            assert!(root.panes.close_confirm.is_none());
            assert!(
                root.panes.pending_transition.is_some(),
                "remote ended overlay Archive must arm a pending Close transition"
            );
        })
        .unwrap();
    visual.run_until_parked();

    let sent_kinds: Vec<String> = fake
        .action_requests
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, req)| req["type"].as_str().map(str::to_owned))
        .collect();
    assert!(
        sent_kinds.iter().any(|kind| kind == "archive")
            && sent_kinds.iter().any(|kind| kind == "layout"),
        "remote ended overlay Archive in a split must archive AND persist collapsed layout, got {sent_kinds:?}"
    );

    let mut collapsed = fake.overview.lock().unwrap().clone();
    collapsed.sessions.remove("s");
    collapsed.tabs[0].panes =
        serde_json::from_value(serde_json::json!({"session": "survivor"})).unwrap();
    fake.set_overview(collapsed);
    visual.run_until_parked();

    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.front_page_layout().unwrap().root.leaves().len(), 1);
            assert!(matches!(
                root.panes.transition.as_ref().map(|t| &t.kind),
                Some(crate::surfaces::panes::PaneTransitionKind::Close {
                    orientation: SplitOrientation::Row,
                    ..
                })
            ));
        })
        .unwrap();
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_some());

    visual.executor().advance_clock(Duration::from_millis(
        crate::surfaces::panes::PANE_SPLIT_TRANSITION_MS,
    ));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_none());

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_close_topology_before_rpc_reply_transfers_focus_and_accepts_keystroke_at_first_ghost_frame(
) {
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for navigation in ["stay", "find-before"] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = overview();
        let mut survivor = data.sessions["s"].clone();
        survivor.runtime = Some("shell".into());
        data.sessions.insert("survivor".into(), survivor);
        data.tabs[0].panes = serde_json::from_value(serde_json::json!({
            "split": "row",
            "sizes": [0.5, 0.5],
            "a": {"session": "survivor"},
            "b": {"session": null}
        }))
        .unwrap();
        fake.set_overview(data);

        let window = add_window(&mut cx, &store, temp.path(), "remote-close-topology-first");
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(size(px(1400.), px(800.)));
        visual.update(|window, _| window.activate_window());
        window
            .update(&mut visual, |root, window, cx| {
                root.choose_computer(computers()[1].clone(), false, window, cx);
            })
            .unwrap();
        visual.run_until_parked();

        // Ensure surviving remote terminal is attached before starting close.
        window
            .read_with(&visual, |root, _| {
                assert!(root
                    .remote_client
                    .workspace()
                    .unwrap()
                    .terminals
                    .contains_key("survivor"));
            })
            .unwrap();

        let (release_layout, layout_gate) = mpsc::channel();
        fake.action_gates
            .lock()
            .unwrap()
            .insert("layout".into(), layout_gate);

        let find_focus = window
            .update(&mut visual, |root, window, cx| {
                let layout = root.front_page_layout().unwrap().clone();
                let closing = layout
                    .root
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.session_id.is_none())
                    .unwrap()
                    .id
                    .clone();
                root.focus_pane(&closing, cx);
                root.close_pane(&closing, window, cx);
                assert!(root.remote_client.layout_pending(&layout.id));
                if navigation == "find-before" {
                    let find = root.remote_client.workspace().unwrap().terminals["survivor"]
                        .attachment
                        .terminal_find
                        .clone();
                    find.update(cx, |find, cx| find.open(window, cx));
                    window.focused(cx)
                } else {
                    None
                }
            })
            .unwrap();

        // Publish collapsed topology while the close RPC reply is STILL withheld.
        let mut collapsed = fake.overview.lock().unwrap().clone();
        collapsed.tabs[0].panes =
            serde_json::from_value(serde_json::json!({"session": "survivor"})).unwrap();
        *fake.overview.lock().unwrap() = collapsed.clone();
        clients.update(&mut visual, |state, cx| {
            state.apply_event(runner_core::protocol::ClientEvent {
                name: "remote/overview".into(),
                payload: serde_json::json!({
                    "computer": "host",
                    "overview": collapsed,
                }),
            });
            cx.notify();
        });
        visual.refresh().unwrap();

        // First ghost frame: reply is still withheld, ghost is visible.
        window
            .read_with(&visual, |root, _| {
                assert!(
                    root.remote_client.layout_pending("remote-tab"),
                    "RPC reply must still be withheld during first ghost frame ({navigation})"
                );
                assert!(matches!(
                    root.panes.transition.as_ref().map(|t| &t.kind),
                    Some(crate::surfaces::panes::PaneTransitionKind::Close { .. })
                ));
            })
            .unwrap();
        assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_some());

        if navigation == "stay" {
            let survivor_focused = window
                .update(&mut visual, |root, window, _| {
                    root.remote_client.workspace().unwrap().terminals["survivor"]
                        .attachment
                        .terminal_focus
                        .is_focused(window)
                })
                .unwrap();
            assert!(
                survivor_focused,
                "surviving terminal must already hold focus on the first ghost frame before RPC returns"
            );
            let (input_tx, input_rx) = mpsc::channel();
            *fake.input_sent.lock().unwrap() = Some(input_tx);
            fake.input.lock().unwrap().clear();
            let _ = visual.update(|window, cx| {
                window.dispatch_keystroke(gpui::Keystroke::parse("z").unwrap(), cx)
            });
            let (addr, bytes) = input_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("keystroke at first ghost frame must reach surviving remote terminal while RPC reply is withheld");
            assert!(addr.ends_with("survivor"), "unexpected input target {addr}");
            assert_eq!(bytes, b"z");
            *fake.input_sent.lock().unwrap() = None;
        } else {
            let focused_now = window
                .update(&mut visual, |_, window, cx| window.focused(cx))
                .unwrap();
            assert_eq!(
                focused_now, find_focus,
                "existing Find focus guard must prevent stealing focus when topology arrives before RPC reply"
            );
        }

        // Release withheld RPC reply and settle cleanly.
        release_layout.send(()).unwrap();
        visual.run_until_parked();
        window
            .read_with(&visual, |root, _| {
                assert!(!root.remote_client.layout_pending("remote-tab"));
            })
            .unwrap();
        visual.executor().advance_clock(Duration::from_millis(
            crate::surfaces::panes::PANE_SPLIT_TRANSITION_MS,
        ));
        visual.update(|window, cx| window.simulate_next_frame(cx));
        visual.run_until_parked();
        assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_none());

        window
            .update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[test]
fn remote_superseding_other_branch_split_overview_discards_pending_transition() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let mut data = overview();
    let mut other = data.sessions["s"].clone();
    other.title = "Sibling".into();
    data.sessions.insert("s2".into(), other);
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": {"session": "s"},
        "b": {"session": "s2"}
    }))
    .unwrap();
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-superseding-branch");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    let (release_layout, layout_gate) = mpsc::channel();
    fake.action_gates
        .lock()
        .unwrap()
        .insert("layout".into(), layout_gate);

    // Local user requests splitting pane A ("s") along Column.
    window
        .update(&mut visual, |root, window, cx| {
            let layout = root.front_page_layout().unwrap().clone();
            let pane_a = layout
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("s"))
                .unwrap()
                .id
                .clone();
            root.split_pane(&pane_a, SplitOrientation::Column, window, cx);
            assert!(root.panes.pending_transition.is_some());
        })
        .unwrap();

    // Another client pushes a superseding overview that splits pane B ("s2") along Row instead.
    let mut superseding = fake.overview.lock().unwrap().clone();
    superseding.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": {"session": "s"},
        "b": {
            "split": "row",
            "sizes": [0.5, 0.5],
            "a": {"session": "s2"},
            "b": {"session": null}
        }
    }))
    .unwrap();
    *fake.overview.lock().unwrap() = superseding.clone();
    clients.update(&mut visual, |state, cx| {
        state.apply_event(runner_core::protocol::ClientEvent {
            name: "remote/overview".into(),
            payload: serde_json::json!({
                "computer": "host",
                "overview": superseding,
            }),
        });
        cx.notify();
    });
    visual.refresh().unwrap();

    window
        .read_with(&visual, |root, _| {
            assert!(
                root.panes.transition.is_none(),
                "superseding other-branch split must not animate the wrong branch"
            );
            assert!(
                root.panes.pending_transition.is_none(),
                "unmatched pending split must be discarded after a superseding overview"
            );
        })
        .unwrap();

    release_layout.send(()).unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn local_shell_exit_while_viewing_remote_host_does_not_cancel_remote_pane_transition() {
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let mut data = overview();
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({"session": "s"})).unwrap();
    fake.set_overview(data);

    // Seed a local 2-pane shell tab in the local DB.
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let conn = core.db.get().unwrap();
    conn.execute_batch(
        "INSERT INTO sessions(id, title, status, agent_runtime, agent_command)
         VALUES ('local-shell-1', 'Local 1', 'running', 'shell', '/bin/sh'),
                ('local-shell-2', 'Local 2', 'running', 'shell', '/bin/sh');",
    )
    .unwrap();
    let mut local_layout = PaneLayout::single(Some("local-shell-1"), &[]);
    local_layout.id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".into();
    let second_local = local_layout.split("p1", SplitOrientation::Row).unwrap();
    local_layout
        .assign_session(&second_local, "local-shell-2")
        .unwrap();
    runner_daemon::repo::node::create_tab(&conn, None, "", 0, &local_layout.serialize().unwrap())
        .unwrap();
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let window = add_window(
        &mut cx,
        &store,
        temp.path(),
        "local-exit-during-remote-anim",
    );
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));
    window
        .update(&mut visual, |root, window, cx| {
            root.route = crate::AppRoute::Chat;
            root.reload_tabs(cx).unwrap();
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // Start an active remote split transition.
    window
        .update(&mut visual, |root, window, cx| {
            let pane = root.front_page_layout().unwrap().focused_pane_id.clone();
            root.split_pane(&pane, SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let mut split_overview = fake.overview.lock().unwrap().clone();
    split_overview.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": {"session": "s"},
        "b": {"session": null}
    }))
    .unwrap();
    fake.set_overview(split_overview);
    visual.run_until_parked();

    let active_before = window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_active());
            assert_eq!(root.route, crate::AppRoute::Chat);
            root.panes
                .transition
                .clone()
                .expect("remote split transition must be active")
        })
        .unwrap();

    // Simulate a spontaneous local shell exit event while viewing the remote host.
    visual.executor().advance_clock(Duration::from_millis(50));
    window
        .update(&mut visual, |root, window, cx| {
            root.handle_chat_lifecycle_event(
                runner_core::protocol::ClientEvent {
                    name: "session/exit".into(),
                    payload: serde_json::json!({
                        "session_id": "local-shell-2",
                        "exit_code": 0,
                    }),
                },
                window,
                cx,
            );
            assert_eq!(
                root.panes.transition,
                Some(active_before.clone()),
                "spontaneous local shell exit must not cancel or replace an active remote host animation"
            );
            assert!(
                root.panes.pending_transition.is_none(),
                "spontaneous local shell exit must not arm a pending local close while viewing remote host"
            );
        })
        .unwrap();

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn stale_failed_remote_close_on_tab_a_does_not_clear_tab_b_close_focus_handoff() {
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let mut data = overview();
    let mut closing_a = data.sessions["s"].clone();
    closing_a.runtime = Some("shell".into());
    data.sessions.insert("closing-a".into(), closing_a);
    let mut survivor_b = data.sessions["s"].clone();
    survivor_b.runtime = Some("shell".into());
    data.sessions.insert("survivor-b".into(), survivor_b);
    data.tabs[0].id = "remote-tab-a".into();
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": {"session": "s"},
        "b": {"session": "closing-a"}
    }))
    .unwrap();
    let mut tab_b = data.tabs[0].clone();
    tab_b.id = "remote-tab-b".into();
    tab_b.name = "Remote tab B".into();
    tab_b.pinned = false;
    tab_b.panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": {"session": "survivor-b"},
        "b": {"session": null}
    }))
    .unwrap();
    data.tabs.push(tab_b);
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-stale-close-failure");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));
    visual.update(|window, _| window.activate_window());
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // Attach survivor-b first by visiting tab B once, then return to tab A.
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Tab("remote-tab-b".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .terminals
                .contains_key("survivor-b"));
        })
        .unwrap();
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Tab("remote-tab-a".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();

    // Queue tab A's close RPC to fail, then start closing tab A, switch to tab B, and close tab B.
    fake.queue_result("close", Err(ClientError::msg("tab-a close failed")));
    window
        .update(&mut visual, |root, window, cx| {
            let layout_a = root.front_page_layout().unwrap().clone();
            assert_eq!(layout_a.id, "remote-tab-a");
            let pane_a = layout_a
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("closing-a"))
                .unwrap()
                .id
                .clone();
            root.focus_pane(&pane_a, cx);
            root.focus_active_terminal(window, cx);
            root.close_terminal_pane(&pane_a, "closing-a", window, cx);

            // Switch to tab B and start closing its focused empty pane before tab A's failure lands.
            root.select_remote_item(Item::Tab("remote-tab-b".into()), cx);
            let layout_b = root.front_page_layout().unwrap().clone();
            assert_eq!(layout_b.id, "remote-tab-b");
            let pane_b = layout_b
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.is_none())
                .unwrap()
                .id
                .clone();
            root.focus_pane(&pane_b, cx);
            root.close_pane(&pane_b, window, cx);
            assert!(root.panes.pending_close_focus.is_some());
            assert!(root.panes.pending_transition.is_some());
        })
        .unwrap();

    // Tab A's stale close fails first; tab B's close RPC succeeds while tab B's collapsed topology
    // has not arrived yet. Tab A's failure must NOT clear tab B's pending_close_focus or transition.
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.panes.pending_close_focus.is_some(),
                "stale tab-A close failure must not clear tab-B's pending close focus"
            );
            assert!(
                root.panes.pending_transition.is_some(),
                "stale tab-A close failure must not clear tab-B's pending transition"
            );
        })
        .unwrap();

    // Now publish tab B's collapsed topology: tab B's ghost starts AND survivor-b receives focus
    // and keyboard input on the first ghost frame.
    let mut collapsed_b = fake.overview.lock().unwrap().clone();
    collapsed_b
        .tabs
        .iter_mut()
        .find(|tab| tab.id == "remote-tab-b")
        .unwrap()
        .panes = serde_json::from_value(serde_json::json!({"session": "survivor-b"})).unwrap();
    fake.set_overview(collapsed_b);
    visual.run_until_parked();

    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_some());
    let survivor_focused = window
        .update(&mut visual, |root, window, _| {
            root.remote_client.workspace().unwrap().terminals["survivor-b"]
                .attachment
                .terminal_focus
                .is_focused(window)
        })
        .unwrap();
    assert!(
        survivor_focused,
        "tab-B surviving terminal must receive focus on the first ghost frame after stale tab-A failure"
    );

    let (input_tx, input_rx) = mpsc::channel();
    *fake.input_sent.lock().unwrap() = Some(input_tx);
    let _ = visual
        .update(|window, cx| window.dispatch_keystroke(gpui::Keystroke::parse("k").unwrap(), cx));
    let (addr, bytes) = input_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("keystroke must reach tab-B surviving terminal");
    assert!(
        addr.ends_with("survivor-b"),
        "unexpected input target {addr}"
    );
    assert_eq!(bytes, b"k");
    *fake.input_sent.lock().unwrap() = None;

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_usage_follows_host_sidebar_toggles_hides_pill_when_all_off_and_keeps_popover_agents() {
    use runner_core::protocol::model::Runtime;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    fake.set_features(&["overview", "usage"]);

    // 1. Host turns off Claude Code's sidebar badge while keeping it enabled in Agents.
    let mut partial = host_usage();
    partial["agents"][0]["sidebar"] = serde_json::json!(false);
    fake.queue_result("usage", Ok(partial.clone()));
    // Popover open triggers an immediate usage refresh too.
    fake.queue_result("usage", Ok(partial));

    let window = add_window(&mut cx, &store, temp.path(), "remote-usage-sidebar-toggles");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.run_until_parked();

    window
        .read_with(&visual, |root, cx| {
            let (snapshot, visible, _) = root.sidebar_usage(cx);
            assert_eq!(visible, vec![Runtime::Codex]);
            assert!(snapshot.get(Runtime::Codex).is_some());
            assert!(snapshot.get(Runtime::ClaudeCode).is_some());
        })
        .unwrap();
    assert!(visual.debug_bounds("SIDEBAR_USAGE").is_some());
    assert!(visual.debug_bounds("SIDEBAR_USAGE_ENTRY_codex").is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_USAGE_ENTRY_claude-code")
        .is_none());

    // Clicking the sidebar pill opens the popover, which keeps BOTH host-enabled agents.
    let pill = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
    visual.simulate_click(pill.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_codex").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_claude-code").is_some());

    // 2. Host turns off Show in left sidebar (all returned agents have sidebar: false).
    //    The remote pill hides AND the open remote usage popover closes cleanly.
    let mut all_hidden = host_usage();
    all_hidden["agents"][0]["sidebar"] = serde_json::json!(false);
    all_hidden["agents"][1]["sidebar"] = serde_json::json!(false);
    fake.queue_result("usage", Ok(all_hidden));
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(60));
    visual.run_until_parked();

    window
        .read_with(&visual, |root, cx| {
            let (_, visible, _) = root.sidebar_usage(cx);
            assert!(visible.is_empty());
            assert!(!root.usage.open);
        })
        .unwrap();
    assert!(visual.debug_bounds("SIDEBAR_USAGE").is_none());
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_none());

    // 3. Host restores sidebar badges (or an older host omits `sidebar`): both badges return.
    fake.queue_result("usage", Ok(host_usage()));
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(60));
    visual.run_until_parked();

    window
        .read_with(&visual, |root, cx| {
            let (_, visible, _) = root.sidebar_usage(cx);
            assert_eq!(visible, vec![Runtime::Codex, Runtime::ClaudeCode]);
        })
        .unwrap();
    assert!(visual.debug_bounds("SIDEBAR_USAGE").is_some());
    assert!(visual.debug_bounds("SIDEBAR_USAGE_ENTRY_codex").is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_USAGE_ENTRY_claude-code")
        .is_some());

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_disabled_runtime_preserves_native_fork_for_existing_sessions() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let mut data = overview();
    data.sessions.get_mut("s").unwrap().runtime = Some("claude-code".into());
    fake.set_overview(data);
    fake.queue_result(
        "catalog",
        Ok(serde_json::json!({
            "roles": [],
            "runtimes": [
                {
                    "name": "claude-code",
                    "label": "Claude Code",
                    "available": true,
                    "enabled": false,
                    "nativeFork": true,
                    "defaultModel": null,
                    "defaultEffort": null,
                    "models": [],
                    "efforts": [],
                    "speeds": []
                }
            ],
            "accounts": [],
            "activeAccount": "",
            "crews": [],
            "projects": [],
            "recentFolders": []
        })),
    );

    let window = add_window(&mut cx, &store, temp.path(), "remote-disabled-native-fork");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    window
        .read_with(&cx, |root, cx| {
            let session = root.remote_client.session("s", cx).unwrap();
            assert!(
                session.native_fork,
                "existing remote sessions keep native_fork when host disables their runtime"
            );
            assert!(session.forkable);
            let front_page_session = root.front_page_session("s", cx).unwrap();
            assert!(front_page_session.native_fork);
            assert!(front_page_session.forkable);
        })
        .unwrap();
}

#[test]
fn host_store_syncs_sidebar_and_full_enabled_runtimes_and_resyncs_after_disconnect_or_restart() {
    use runner_core::protocol::model::Runtime;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _fake, _) = fixture(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let _window = add_window(&mut cx, &store, temp.path(), "host-daemon-sync");
    cx.run_until_parked();

    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| {
                settings.usage.codex = false;
                settings.disabled_agents.insert("copilot".into());
                settings.enabled_agents.insert("trae".into());
                true
            },
            false,
            cx,
        );
    });
    cx.run_until_parked();

    assert!(!core.usage.shows_in_sidebar(Runtime::Codex));
    assert!(core.usage.shows_in_sidebar(Runtime::ClaudeCode));
    assert!(!core.usage.is_runtime_enabled(Runtime::Copilot, true));
    assert!(core.usage.is_runtime_enabled(Runtime::Trae, false));
    assert!(!core.usage.model_runtimes().contains(&Runtime::Trae));

    // Simulate a daemon restart clearing daemon-side state, then reconnecting.
    core.usage.set_enabled(Vec::new());
    core.usage.set_sidebar(vec![Runtime::Codex]);
    store.update(&mut cx, |store, cx| {
        store.daemon_disconnected = true;
        cx.notify();
    });
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(store.usage_sync.confirmed_enabled.is_none());
        assert!(store.usage_sync.confirmed_sidebar.is_none());
        assert!(store.usage_sync.confirmed_checked.is_none());
    });

    store.update(&mut cx, |store, cx| {
        store.daemon_disconnected = false;
        store.revisions.restart = store.revisions.restart.wrapping_add(1);
        cx.notify();
    });
    cx.run_until_parked();

    assert!(!core.usage.shows_in_sidebar(Runtime::Codex));
    assert!(core.usage.shows_in_sidebar(Runtime::ClaudeCode));
    assert!(!core.usage.is_runtime_enabled(Runtime::Copilot, true));
    assert!(core.usage.is_runtime_enabled(Runtime::Trae, false));
}

#[test]
fn host_state_banners_disable_input_keep_workspace_and_selected_tab_in_english_and_chinese() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for (locale, paused_text, offline_text, reconnecting_text) in [
        (
            Locale::English,
            "Remote access was turned off on Studio.",
            "Studio is offline.",
            "Reconnecting…",
        ),
        (
            Locale::SimplifiedChinese,
            "Studio 已关闭远程访问。",
            "Studio 已离线。",
            "正在重新连接…",
        ),
    ] {
        with_locale(locale, || {
            let paused = workspace::status_banner(Connection::Paused, "Studio").unwrap();
            assert_eq!(paused.0, "cloud-off.svg");
            assert_eq!(paused.1, theme::muted());
            assert_eq!(paused.2, theme::border());
            assert_eq!(paused.3, paused_text);
            assert!(!paused.3.contains("Anything typed") && !paused.3.contains("丢弃"));

            let offline = workspace::status_banner(Connection::Offline, "Studio").unwrap();
            assert_eq!(offline.0, "cloud-off.svg");
            assert_eq!(offline.1, theme::muted());
            assert_eq!(offline.2, theme::border());
            assert_eq!(offline.3, offline_text);

            let reconnecting =
                workspace::status_banner(Connection::Reconnecting, "Studio").unwrap();
            assert_eq!(reconnecting.0, "refresh-cw.svg");
            assert_eq!(reconnecting.1, theme::warning());
            assert_eq!(reconnecting.2, theme::surface_border(theme::warning()));
            assert_eq!(reconnecting.3, reconnecting_text);
            assert!(!reconnecting.3.contains("Anything typed") && !reconnecting.3.contains("丢弃"));
            assert!(workspace::status_banner(Connection::Connected, "Studio").is_none());
        });
    }

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.set_overview(two_tab_overview());
    let window = add_window(&mut cx, &store, temp.path(), "host-state-banners");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_until(&mut visual, "initial remote workspace connected", |v| {
        clients.read_with(v, |state, _| state.connection("host")) == Connection::Connected
            && window
                .read_with(v, |root, _| {
                    root.remote_client
                        .workspace()
                        .is_some_and(|remote| remote.terminals.contains_key("s"))
                })
                .unwrap()
    });

    // Switch to the second tab so recovery must preserve the selected tab.
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("tab-b".into()), cx);
        })
        .unwrap();
    wait_until(&mut visual, "tab-b selected and attached", |v| {
        window
            .read_with(v, |root, _| {
                root.remote_client.workspace().is_some_and(|remote| {
                    remote.active == Some(RemoteItem::Tab("tab-b".into()))
                        && remote.terminals.contains_key("b")
                })
            })
            .unwrap()
    });

    for (state, expected, expected_border) in [
        ("paused", Connection::Paused, theme::border()),
        (
            "reconnecting",
            Connection::Reconnecting,
            theme::surface_border(theme::warning()),
        ),
        ("offline", Connection::Offline, theme::border()),
    ] {
        fake.emit(
            "remote/connection",
            serde_json::json!({"computer": "host", "state": state}),
        );
        wait_until(&mut visual, state, |v| {
            clients.read_with(v, |clients, _| clients.connection("host")) == expected
                && v.debug_bounds("REMOTE_RECONNECTING_PILL").is_some()
        });
        assert!(visual.debug_bounds("REMOTE_CONNECTION_CARD").is_none());
        assert!(visual.debug_bounds("LAUNCHER_PAGE").is_none());
        crate::theme_snapshot::assert_border(
            &mut visual,
            "REMOTE_RECONNECTING_PILL",
            expected_border,
        );
        window
            .read_with(&visual, |root, cx| {
                let remote = root.remote_client.workspace().unwrap();
                assert_eq!(remote.connection, expected);
                assert!(remote.active == Some(RemoteItem::Tab("tab-b".into())));
                assert!(!root.remote_client.connection_marker().unwrap().1);
                assert!(!root.remote_client.remote_terminal_interactive("b", cx));
                assert!(remote.terminals.contains_key("b"));
            })
            .unwrap();

        // Host comes back: pill clears, input resumes, and tab-b stays selected.
        fake.emit(
            "remote/connection",
            serde_json::json!({"computer": "host", "state": "connected"}),
        );
        wait_until(&mut visual, "host recovered with tab-b kept", |v| {
            clients.read_with(v, |clients, _| clients.connection("host")) == Connection::Connected
                && v.debug_bounds("REMOTE_RECONNECTING_PILL").is_none()
        });
        window
            .read_with(&visual, |root, _| {
                let remote = root.remote_client.workspace().unwrap();
                assert_eq!(remote.connection, Connection::Connected);
                assert!(remote.active == Some(RemoteItem::Tab("tab-b".into())));
                assert!(root.remote_client.connection_marker().unwrap().1);
            })
            .unwrap();
    }
}

#[test]
fn never_loaded_unavailable_host_shows_unreachable_card_without_empty_start_surface() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    *fake.fail_overview_error.lock().unwrap() = Some("Remote route closed: offline (4409).".into());
    // Clear the overview that fixture()'s initial attention follow preloaded so this window
    // opens a host whose overview has never loaded.
    clients.update(&mut cx, |clients, cx| {
        clients.overviews.remove("host");
        clients.connections.remove("host");
        cx.notify();
    });
    cx.run_until_parked();
    let window = add_window(&mut cx, &store, temp.path(), "never-loaded-unavailable");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();

    // Before any overview loads, reconnecting / offline / paused must show the unreachable
    // card instead of "Start something new" or empty sidebar placeholders.
    for (state, expected) in [
        ("reconnecting", Connection::Reconnecting),
        ("offline", Connection::Offline),
        ("paused", Connection::Paused),
    ] {
        fake.emit(
            "remote/connection",
            serde_json::json!({"computer": "host", "state": state}),
        );
        wait_until(&mut visual, state, |v| {
            clients.read_with(v, |clients, _| clients.connection("host")) == expected
                && v.debug_bounds("REMOTE_CONNECTION_CARD").is_some()
        });
        assert!(visual.debug_bounds("REMOTE_RECONNECTING_PILL").is_none());
        assert!(visual.debug_bounds("LAUNCHER_PAGE").is_none());
        assert!(visual.debug_bounds("SIDEBAR_EMPTY_ROOT_LABEL").is_none());
        clients.read_with(&visual, |clients, _| {
            assert!(!clients.overviews.contains_key("host"));
        });
    }

    // Clicking Reconnect on a never-loaded paused/offline host keeps the card visible while
    // retrying instead of flashing Opening over an empty body.
    let calls_before = fake.overview_calls.load(Ordering::SeqCst);
    window
        .update(&mut visual, |root, _, cx| {
            assert!(root.remote_client.reconnect_current(cx));
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        clients.read_with(&visual, |clients, _| clients.connection("host")),
        Connection::Paused
    );
    assert!(visual.debug_bounds("REMOTE_CONNECTION_CARD").is_some());
    assert!(visual.debug_bounds("LAUNCHER_PAGE").is_none());
    wait_until(&mut visual, "retry overview dispatched", |_| {
        fake.overview_calls.load(Ordering::SeqCst) > calls_before
    });

    // Once the host comes back and pushes an overview, the card clears and the workspace loads.
    *fake.fail_overview_error.lock().unwrap() = None;
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "connected"}),
    );
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer": "host", "overview": overview()}),
    );
    wait_until(&mut visual, "host loaded after recovery", |v| {
        clients.read_with(v, |clients, _| {
            clients.connection("host") == Connection::Connected
                && clients.overviews.contains_key("host")
        }) && v.debug_bounds("REMOTE_CONNECTION_CARD").is_none()
    });
}

#[test]
fn offline_directory_reconnect_and_daemon_blip_preserve_confirmed_host_states() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "confirmed-host-states");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_until(&mut visual, "connected", |v| {
        clients.read_with(v, |clients, _| clients.connection("host")) == Connection::Connected
    });

    // 1. Fresh directory listing with online=false settles Reconnecting -> Offline immediately,
    // and a lagging reconnecting event cannot regress Offline back to Reconnecting.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "reconnecting"}),
    );
    wait_until(&mut visual, "reconnecting", |v| {
        clients.read_with(v, |clients, _| clients.connection("host")) == Connection::Reconnecting
    });
    let mut offline_list = computers();
    offline_list[1].online = false;
    *fake.computers.lock().unwrap() = offline_list.clone();
    clients.read_with(&visual, |clients, _| clients.send(Command::Refresh));
    wait_until(
        &mut visual,
        "directory online=false settles to offline",
        |v| clients.read_with(v, |clients, _| clients.connection("host")) == Connection::Offline,
    );
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "reconnecting"}),
    );
    visual.run_until_parked();
    assert_eq!(
        clients.read_with(&visual, |clients, _| clients.connection("host")),
        Connection::Offline
    );

    // 2. Local daemon transport events and reconnect_current keep Offline intact until host connects.
    *fake.fail_overview_error.lock().unwrap() = Some("Remote route closed: offline (4409).".into());
    fake.emit("daemon/disconnected", serde_json::Value::Null);
    fake.emit("daemon/reconnected", serde_json::Value::Null);
    visual.run_until_parked();
    assert_eq!(
        clients.read_with(&visual, |clients, _| clients.connection("host")),
        Connection::Offline
    );
    assert!(visual.debug_bounds("REMOTE_RECONNECTING_PILL").is_some());
    let calls_before = fake.overview_calls.load(Ordering::SeqCst);
    window
        .update(&mut visual, |root, _, cx| {
            assert!(root.remote_client.reconnect_current(cx));
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        clients.read_with(&visual, |clients, _| clients.connection("host")),
        Connection::Offline
    );
    assert!(visual.debug_bounds("REMOTE_RECONNECTING_PILL").is_some());
    wait_until(&mut visual, "retry while offline dispatched", |_| {
        fake.overview_calls.load(Ordering::SeqCst) > calls_before
    });

    // 3. Recover to connected, pause host, and confirm directory online=false, reconnect_current,
    // and local daemon blips all retain Paused (turned-off banner) until host reconnects.
    *fake.fail_overview_error.lock().unwrap() = None;
    *fake.computers.lock().unwrap() = computers();
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "connected"}),
    );
    wait_until(&mut visual, "reconnected", |v| {
        clients.read_with(v, |clients, _| clients.connection("host")) == Connection::Connected
    });
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "paused"}),
    );
    wait_until(&mut visual, "paused", |v| {
        clients.read_with(v, |clients, _| clients.connection("host")) == Connection::Paused
            && v.debug_bounds("REMOTE_RECONNECTING_PILL").is_some()
    });
    *fake.fail_overview_error.lock().unwrap() = Some("Remote route closed: offline (4409).".into());
    *fake.computers.lock().unwrap() = offline_list;
    clients.read_with(&visual, |clients, _| clients.send(Command::Refresh));
    // Subsequent daemon retries emit "offline", route teardown emits "disconnected", and local
    // daemon blips/retries happen: this viewer remembers Paused until the host reconnects.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "offline"}),
    );
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "disconnected"}),
    );
    fake.emit("daemon/disconnected", serde_json::Value::Null);
    fake.emit("daemon/reconnected", serde_json::Value::Null);
    window
        .update(&mut visual, |root, _, cx| {
            assert!(root.remote_client.reconnect_current(cx));
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        clients.read_with(&visual, |clients, _| clients.connection("host")),
        Connection::Paused
    );
    assert!(visual.debug_bounds("REMOTE_RECONNECTING_PILL").is_some());
    assert!(visual.debug_bounds("REMOTE_CONNECTION_CARD").is_none());

    // Closing and reopening the paused host in the SAME viewer keeps Paused even as runnerd
    // reports "disconnected" on close and "offline" on reopen.
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx);
        })
        .unwrap();
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "disconnected"}),
    );
    visual.run_until_parked();
    window.update(&mut visual, choose_host).unwrap();
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "offline"}),
    );
    visual.run_until_parked();
    assert_eq!(
        clients.read_with(&visual, |clients, _| clients.connection("host")),
        Connection::Paused
    );
    assert!(visual.debug_bounds("REMOTE_RECONNECTING_PILL").is_some());

    // Host actually comes back online -> replaces Paused with Connected.
    *fake.fail_overview_error.lock().unwrap() = None;
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "connected"}),
    );
    wait_until(&mut visual, "paused host recovered", |v| {
        clients.read_with(v, |clients, _| clients.connection("host")) == Connection::Connected
            && v.debug_bounds("REMOTE_RECONNECTING_PILL").is_none()
    });
}

#[test]
fn direct_failures_stay_neutral_and_route_switches_or_disconnects_clear_stale_snapshots() {
    use runner_core::remote::{DirectEndpoint, RouteKind};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let path = temp.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{
            "remoteSidebars": { "2": {"current":{"view":"active"}} },
            "paletteRecentRemotePlaces": { "42": ["chat:s"] }
        }"#,
    )
    .unwrap();
    let pending = crate::app_settings::AppSettings::load(&path).unwrap();
    store.update(&mut cx, |store, _| store.settings = pending.clone());

    let fp = "300c 9c96 03b9 2a4b 39ed".to_string();
    let local_fallback = Computer {
        id: fp.clone(),
        fingerprint: fp.clone(),
        relay_host_id: None,
        name: "Studio".into(),
        online: true,
        paired: true,
        is_self: false,
        lan_endpoint: Some(DirectEndpoint {
            address: "192.168.1.42".into(),
            port: 41920,
        }),
        available_routes: vec![RouteKind::Lan],
        active_route: Some(RouteKind::Relay),
        active_rtt_ms: Some(42),
        ..Default::default()
    };
    *fake.computers.lock().unwrap() = vec![local_fallback];
    fake.status.lock().unwrap().state = RemoteState::Connected {
        since: chrono::Utc::now(),
    };

    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();

    // 1. Offline local-only fallback while signed in (no is_self / relay_host_id) must preserve pending legacy IDs.
    store.read_with(&cx, |store, _| {
        assert_eq!(store.settings.remote_sidebars, pending.remote_sidebars);
        assert_eq!(
            store.settings.palette_recent_remote_places,
            pending.palette_recent_remote_places
        );
    });

    // 2. Switching route clears stale latency & link quality from previous route.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": fp, "state": "connected", "route": "relay"}),
    );
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": fp, "ms": 420, "route": "relay"}),
    );
    cx.run_until_parked();
    clients.read_with(&cx, |clients, _| {
        assert_eq!(clients.active_route(&fp), Some(RouteKind::Relay));
        assert_eq!(clients.latency(&fp), Some(420));
        assert_eq!(clients.link_quality(&fp), LinkQuality::Slow);
    });
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": fp, "state": "connected", "route": "lan"}),
    );
    cx.run_until_parked();
    clients.read_with(&cx, |clients, _| {
        assert_eq!(clients.active_route(&fp), Some(RouteKind::Lan));
        assert_eq!(clients.latency(&fp), None);
        assert_eq!(clients.link_quality(&fp), LinkQuality::Good);
        let row = clients.computers.iter().find(|r| r.id == fp).unwrap();
        assert_eq!(row.active_route, Some(RouteKind::Lan));
        assert_eq!(row.active_rtt_ms, None);
    });

    // 3. Disconnect with a neutral direct failure clears active_route/RTT (no resurrection) and NEVER classifies Revoked.
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": fp, "ms": 3, "route": "lan"}),
    );
    cx.run_until_parked();
    fake.emit(
        "remote/connection",
        serde_json::json!({
            "computer": fp,
            "state": "offline",
            "error": "Local network route unavailable."
        }),
    );
    cx.run_until_parked();
    clients.read_with(&cx, |clients, _| {
        assert_eq!(clients.connection(&fp), Connection::Offline);
        assert_ne!(clients.connection(&fp), Connection::Revoked);
        assert_eq!(clients.active_route(&fp), None);
        assert_eq!(clients.latency(&fp), None);
        let row = clients.computers.iter().find(|r| r.id == fp).unwrap();
        assert!(
            row.paired,
            "neutral direct failure must never mark row unpaired"
        );
        assert_eq!(row.active_route, None);
        assert_eq!(row.active_rtt_ms, None);
    });
}

#[test]
fn relay_pin_pairing_dialog_covers_entry_wrong_pin_locked_no_pin_and_use_pairing_link() {
    use gpui::EntityInputHandler as _;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, clients) = fixture(&mut cx, temp.path());
            fake.computers.lock().unwrap()[1].paired = false;
            fake.computers.lock().unwrap()[1].lan_endpoint =
                Some(runner_core::remote::DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port: 41920,
                });
            clients.update(&mut cx, |clients, cx| clients.refresh(cx));
            cx.run_until_parked();
            let window = add_window(&mut cx, &store, temp.path(), "pin-pair");
            cx.simulate_window_resize(window.into(), size(px(1440.), px(1200.)));
            window
                .update(&mut cx, |root, _, cx| {
                    root.route = crate::AppRoute::Settings;
                    root.settings_page.pane = crate::surfaces::settings::page::SettingsPane::Remote;
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();

            // 1. Clicking Pair with PIN in Computers table opens PIN modal with fingerprint & Use pairing link.
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            let pair_action = visual.debug_bounds("COMPUTER_PAIR_ACTION").unwrap();
            visual.simulate_click(pair_action.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_PIN_INPUT").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_FINGERPRINT").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_USE_LINK").is_some());

            // 2. Wrong PIN clears boxes, marks invalid, shows error, and sends only one attempt.
            *fake.refusal.lock().unwrap() = Some("wrongPin".into());
            window
                .update(&mut cx, |root, window, cx| {
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .pin_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |f, cx| {
                        f.replace_text_in_range(None, "000000", window, cx)
                    });
                    root.remote_client.submit_computer_pin(window, cx);
                    root.remote_client.submit_computer_pin(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(fake.pairs.load(Ordering::SeqCst), 1);
            window
                .read_with(&cx, |root, cx| {
                    let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                    assert_eq!(dialog.state, pairing::PairState::WrongPin);
                    let field = dialog.pin_field().unwrap().read(cx);
                    assert!(field.value().0.is_empty());
                    assert!(field.invalid);
                })
                .unwrap();
            assert!(visual.debug_bounds("COMPUTER_PAIR_ERROR").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_PIN_INPUT").is_some());

            // 3. Locked state hides PIN boxes and leaves Use pairing link active.
            *fake.refusal.lock().unwrap() = Some("pinLocked".into());
            window
                .update(&mut cx, |root, window, cx| {
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .pin_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |f, cx| {
                        f.replace_text_in_range(None, "111111", window, cx)
                    });
                    root.remote_client.submit_computer_pin(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(fake.pairs.load(Ordering::SeqCst), 2);
            window
                .read_with(&cx, |root, _| {
                    assert_eq!(
                        root.remote_client.ui.pair.as_ref().unwrap().state,
                        pairing::PairState::Locked
                    );
                })
                .unwrap();
            assert!(visual.debug_bounds("COMPUTER_PAIR_PIN_INPUT").is_none());
            assert!(visual.debug_bounds("COMPUTER_PAIR_ERROR").is_some());
            let use_link = visual.debug_bounds("COMPUTER_PAIR_USE_LINK").unwrap();
            visual.simulate_click(use_link.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());
            assert!(visual.debug_bounds("COMPUTER_PAIR_PIN_INPUT").is_none());

            // 4. Re-open PIN dialog -> NoPin state hides PIN boxes and leaves Use pairing link active.
            *fake.refusal.lock().unwrap() = Some("noPin".into());
            window
                .update(&mut cx, |root, window, cx| {
                    let computer = fake.computers.lock().unwrap()[1].clone();
                    root.remote_client.open_computer_pin_pair(
                        computer,
                        pairing::Purpose::PairOnly,
                        window,
                        cx,
                    );
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .pin_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |f, cx| {
                        f.replace_text_in_range(None, "482913", window, cx)
                    });
                    root.remote_client.submit_computer_pin(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    assert_eq!(
                        root.remote_client.ui.pair.as_ref().unwrap().state,
                        pairing::PairState::NoPin
                    );
                })
                .unwrap();
            assert!(visual.debug_bounds("COMPUTER_PAIR_PIN_INPUT").is_none());
            assert!(visual.debug_bounds("COMPUTER_PAIR_USE_LINK").is_some());

            // 5. Signing out while PIN dialog is open closes it even when a LAN endpoint is known.
            window
                .update(&mut cx, |root, window, cx| {
                    let computer = fake.computers.lock().unwrap()[1].clone();
                    root.remote_client.open_computer_pin_pair(
                        computer,
                        pairing::Purpose::PairOnly,
                        window,
                        cx,
                    );
                    assert!(root.remote_client.ui.pair.as_ref().unwrap().is_pin());
                    root.app_store.update(cx, |store, cx| {
                        store.apply_remote_status(RemoteStatus::default(), true);
                        cx.notify();
                    });
                    root.leave_other_computers_when_signed_out(window, cx);
                    assert!(root.remote_client.ui.pair.is_none());
                })
                .unwrap();

            // 6. Signed back in, submitting a valid PIN pairs cleanly via remote_pair.
            *fake.refusal.lock().unwrap() = None;
            store.update(&mut cx, |store, cx| {
                store.apply_remote_status(
                    RemoteStatus {
                        state: RemoteState::Connected {
                            since: chrono::Utc::now(),
                        },
                        host_id: Some("1".into()),
                        ..Default::default()
                    },
                    false,
                );
                cx.notify();
            });
            window
                .update(&mut cx, |root, window, cx| {
                    let computer = fake.computers.lock().unwrap()[1].clone();
                    root.remote_client.open_computer_pin_pair(
                        computer,
                        pairing::Purpose::PairOnly,
                        window,
                        cx,
                    );
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .pin_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |f, cx| {
                        f.replace_text_in_range(None, "482913", window, cx)
                    });
                    root.remote_client.submit_computer_pin(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    assert!(root.remote_client.ui.pair.is_none());
                })
                .unwrap();
            assert!(fake.computers.lock().unwrap()[1].paired);
            assert_eq!(fake.pair_ops.lock().unwrap().last(), Some(&"pair_pin"));
        });
    }
}

#[test]
fn offline_computer_use_pairing_link_opens_targeted_lan_link_entry_with_fingerprint_validation() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, clients) = fixture(&mut cx, temp.path());
            {
                let mut rows = fake.computers.lock().unwrap();
                rows[1].online = false;
                rows[1].paired = false;
            }
            clients.update(&mut cx, |clients, cx| clients.refresh(cx));
            cx.run_until_parked();

            let window = add_window(&mut cx, &store, temp.path(), "offline-use-link");
            // 1. Opening pairing for a relay-offline computer gates PIN submission in TargetOffline.
            window
                .update(&mut cx, |root, window, cx| {
                    let target = fake.computers.lock().unwrap()[1].clone();
                    root.remote_client.open_computer_pair(
                        target,
                        pairing::Purpose::PairOnly,
                        window,
                        cx,
                    );
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            window
                .read_with(&cx, |root, _| {
                    let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                    assert!(dialog.is_pin());
                    assert_eq!(dialog.state, pairing::PairState::TargetOffline);
                })
                .unwrap();
            assert!(visual.debug_bounds("COMPUTER_PAIR_PIN_INPUT").is_none());
            let use_link = visual
                .debug_bounds("COMPUTER_PAIR_USE_LINK")
                .expect("offline PIN modal must offer Use pairing link");

            // 2. Clicking Use pairing link switches to targeted link entry (not TargetOffline).
            visual.simulate_click(use_link.center(), Default::default());
            cx.run_until_parked();
            assert!(
                visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some(),
                "Use pairing link on a relay-offline host must show the link input"
            );
            window
                .read_with(&cx, |root, cx| {
                    let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                    assert!(!dialog.is_pin());
                    assert_eq!(dialog.state, pairing::PairState::Entry);
                    assert_eq!(
                        dialog.computer.as_ref().unwrap().fingerprint,
                        "630d cd29 66c4 3366 9112"
                    );
                    assert!(dialog.link_field().unwrap().read(cx).text().is_empty());
                })
                .unwrap();

            // 3. Mismatched LAN link is rejected by target fingerprint validation without pairing.
            let wrong_host_lan_link = "runner://pair?v=1&fp=bbbbbbbbbbbbbbbbbbbb&k=secret-canary-0123456789&n=Other&lan=192.168.1.99";
            window
                .update(&mut cx, |root, window, cx| {
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |f, cx| f.set_text(wrong_host_lan_link, cx));
                    root.remote_client.submit_computer_link(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(fake.pairs.load(Ordering::SeqCst), 0);
            window
                .read_with(&cx, |root, _| {
                    assert_eq!(
                        root.remote_client.ui.pair.as_ref().unwrap().state,
                        pairing::PairState::TargetMismatch
                    );
                })
                .unwrap();

            // 4. Matching LAN-only link pairs even while the relay listing says offline.
            let matching_lan_link = "runner://pair?v=1&fp=630dcd2966c433669112&k=secret-canary-0123456789&n=Studio&lan=192.168.1.50";
            window
                .update(&mut cx, |root, window, cx| {
                    let field = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .unwrap()
                        .link_field()
                        .unwrap()
                        .clone();
                    field.update(cx, |f, cx| f.set_text(matching_lan_link, cx));
                    root.remote_client.submit_computer_link(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(fake.pairs.load(Ordering::SeqCst), 1);
            assert_eq!(
                fake.pair_links.lock().unwrap().last().unwrap().0,
                matching_lan_link
            );
            window
                .read_with(&cx, |root, _| {
                    assert!(root.remote_client.ui.pair.is_none());
                })
                .unwrap();

            // 5. Direct row-menu path (`open_computer_explicit_link_pair`) on an offline host also opens Entry.
            fake.computers.lock().unwrap()[1].paired = false;
            clients.update(&mut cx, |clients, cx| clients.refresh(cx));
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    let target = fake.computers.lock().unwrap()[1].clone();
                    root.remote_client.open_computer_explicit_link_pair(
                        target,
                        pairing::Purpose::PairOnly,
                        window,
                        cx,
                    );
                })
                .unwrap();
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    let dialog = root.remote_client.ui.pair.as_ref().unwrap();
                    assert!(!dialog.is_pin());
                    assert_eq!(dialog.state, pairing::PairState::Entry);
                })
                .unwrap();
            assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());
        });
    }
}

#[test]
fn forgotten_lan_only_peer_re_pairs_from_remaining_window_and_retry_survives_forgetting_last_row() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    let lan_fp = "630d cd29 66c4 3366 9112".to_owned();
    let lan_peer = Computer {
        id: lan_fp.clone(),
        fingerprint: lan_fp.clone(),
        name: "LAN Studio".into(),
        online: true,
        paired: true,
        relay_host_id: None,
        lan_endpoint: Some(runner_core::remote::DirectEndpoint {
            address: "192.168.1.50".into(),
            port: 41920,
        }),
        available_routes: vec![RouteKind::Lan],
        ..Default::default()
    };
    let self_row = fake.computers.lock().unwrap()[0].clone();
    *fake.computers.lock().unwrap() = vec![self_row, lan_peer.clone()];
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();

    let window = add_window(&mut cx, &store, temp.path(), "forgotten-lan-window");
    window
        .update(&mut cx, |root, window, cx| {
            root.choose_computer(lan_peer.clone(), false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    // 1. Should-fix 6: Another window forgets the LAN-only peer, removing its only local row.
    clients.update(&mut cx, |clients, _| {
        clients.send(Command::Forget(lan_fp.clone()));
    });
    cx.run_until_parked();
    assert!(
        !fake
            .computers
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.id == lan_fp),
        "forgetting a LAN-only peer removes its sole local row"
    );
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.open_computer_pair(
                lan_peer.clone(),
                pairing::Purpose::Open { new_window: false },
                window,
                cx,
            );
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .expect("Pair on forgotten LAN-only peer must open link entry");
            assert!(!dialog.is_pin());
            assert_eq!(dialog.state, pairing::PairState::Entry);
            assert!(dialog.allow_missing_target);
            assert!(!dialog.target_missing);
        })
        .unwrap();

    // Wrong-host fingerprint is still rejected even when the local row is gone.
    let wrong_link =
        "runner://pair?v=1&fp=bbbbbbbbbbbbbbbbbbbb&k=secret-canary-0123456789&n=Other&lan=192.168.1.99";
    window
        .update(&mut cx, |root, window, cx| {
            let field = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .clone();
            field.update(cx, |f, cx| f.set_text(wrong_link, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert_eq!(
                root.remote_client.ui.pair.as_ref().unwrap().state,
                pairing::PairState::TargetMismatch
            );
        })
        .unwrap();
    assert_eq!(fake.pairs.load(Ordering::SeqCst), 0);

    // Expired link fails with Expired while keeping the dialog open and bound.
    let matching_link =
        "runner://pair?v=1&fp=630dcd2966c433669112&k=secret-canary-0123456789&n=LAN+Studio&lan=192.168.1.50";
    *fake.refusal.lock().unwrap() = Some("wrongPin".into());
    window
        .update(&mut cx, |root, window, cx| {
            let field = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .clone();
            field.update(cx, |f, cx| f.set_text(matching_link, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
            assert_eq!(dialog.state, pairing::PairState::Expired);
            assert!(!dialog.target_missing);
        })
        .unwrap();

    // Fresh matching link pairs cleanly.
    *fake.refusal.lock().unwrap() = None;
    let fresh_link =
        "runner://pair?v=1&fp=630dcd2966c433669112&k=secret-canary-9876543210&n=LAN+Studio&lan=192.168.1.50";
    window
        .update(&mut cx, |root, window, cx| {
            let field = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .clone();
            field.update(cx, |f, cx| f.set_text(fresh_link, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.ui.pair.is_none());
        })
        .unwrap();

    // 2. Plausible 6b: Targeted `again=true` submission forgets the peer's last local row and
    //    fails on the first link; retrying with a fresh link must succeed without re-forgetting
    //    or failing on the missing local row.
    fake.pair_ops.lock().unwrap().clear();
    {
        let mut rows = fake.computers.lock().unwrap();
        let row = rows.iter_mut().find(|r| r.id == lan_fp).unwrap();
        row.relay_host_id = None;
        row.lan_endpoint = Some(runner_core::remote::DirectEndpoint {
            address: "192.168.1.50".into(),
            port: 41920,
        });
        row.paired = true;
        row.online = true;
    }
    clients.update(&mut cx, |clients, cx| {
        clients
            .connections
            .insert(lan_fp.clone(), Connection::Revoked);
        clients.refresh(cx);
    });
    cx.run_until_parked();
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.open_computer_link_pair(
                lan_peer.clone(),
                pairing::Purpose::PairOnly,
                window,
                cx,
            );
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
            assert!(dialog.again);
            assert!(!dialog.allow_missing_target);
        })
        .unwrap();

    *fake.refusal.lock().unwrap() = Some("wrongPin".into());
    window
        .update(&mut cx, |root, window, cx| {
            let field = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .clone();
            field.update(cx, |f, cx| f.set_text(matching_link, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(*fake.pair_ops.lock().unwrap(), ["forget", "pair"]);
    assert!(
        !fake
            .computers
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.id == lan_fp),
        "first targeted submit forgot and removed the last local row"
    );
    window
        .read_with(&cx, |root, _| {
            let dialog = root.remote_client.ui.pair.as_ref().unwrap();
            assert_eq!(dialog.state, pairing::PairState::Expired);
            assert!(
                !dialog.again,
                "retry must not re-forget an already-forgotten row"
            );
            assert!(
                dialog.allow_missing_target,
                "retry must allow the missing local row while keeping fingerprint validation"
            );
            assert!(!dialog.target_missing);
        })
        .unwrap();

    // Retry with a fresh matching link succeeds without calling forget again.
    *fake.refusal.lock().unwrap() = None;
    window
        .update(&mut cx, |root, window, cx| {
            let field = root
                .remote_client
                .ui
                .pair
                .as_ref()
                .unwrap()
                .link_field()
                .unwrap()
                .clone();
            field.update(cx, |f, cx| f.set_text(fresh_link, cx));
            root.remote_client.submit_computer_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(*fake.pair_ops.lock().unwrap(), ["forget", "pair", "pair"]);
    window
        .read_with(&cx, |root, _| {
            assert!(root.remote_client.ui.pair.is_none());
        })
        .unwrap();

    // 3. Rejected #7 nit: "no reachable route" maps to NoRelayRoute and sets the right validation message.
    assert_eq!(
        pairing::PairState::refusal("This pairing link has no reachable route.", false),
        pairing::PairState::NoRelayRoute
    );
}

#[test]
fn remote_shell_live_titles_prefer_attached_mirror_and_respect_pinned_rename() {
    use runner_core::protocol::terminal::TerminalFrame;
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let mut data = overview();
    data.tabs[0].name.clear();
    let shell = data.sessions.get_mut("s").unwrap();
    shell.kind = runner_core::companion::SessionKind::Shell;
    shell.runtime = None;
    shell.title = "newsboat".into();
    shell.default_title = Some("zsh".into());
    shell.title_pinned = None;
    fake.set_overview(data.clone());

    let window = add_window(&mut cx, &store, temp.path(), "remote-shell-live-title");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_until(&mut visual, "remote shell mirror attached", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        window
            .read_with(visual, |root, _| {
                root.remote_client
                    .workspace()
                    .and_then(|ws| ws.terminals.get("s"))
                    .is_some_and(|pane| pane.attachment.terminal.viewer_count() > 0)
            })
            .unwrap()
    });
    fake.frame_entries.lock().unwrap()[0].recv().unwrap();

    // 0. Before any OSC 2 arrives on the remote stream, the host overview's live title stays visible.
    wait_until(
        &mut visual,
        "host overview live title preserved",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            visual.debug_bounds("PANE_TITLE:newsboat").is_some()
        },
    );

    // 1. Empty OSC 2 on the stream clears the overview title immediately to `default_title` (`zsh`).
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\x1b]2;\x1b\\".to_vec().into(),
        }))
        .unwrap();
    wait_until(&mut visual, "empty OSC 2 clears overview title", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        visual.debug_bounds("PANE_TITLE:zsh").is_some()
    });

    // 2. Live OSC 2 in remote output stream updates attached_title and pane header label immediately.
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\x1b]2;\xe2\xa0\x8b Fix OSC 133 | runner\x1b\\"
                .to_vec()
                .into(),
        }))
        .unwrap();
    wait_until(&mut visual, "remote OSC 2 live title rendered", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        visual
            .debug_bounds("PANE_TITLE:⠋ Fix OSC 133 | runner")
            .is_some()
            && visual
                .debug_bounds("SIDEBAR_ITEM_TITLE:⠋ Fix OSC 133 | runner")
                .is_some()
    });

    // 2b. While live VT title is active, a host overview title update refreshes the sidebar's
    //     cached remote_sessions quietly; a subsequent resync clears live_title so both pane
    //     header and sidebar fall back to the fresh overview title rather than the stale one.
    let mut refreshed = data.clone();
    refreshed.sessions.get_mut("s").unwrap().title = "htop".into();
    fake.set_overview(refreshed);
    wait_until(
        &mut visual,
        "overview title cached silently while live mirror title wins",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            window
                .read_with(visual, |root, _| {
                    root.remote_client
                        .workspace()
                        .and_then(|ws| ws.last_overview.as_ref())
                        .and_then(|o| o.sessions.get("s"))
                        .map(|s| s.title.as_str())
                        == Some("htop")
                })
                .unwrap()
                && visual
                    .debug_bounds("PANE_TITLE:⠋ Fix OSC 133 | runner")
                    .is_some()
        },
    );
    let attaches_before = fake.attaches.lock().unwrap().len();
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resync))
        .unwrap();
    wait_until(
        &mut visual,
        "resync clears live_title and falls back to fresh cached overview title",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(20));
            visual.run_until_parked();
            fake.attaches.lock().unwrap().len() > attaches_before
                && visual.debug_bounds("PANE_TITLE:htop").is_some()
                && visual.debug_bounds("SIDEBAR_ITEM_TITLE:htop").is_some()
        },
    );
    let active_sender = fake.frame_senders.lock().unwrap().len() - 1;
    let _ = fake.frame_entries.lock().unwrap()[active_sender].recv();

    // 3. Empty OSC 2 reverts remote shell pane header back to its default_title (`zsh`).
    fake.frame_senders.lock().unwrap()[active_sender]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\x1b]2;\x1b\\".to_vec().into(),
        }))
        .unwrap();
    wait_until(&mut visual, "empty OSC 2 reverts remote title", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        visual.debug_bounds("PANE_TITLE:zsh").is_some()
    });

    // 4. Pinned manual rename stays pinned over live remote OSC 2 titles.
    let mut pinned = data.clone();
    let shell = pinned.sessions.get_mut("s").unwrap();
    shell.title = "Build logs".into();
    shell.title_pinned = Some(true);
    fake.set_overview(pinned);
    fake.frame_senders.lock().unwrap()[active_sender]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\x1b]2;newsboat\x1b\\".to_vec().into(),
        }))
        .unwrap();
    wait_until(&mut visual, "pinned remote title wins", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        window
            .read_with(visual, |root, cx| {
                root.attached_title("s", cx).as_deref() == Some("newsboat")
            })
            .unwrap()
            && visual.debug_bounds("PANE_TITLE:Build logs").is_some()
    });

    // 5. Older hosts that omit both `title_pinned` and `default_title` preserve their overview
    //    label instead of letting raw OSC 2 overwrite a manual rename.
    let mut legacy = data;
    let shell = legacy.sessions.get_mut("s").unwrap();
    shell.title = "Legacy manual name".into();
    shell.title_pinned = None;
    shell.default_title = None;
    fake.set_overview(legacy);
    fake.frame_senders.lock().unwrap()[active_sender]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\x1b]2;htop\x1b\\".to_vec().into(),
        }))
        .unwrap();
    wait_until(
        &mut visual,
        "legacy host overview label preserved",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            window
                .read_with(visual, |root, cx| {
                    root.attached_title("s", cx).as_deref() == Some("htop")
                })
                .unwrap()
                && visual
                    .debug_bounds("PANE_TITLE:Legacy manual name")
                    .is_some()
        },
    );
}

#[test]
fn remote_raw_osc2_titles_isolate_sibling_panes_skip_agent_spinners_and_coalesce() {
    use crate::render_counts::RenderCounts;
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());

    let mut data = overview();
    let mut agent = data.sessions["s"].clone();
    agent.kind = runner_core::companion::SessionKind::Chat;
    agent.runtime = Some("codex".into());
    agent.title = "Codex".into();
    agent.status.status = runner_core::companion::Status::Idle;
    agent.status.reason = None;
    agent.status.unread = false;
    data.sessions.insert("s-agent".into(), agent);

    let shell = data.sessions.get_mut("s").unwrap();
    shell.kind = runner_core::companion::SessionKind::Shell;
    shell.runtime = None;
    shell.title = "zsh".into();
    shell.default_title = Some("zsh".into());
    shell.title_pinned = None;
    shell.status.status = runner_core::companion::Status::Idle;
    shell.status.reason = None;
    shell.status.unread = false;

    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": { "session": "s" },
        "b": { "session": "s-agent" }
    }))
    .unwrap();
    fake.set_overview(data.clone());

    let window = add_window(&mut cx, &store, temp.path(), "remote-osc2-redraw-isolation");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_until(&mut visual, "both remote split panes attached", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        window
            .read_with(visual, |root, _| {
                root.remote_client.workspace().is_some_and(|ws| {
                    ws.terminals
                        .get("s")
                        .is_some_and(|pane| pane.attachment.terminal.viewer_count() > 0)
                        && ws
                            .terminals
                            .get("s-agent")
                            .is_some_and(|pane| pane.attachment.terminal.viewer_count() > 0)
                })
            })
            .unwrap()
    });
    for entry in fake.frame_entries.lock().unwrap().iter() {
        let _ = entry.recv();
    }

    let (shell_pane, agent_pane, shell_mirror, agent_mirror, shell_addr, agent_addr) = window
        .read_with(&visual, |root, _| {
            let layout = root.remote_client.layout().unwrap();
            let leaves = layout.root.leaves();
            let shell_leaf = leaves
                .iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("s"))
                .unwrap()
                .id
                .clone();
            let agent_leaf = leaves
                .iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("s-agent"))
                .unwrap()
                .id
                .clone();
            let ws = root.remote_client.workspace().unwrap();
            let s_mirror = ws.terminals["s"].attachment.terminal.clone();
            let a_mirror = ws.terminals["s-agent"].attachment.terminal.clone();
            let s_addr = s_mirror.session_id().to_owned();
            let a_addr = a_mirror.session_id().to_owned();
            (shell_leaf, agent_leaf, s_mirror, a_mirror, s_addr, a_addr)
        })
        .unwrap();
    let shell_pane_key = format!("pane:{shell_pane}");
    let agent_pane_key = format!("pane:{agent_pane}");
    let agent_terminal_key = format!("terminal:{agent_addr}");
    let shell_terminal_key = format!("terminal:{shell_addr}");

    let counts = RenderCounts::default();
    visual.update(|_, cx| cx.set_global(counts.clone()));
    let root_notifies = Arc::new(AtomicUsize::new(0));
    let shell_region_notifies = Arc::new(AtomicUsize::new(0));
    let agent_region_notifies = Arc::new(AtomicUsize::new(0));
    let root_entity = window.entity(&visual).unwrap();
    let (shell_region, agent_region) = window
        .read_with(&visual, |root, _| {
            let tab_id = &root.remote_client.layout().unwrap().id;
            (
                root.render_regions[&format!("pane:{tab_id}:{shell_pane}")].clone(),
                root.render_regions[&format!("pane:{tab_id}:{agent_pane}")].clone(),
            )
        })
        .unwrap();
    let _obs = visual.update(|_, cx| {
        let r_notifies = root_notifies.clone();
        let s_notifies = shell_region_notifies.clone();
        let a_notifies = agent_region_notifies.clone();
        (
            cx.observe(&root_entity, move |_, _| {
                r_notifies.fetch_add(1, Ordering::SeqCst);
            }),
            cx.observe(&shell_region, move |_, _| {
                s_notifies.fetch_add(1, Ordering::SeqCst);
            }),
            cx.observe(&agent_region, move |_, _| {
                a_notifies.fetch_add(1, Ordering::SeqCst);
            }),
        )
    });

    // Open the right side panel and settle layout/bounds before attaching render counters so
    // `side-panel == 0` assertions are backed by a seeded counter.
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    for _ in 0..4 {
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(30));
        visual.run_until_parked();
    }

    // Seed counters and settle initial cooldowns.
    counts.0.borrow_mut().clear();
    window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
    for _ in 0..6 {
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(30));
        visual.run_until_parked();
    }
    {
        let seeded = counts.0.borrow();
        assert!(seeded.get(&shell_pane_key).copied().unwrap_or(0) > 0);
        assert!(seeded.get(&agent_pane_key).copied().unwrap_or(0) > 0);
        assert!(seeded.get(&shell_terminal_key).copied().unwrap_or(0) > 0);
        assert!(seeded.get(&agent_terminal_key).copied().unwrap_or(0) > 0);
        assert!(seeded.get("sidebar").copied().unwrap_or(0) > 0);
    }

    // 1. Raw OSC 2 spinner ticks on a remote AGENT pane must never notify NativeRoot, sidebar,
    //    or either pane's CachedRegion (only the agent's own TerminalViewport repaints on output).
    counts.0.borrow_mut().clear();
    root_notifies.store(0, Ordering::SeqCst);
    shell_region_notifies.store(0, Ordering::SeqCst);
    agent_region_notifies.store(0, Ordering::SeqCst);
    let spinners = ["⠋", "⠙", "⠹", "⠸", "⠼"];
    for spinner in spinners {
        agent_mirror.test_feed(
            fake.next_seq(),
            format!("\x1b]2;{spinner} Agent step\x1b\\").as_bytes(),
        );
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(20));
        visual.run_until_parked();
    }
    visual.executor().advance_clock(Duration::from_millis(160));
    visual.run_until_parked();
    assert_eq!(
        root_notifies.load(Ordering::SeqCst),
        0,
        "remote agent OSC 2 spinner ticks must not notify NativeRoot"
    );
    assert_eq!(
        shell_region_notifies.load(Ordering::SeqCst),
        0,
        "remote agent OSC 2 spinner ticks must not notify shell pane CachedRegion"
    );
    assert_eq!(
        agent_region_notifies.load(Ordering::SeqCst),
        0,
        "remote agent OSC 2 spinner ticks must not notify agent pane CachedRegion"
    );
    {
        let rendered = counts.0.borrow();
        assert_eq!(rendered.get(&shell_pane_key).copied().unwrap_or(0), 0);
        assert_eq!(rendered.get(&shell_terminal_key).copied().unwrap_or(0), 0);
        assert_eq!(rendered.get("sidebar").copied().unwrap_or(0), 0);
        assert_eq!(rendered.get("side-panel").copied().unwrap_or(0), 0);
    }

    // 2. Rapid 100 Hz (10 ms step) raw OSC 2 burst on an unpinned remote SHELL pane — plus a
    //    duplicate title-only host overview push — coalesces updates (~120 ms) and isolates
    //    sibling panes, side-panel, and NativeRoot (local ~10 Hz is covered in `redraw_tests.rs`).
    counts.0.borrow_mut().clear();
    root_notifies.store(0, Ordering::SeqCst);
    shell_region_notifies.store(0, Ordering::SeqCst);
    agent_region_notifies.store(0, Ordering::SeqCst);
    let injected_title = format!("{} Tick 5", spinners[5 % spinners.len()]);
    for tick in 0..10 {
        let frame = spinners[tick % spinners.len()];
        shell_mirror.test_feed(
            fake.next_seq(),
            format!("\x1b]2;{frame} Tick {tick}\x1b\\").as_bytes(),
        );
        if tick == 5 {
            let mut dup = data.clone();
            dup.sessions.get_mut("s").unwrap().title = injected_title.clone();
            fake.set_overview(dup);
        }
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(10));
        visual.run_until_parked();
    }
    wait_until(
        &mut visual,
        "final remote shell tick and injected overview applied",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(20));
            visual.run_until_parked();
            let overview_applied = window
                .read_with(visual, |root, _| {
                    root.remote_client
                        .workspace()
                        .and_then(|ws| ws.last_overview.as_ref())
                        .and_then(|o| o.sessions.get("s"))
                        .map(|s| s.title.as_str())
                        == Some(injected_title.as_str())
                })
                .unwrap();
            overview_applied && visual.debug_bounds("PANE_TITLE:⠼ Tick 9").is_some()
        },
    );
    assert_eq!(
        root_notifies.load(Ordering::SeqCst),
        0,
        "remote shell title burst + duplicate overview must not notify NativeRoot"
    );
    assert_eq!(
        agent_region_notifies.load(Ordering::SeqCst),
        0,
        "sibling agent CachedRegion must never be notified on shell title burst"
    );
    let shell_region_hits = shell_region_notifies.load(Ordering::SeqCst);
    assert!(
        (1..=3).contains(&shell_region_hits),
        "10-tick burst must coalesce shell pane CachedRegion notifications (~120 ms): hits={shell_region_hits}"
    );
    {
        let rendered = counts.0.borrow();
        assert_eq!(
            rendered.get(&agent_pane_key).copied().unwrap_or(0),
            0,
            "sibling agent pane must not re-render on shell title burst: {rendered:?}"
        );
        assert_eq!(
            rendered.get(&agent_terminal_key).copied().unwrap_or(0),
            0,
            "sibling agent terminal must not re-render on shell title burst: {rendered:?}"
        );
        assert_eq!(
            rendered.get("side-panel").copied().unwrap_or(0),
            0,
            "side-panel must not re-render on shell title burst: {rendered:?}"
        );
        let sidebar_renders = rendered.get("sidebar").copied().unwrap_or(0);
        assert!(
            (1..=3).contains(&sidebar_renders),
            "10-tick burst should coalesce sidebar updates: {rendered:?}"
        );
    }

    // 3. Pinning the shell makes subsequent raw OSC 2 ticks silent across root, CachedRegions,
    //    sibling panes, and sidebar.
    let mut pinned = data;
    let shell = pinned.sessions.get_mut("s").unwrap();
    shell.title = "Build logs".into();
    shell.title_pinned = Some(true);
    fake.set_overview(pinned);
    wait_until(&mut visual, "pinned shell label applied", |visual| {
        visual.executor().advance_clock(Duration::from_millis(30));
        visual.run_until_parked();
        visual.debug_bounds("PANE_TITLE:Build logs").is_some()
    });
    for _ in 0..5 {
        visual.executor().advance_clock(Duration::from_millis(40));
        visual.run_until_parked();
    }
    counts.0.borrow_mut().clear();
    root_notifies.store(0, Ordering::SeqCst);
    shell_region_notifies.store(0, Ordering::SeqCst);
    agent_region_notifies.store(0, Ordering::SeqCst);
    for tick in 0..5 {
        shell_mirror.test_feed(
            fake.next_seq(),
            format!("\x1b]2;ignored-{tick}\x1b\\").as_bytes(),
        );
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(30));
        visual.run_until_parked();
    }
    visual.executor().advance_clock(Duration::from_millis(160));
    visual.run_until_parked();
    assert_eq!(root_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(shell_region_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(agent_region_notifies.load(Ordering::SeqCst), 0);
    {
        let rendered = counts.0.borrow();
        assert_eq!(rendered.get(&agent_pane_key).copied().unwrap_or(0), 0);
        assert_eq!(rendered.get(&agent_terminal_key).copied().unwrap_or(0), 0);
        assert_eq!(rendered.get("sidebar").copied().unwrap_or(0), 0);
    }
    assert!(visual.debug_bounds("PANE_TITLE:Build logs").is_some());
}

#[test]
fn route_pill_highlights_only_the_live_outgoing_route() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in theme::ThemeVariant::ALL {
        theme::set_active_variant(variant);
        for route in RouteKind::ALL {
            assert_eq!(
                route_pill_tint(LinkState::Active, Some(route)),
                Some(theme::accent())
            );
        }
        assert_eq!(route_pill_tint(LinkState::Active, None), None);
        assert_eq!(route_pill_tint(LinkState::Online, None), None);
        assert_eq!(
            route_pill_tint(LinkState::Degraded, Some(RouteKind::Tailscale)),
            Some(theme::info())
        );
        assert_eq!(
            route_pill_tint(LinkState::Degraded, Some(RouteKind::Relay)),
            None
        );
    }
}

#[test]
fn topology_merges_both_directions_and_does_not_borrow_latency_from_another_route() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_, _, clients) = fixture(&mut cx, temp.path());
    let mut computers = computers();
    let mut trust = RemoteTrust::default();
    let mut inbound = device("Studio", "inbound");
    inbound.connected_route = Some(RouteKind::Tailscale);
    trust.devices.push(inbound);
    computers[1].active_route = Some(RouteKind::Relay);
    computers[1].active_rtt_ms = Some(350);
    let matches = HashMap::from([(computers[1].id.clone(), "inbound".to_owned())]);
    let read_link = |computers: &[Computer], cx: &TestAppContext| {
        clients.read_with(cx, |clients, _| {
            let peers = settings_peers(
                computers,
                &trust,
                &matches,
                clients,
                &gpui::ScrollHandle::new(),
            );
            assert_eq!(peers.len(), 1);
            assert_eq!(peers[0].link.access, Access::Both);
            peers[0].link
        })
    };
    let direct = read_link(&computers, &cx);
    assert_eq!(direct.route, RouteKind::Tailscale);
    assert_eq!(direct.outgoing, Some(RouteKind::Relay));
    assert_eq!(direct.graph_rtt(), None);
    assert_eq!(direct.outgoing_rtt, Some(350));
    computers[1].active_route = Some(RouteKind::Lan);
    let slow = read_link(&computers, &cx);
    assert_eq!(slow.route, RouteKind::Lan);
    assert_eq!(slow.state, LinkState::Degraded);
    assert_eq!(slow.graph_rtt(), Some(350));
    for (conn, state) in [
        (Connection::Reconnecting, LinkState::Reconnecting),
        (Connection::Revoked, LinkState::Revoked),
    ] {
        clients.update(&mut cx, |clients, _| {
            clients.connections.insert("host".into(), conn);
        });
        let failed = read_link(&computers, &cx);
        assert_eq!(failed.state, state);
        assert_eq!(failed.graph_rtt(), None);
    }
}

#[test]
fn settings_graph_hover_routes_pair_actions_and_narrow_layout_follow_the_same_peer() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, _, clients) = fixture(&mut cx, temp.path());
        let window = add_window(&mut cx, &store, temp.path(), "topology");
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, cx| {
                root.route = AppRoute::Settings;
                root.settings_page.pane = crate::surfaces::settings::page::SettingsPane::Remote;
                cx.notify();
            })
            .unwrap();
        clients.update(&mut cx, |clients, cx| {
            clients.computers[1].active_route = Some(RouteKind::Tailscale);
            clients.computers[1].active_rtt_ms = Some(17);
            cx.notify();
        });
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        let node = visual.debug_bounds("REMOTE_TOPOLOGY_PEER").unwrap();
        let row = visual.debug_bounds("REMOTE_COMPUTER_ROW").unwrap();
        assert!(visual.debug_bounds("REMOTE_DEVICES_EMPTY").is_none());
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_ADD_SLOT").is_none());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_MENU_TRIGGER")
            .is_none());
        let chevron = visual.debug_bounds("REMOTE_COMPUTER_CHEVRON").unwrap();
        assert!(row.contains(&chevron.center()));
        assert!(node.bottom() < row.top());
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_RTT").is_some());
        assert!(visual
            .debug_bounds("REMOTE_TOPOLOGY_RTT_ROUTE:tailscale")
            .is_some());
        assert!(visual
            .debug_bounds("REMOTE_TOPOLOGY_LABEL:Tailscale")
            .is_some());
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_RELAY").is_none());
        for target in [node, row] {
            visual.simulate_mouse_move(target.center(), None, Default::default());
            visual.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    assert_eq!(root.remote_client.ui.hovered_peer.as_deref(), Some("host"))
                })
                .unwrap();
            visual.simulate_mouse_move(point(px(0.), px(0.)), None, Default::default());
            visual.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    assert!(root.remote_client.ui.hovered_peer.is_none())
                })
                .unwrap();
        }
        visual.simulate_click(node.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_some());
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_none());

        // Switching to Relay keeps the card in place, shows a cloud latency pill and Relay on the card, and draws no Relay box.
        clients.update(&mut cx, |clients, cx| {
            let host = &mut clients.computers[1];
            host.active_route = Some(RouteKind::Relay);
            host.active_rtt_ms = Some(37);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(visual.debug_bounds("REMOTE_TOPOLOGY_PEER"), Some(node));
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_RELAY").is_none());
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_RTT").is_some());
        assert!(visual
            .debug_bounds("REMOTE_TOPOLOGY_RTT_ROUTE:relay")
            .is_some());
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_LABEL:Relay").is_some());

        // Going idle keeps the card in place with no pill and Online (no route name) on the card.
        clients.update(&mut cx, |clients, cx| {
            let host = &mut clients.computers[1];
            host.active_route = None;
            host.active_rtt_ms = None;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(visual.debug_bounds("REMOTE_TOPOLOGY_PEER"), Some(node));
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_RELAY").is_none());
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_RTT").is_none());
        assert!(visual
            .debug_bounds("REMOTE_TOPOLOGY_LABEL:Online")
            .is_some());

        clients.update(&mut cx, |clients, cx| {
            let host = &mut clients.computers[1];
            host.paired = false;
            cx.notify();
        });
        cx.simulate_window_resize(window.into(), size(px(980.), px(900.)));
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_RELAY").is_none());
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_RTT").is_none());
        let node = visual.debug_bounds("REMOTE_TOPOLOGY_PEER").unwrap();
        let host = visual.debug_bounds("REMOTE_TOPOLOGY_HOST").unwrap();
        assert!(host.right() < node.left());
        let details = visual.debug_bounds("REMOTE_TOPOLOGY_DETAILS").unwrap();
        clients.update(&mut cx, |clients, cx| {
            clients.computers[1].name = "Long relay computer name ".repeat(6);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            visual.debug_bounds("REMOTE_TOPOLOGY_DETAILS"),
            Some(details)
        );
        visual.simulate_click(node.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("COMPUTER_PAIR_PIN_INPUT").is_some());
        visual.simulate_keystrokes("escape");
        cx.simulate_window_resize(window.into(), size(px(780.), px(900.)));
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_SUMMARY").is_some());
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_PEER").is_none());
        assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_none());
    }
}

#[test]
fn topology_incoming_only_routes_are_read_only_and_overflow_scrolls_to_devices() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _, clients) = fixture(&mut cx, temp.path());
    let window = add_window(&mut cx, &store, temp.path(), "incoming-graph");
    cx.simulate_window_resize(window.into(), size(px(1120.), px(720.)));
    cx.run_until_parked();
    clients.update(&mut cx, |clients, cx| {
        clients.computers.retain(|c| c.is_self);
        cx.notify();
    });
    let mut phone = device("Phone", "incoming-phone");
    phone.kind = DeviceKind::Phone;
    phone.connected_route = Some(RouteKind::Lan);
    store.update(&mut cx, |store, cx| {
        store.remote_trust = Some(RemoteTrust {
            devices: vec![phone.clone()],
            ..Default::default()
        });
        cx.notify();
    });
    window
        .update(&mut cx, |root, _, cx| {
            root.route = AppRoute::Settings;
            root.settings_page.pane = crate::surfaces::settings::page::SettingsPane::Remote;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    window
        .read_with(&cx, |root, cx| {
            let menus = root.remote_client.ui.menus.borrow();
            assert_eq!(menus.len(), 1);
            assert_eq!(
                menus
                    .values()
                    .next()
                    .unwrap()
                    .menu
                    .read(cx)
                    .trigger_icon_name(),
                "more-horizontal.svg"
            );
        })
        .unwrap();
    let host = visual.debug_bounds("REMOTE_TOPOLOGY_HOST").unwrap();
    let incoming = visual.debug_bounds("REMOTE_TOPOLOGY_PEER").unwrap();
    assert!(host.right() < incoming.left());
    visual.simulate_click(incoming.center(), Default::default());
    visual.run_until_parked();
    let popup = visual.debug_bounds("REMOTE_ROUTES_POPOVER").unwrap();
    assert!(
        popup.top() >= incoming.center().y
            && popup.left() >= px(0.)
            && popup.right() <= incoming.right()
    );
    assert!(visual.debug_bounds("REMOTE_ROUTE_EDIT_LAN").is_none());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    phone.connected = false;
    phone.connected_route = None;
    store.update(&mut cx, |store, cx| {
        store.remote_trust = Some(RemoteTrust {
            devices: (0..12)
                .map(|i| PairedDevice {
                    fingerprint: format!("key-{i}"),
                    ..phone.clone()
                })
                .collect(),
            ..Default::default()
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_TOPOLOGY_PEER").is_none());
    assert!(visual.debug_bounds("REMOTE_TOPOLOGY_OFFLINE").is_some());
    assert!(visual.debug_bounds("REMOTE_DEVICES_EMPTY").is_none());
    let more = visual.debug_bounds("REMOTE_TOPOLOGY_MORE").unwrap();
    visual.simulate_click(more.center(), Default::default());
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert!(root.settings_page.content_scroll.offset().y < px(-100.))
        })
        .unwrap();
}

#[test]
fn remote_transport_updates_geometry_before_claim_and_take_back_dispatch_1679() {
    struct ReentrantTransport {
        base: Arc<Fake>,
        transport_slot: Mutex<Option<std::sync::Weak<transport::RemoteTransport>>>,
        address: String,
        attached_during_rpc: Mutex<Vec<RemoteTerminal>>,
    }
    impl Transport for ReentrantTransport {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            match &request {
                Request::remote_claim_control { .. } | Request::remote_take_control { .. } => {
                    // Simulate a concurrent resync fallback calling RemoteTransport::attach()
                    // BEFORE remote_claim_control / remote_take_control returns.
                    let rt = self
                        .transport_slot
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(std::sync::Weak::upgrade)
                        .unwrap();
                    let _ = rt.attach(&self.address).unwrap();
                    let last = self.base.attaches.lock().unwrap().last().unwrap().clone();
                    self.attached_during_rpc.lock().unwrap().push(last);
                }
                _ => {}
            }
            self.base.call(request)
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            self.base.subscribe()
        }
        fn attach_remote(&self, config: RemoteTerminal) -> Result<TerminalAttachment, ClientError> {
            self.base.attach_remote(config)
        }
    }

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_, base, _) = fixture(&mut cx, temp.path());
    let config = RemoteTerminal {
        computer: "host".into(),
        session: "s".into(),
        cols: 80,
        rows: 24,
        cell_width: 9,
        cell_height: 18,
        take_control: true,
        passive: false,
    };
    let address = config.address();
    let reentrant = Arc::new(ReentrantTransport {
        base: base.clone(),
        transport_slot: Mutex::new(None),
        address: address.clone(),
        attached_during_rpc: Mutex::new(Vec::new()),
    });
    let connected = Arc::new(AtomicBool::new(true));
    let (client, _lifetime, rt) = transport::RemoteTransport::client_with_handle(
        DaemonClient::new(reentrant.clone()),
        config,
        "Remote".into(),
        connected,
    );
    *reentrant.transport_slot.lock().unwrap() = Some(Arc::downgrade(&rt));
    let _initial = client.attach(&address).unwrap();

    // 1. claim_if_free writes clamped/normalized geometry into self.config BEFORE dispatching RPC.
    rt.claim_if_free(140, 44, 10, 20).unwrap();
    // 2. terminal_take_back also writes clamped/normalized geometry into self.config BEFORE RPC.
    client
        .terminal_take_back(&address, 600, 300, 5000, 22)
        .unwrap();

    let during_rpc = reentrant.attached_during_rpc.lock().unwrap();
    assert_eq!(during_rpc.len(), 2);
    assert_eq!(
        (
            during_rpc[0].cols,
            during_rpc[0].rows,
            during_rpc[0].cell_width,
            during_rpc[0].cell_height,
        ),
        (140, 44, 10, 20),
        "concurrent attach during claim_if_free must carry updated measured size"
    );
    assert_eq!(
        (
            during_rpc[1].cols,
            during_rpc[1].rows,
            during_rpc[1].cell_width,
            during_rpc[1].cell_height,
        ),
        (512, 256, 1024, 22),
        "concurrent attach during terminal_take_back must carry clamped/normalized size"
    );
}

#[test]
fn split_tab_two_pane_auto_take_recovery_converges_to_each_panes_exact_size_1679() {
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    // Build an asymmetric 2-pane split tab ("s" and "s2") so both panes have distinct measured sizes.
    let mut overview = fake.overview.lock().unwrap().clone();
    let mut s2 = overview.sessions["s"].clone();
    s2.title = "Pane 2".into();
    overview.sessions.insert("s2".into(), s2);
    overview.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "column",
        "sizes": [0.65, 0.35],
        "a": { "session": "s" },
        "b": { "session": "s2" }
    }))
    .unwrap();
    let window = add_window(&mut cx, &store, temp.path(), "split-tab-recovery-1679");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.refresh().unwrap();
    visual.run_until_parked();
    let full_cols = window
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal
                .size()
                .0
        })
        .unwrap();
    fake.set_overview(overview);
    wait_until(
        &mut visual,
        "both split panes attach and measure post-split sizes",
        |visual| {
            visual.refresh().unwrap();
            visual.run_until_parked();
            window
                .read_with(visual, |root, cx| {
                    let Some(ws) = root.remote_client.workspace() else {
                        return false;
                    };
                    let Some(pane_s) = ws.terminals.get("s") else {
                        return false;
                    };
                    let Some(pane_s2) = ws.terminals.get("s2") else {
                        return false;
                    };
                    let ps = pane_s.attachment.terminal_interaction.read(cx).pane_size;
                    let ps2 = pane_s2.attachment.terminal_interaction.read(cx).pane_size;
                    ps.is_some_and(|s| s.cols < full_cols) && ps2.is_some()
                })
                .unwrap()
        },
    );
    for entry in fake.frame_entries.lock().unwrap().iter() {
        entry.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    let (mirror_s, mirror_s2, expected_s, expected_s2) = window
        .read_with(&visual, |root, cx| {
            let ws = root.remote_client.workspace().unwrap();
            let ms = ws.terminals["s"].attachment.terminal.clone();
            let ms2 = ws.terminals["s2"].attachment.terminal.clone();
            let ps = ws.terminals["s"]
                .attachment
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap();
            let ps2 = ws.terminals["s2"]
                .attachment
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap();
            (
                ms,
                ms2,
                (ps.cols.clamp(20, 512), ps.rows.clamp(8, 256)),
                (ps2.cols.clamp(20, 512), ps2.rows.clamp(8, 256)),
            )
        })
        .unwrap();
    assert_ne!(
        expected_s, expected_s2,
        "asymmetric split panes should measure distinct sizes"
    );

    let send_resize = |session: &str, cols, rows, controller| {
        let idx = fake
            .attaches
            .lock()
            .unwrap()
            .iter()
            .rposition(|item| item.session == session)
            .unwrap();
        fake.frame_senders.lock().unwrap()[idx]
            .send(Ok(TerminalFrame::Resized {
                seq: fake.next_seq(),
                cols,
                rows,
                cell_width: 0,
                cell_height: 0,
                controller,
            }))
            .unwrap();
    };
    let phone = TerminalController::Browser {
        channel: 0,
        name: "iPhone".into(),
    };
    *fake.controller.lock().unwrap() = phone.clone();
    for id in ["s", "s2"] {
        send_resize(id, 52, 36, phone.clone());
    }
    wait_until(
        &mut visual,
        "both panes show iPhone control at (52, 36)",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            mirror_s.size() == (52, 36)
                && mirror_s2.size() == (52, 36)
                && mirror_s.control().controller == phone
                && mirror_s2.control().controller == phone
                && visual.debug_bounds("CONTROL_BAR").is_some()
        },
    );
    fake.claims.lock().unwrap().clear();
    fake.takes.lock().unwrap().clear();

    // Release ONLY "s" first while "s2" is still held by iPhone: tab_held_elsewhere must wait
    // until all panes in the tab observe None before issuing auto-take claims.
    send_resize("s", 52, 36, TerminalController::None);
    wait_until(
        &mut visual,
        "pane s observes None while s2 stays Browser",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            mirror_s.control().controller == TerminalController::None
        },
    );
    assert!(
        fake.claims.lock().unwrap().is_empty(),
        "tab_held_elsewhere must delay auto-take while sibling pane is still Browser-controlled"
    );

    // Now release "s2" as well -> both panes recover control and converge to their exact sizes
    // regardless of claim ordering (with zero force-takes).
    *fake.controller.lock().unwrap() = TerminalController::None;
    fake.sizes.lock().unwrap().clear();
    send_resize("s2", 52, 36, TerminalController::None);
    wait_until(
        &mut visual,
        "both split panes converge to Desktop control and exact split sizes",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            // A claim can use the shorter grid measured with the takeover banner.
            // Acknowledge the actual viewport updates after the banner disappears.
            let resizes = std::mem::take(&mut *fake.sizes.lock().unwrap());
            for (address, cols, rows) in resizes {
                let (_, id) = runner_core::remote::terminal_target(&address).unwrap();
                let controller = fake.controller.lock().unwrap().clone();
                send_resize(id, cols, rows, controller);
            }
            mirror_s.control().desktop()
                && mirror_s2.control().desktop()
                && mirror_s.size() == expected_s
                && mirror_s2.size() == expected_s2
                && visual.debug_bounds("CONTROL_BAR").is_none()
                && window
                    .read_with(visual, |root, cx| {
                        root.session_is_interactive("s", cx)
                            && root.session_is_interactive("s2", cx)
                    })
                    .unwrap()
        },
    );
    assert!(fake.takes.lock().unwrap().is_empty());
    let claimed_sessions: std::collections::HashSet<String> = fake
        .claims
        .lock()
        .unwrap()
        .iter()
        .map(|(_, session, _, _)| session.clone())
        .collect();
    assert_eq!(
        claimed_sessions,
        std::collections::HashSet::from(["s".to_owned(), "s2".to_owned()])
    );
}

#[test]
fn remote_offline_workspace_disables_control_bar_take_control() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let window = add_window(&mut cx, &store, temp.path(), "remote-offline-control");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.refresh().unwrap();
    visual.run_until_parked();

    let clients = store.read_with(&cx, |store, _| store.remote_clients.clone());
    // Transition host to Connection::Offline while the cached mirror remains visible.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "reconnecting"}),
    );
    wait_until(&mut visual, "reconnecting", |v| {
        clients.read_with(v, |clients, _| clients.connection("host")) == Connection::Reconnecting
    });
    let mut offline_computers = computers();
    offline_computers[1].online = false;
    *fake.computers.lock().unwrap() = offline_computers;
    clients.read_with(&visual, |clients, _| clients.send(Command::Refresh));
    wait_until(&mut visual, "offline", |v| {
        v.refresh().unwrap();
        clients.read_with(v, |clients, _| clients.connection("host")) == Connection::Offline
    });
    visual.refresh().unwrap();
    visual.run_until_parked();

    assert!(
        visual.debug_bounds("REMOTE_TERMINAL_SURFACE").is_some(),
        "cached mirror remains visible when remote goes offline"
    );
    assert!(
        visual.debug_bounds("CONTROL_BAR").is_some(),
        "offline remote tab renders the unified ControlBar"
    );
    let take_btn = visual
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("disabled Take control action stays visible");
    fake.takes.lock().unwrap().clear();
    visual.simulate_click(take_btn.center(), Default::default());
    visual.run_until_parked();
    assert!(
        fake.takes.lock().unwrap().is_empty(),
        "clicking disabled Take control while offline must not issue take_control RPC"
    );
}

#[test]
fn remote_mission_group_control_covers_hidden_members_and_two_windows_1563() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    enable_missions(&fake);
    *fake.controller.lock().unwrap() = TerminalController::HostDesktop;

    let mut data = overview();
    let mut coder_session = data.sessions["s"].clone();
    coder_session.title = "Coder".into();
    let mut reviewer_session = data.sessions["s"].clone();
    reviewer_session.title = "Reviewer".into();
    let mut shell_session = data.sessions["s"].clone();
    shell_session.kind = runner_core::companion::SessionKind::Shell;
    shell_session.title = "Mission Shell".into();
    data.sessions.insert("m-coder".into(), coder_session);
    data.sessions.insert("m-reviewer".into(), reviewer_session);
    data.sessions.insert("m-shell".into(), shell_session);
    data.missions[0].members = vec![
        serde_json::from_value(serde_json::json!({
            "handle": "coder",
            "session": "m-coder",
            "lead": true
        }))
        .unwrap(),
        serde_json::from_value(serde_json::json!({
            "handle": "reviewer",
            "session": "m-reviewer",
            "lead": false
        }))
        .unwrap(),
    ];
    data.missions[0].shells = vec!["m-shell".into()];
    fake.set_overview(data);

    let win1 = add_window(&mut cx, &store, temp.path(), "remote-mission-win-1");
    win1.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    win1.update(&mut cx, |root, _, cx| {
        root.select_remote_item(workspace::Item::Mission("remote-mission".into()), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let mut visual1 = VisualTestContext::from_window(win1.into(), &cx);
    visual1.refresh().unwrap();
    visual1.run_until_parked();

    // 1. On Mission Feed with drawer closed, Feed stays unlocked (no ControlBar).
    assert!(
        visual1.debug_bounds("CONTROL_BAR").is_none(),
        "Mission Feed without open drawer must not show a ControlBar"
    );

    // 2. Select @coder member tab -> ControlBar shows; @reviewer and m-shell are still hidden/unattached.
    win1.update(&mut visual1, |root, window, cx| {
        let ws = root.remote_client.remote_mission_workspace().unwrap();
        ws.update(cx, |ws, cx| {
            ws.select_mission_session("m-coder", window, cx);
        });
    })
    .unwrap();
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    assert!(
        visual1.debug_bounds("CONTROL_BAR").is_some(),
        "member tab held by HostDesktop shows ControlBar"
    );
    win1.read_with(&visual1, |root, _| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(ws.terminals.contains_key("m-coder"));
        assert!(!ws.terminals.contains_key("m-reviewer"));
        assert!(!ws.terminals.contains_key("m-shell"));
    })
    .unwrap();

    // 3. Clicking Take control on @coder takes control of ALL running mission members & shells,
    //    including hidden unattached @reviewer and m-shell!
    fake.takes.lock().unwrap().clear();
    fake.attaches.lock().unwrap().clear();
    let take_btn = visual1.debug_bounds("CONTROL_BAR_TAKE_ACTION").unwrap();
    visual1.simulate_click(take_btn.center(), Default::default());
    visual1.run_until_parked();

    assert!(
        fake.takes
            .lock()
            .unwrap()
            .iter()
            .any(|(_, session, _, _)| session == "m-coder"),
        "already-attached @coder receives take_control"
    );
    let hidden_taken: std::collections::HashSet<String> = fake
        .attaches
        .lock()
        .unwrap()
        .iter()
        .filter(|cfg| cfg.take_control && !cfg.passive)
        .map(|cfg| cfg.session.clone())
        .collect();
    assert!(
        hidden_taken.contains("m-reviewer") && hidden_taken.contains("m-shell"),
        "hidden running mission member & drawer shell must be attached with take_control=true, got {hidden_taken:?}"
    );

    // 4. Switching @coder -> @reviewer -> Feed -> @coder preserves attachments.
    win1.update(&mut visual1, |root, window, cx| {
        let ws = root.remote_client.remote_mission_workspace().unwrap();
        ws.update(cx, |ws, cx| {
            ws.select_mission_session("m-reviewer", window, cx);
            ws.focus_feed("remote-mission", window, cx);
            ws.select_mission_session("m-coder", window, cx);
        });
    })
    .unwrap();
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    win1.read_with(&visual1, |root, _| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(ws.terminals.contains_key("m-coder"));
        assert!(ws.terminals.contains_key("m-reviewer"));
        assert!(ws.terminals.contains_key("m-shell"));
    })
    .unwrap();

    // 5. Open Window 2 on the same remote mission -> Subject::RemoteMission arbitration:
    //    Window 2 attaches passively (passive=true, take_control=false), shows Focus window + Take control.
    *fake.controller.lock().unwrap() = TerminalController::Desktop;
    for (idx, cfg) in fake.attaches.lock().unwrap().iter().enumerate() {
        if matches!(cfg.session.as_str(), "m-coder" | "m-reviewer" | "m-shell") {
            let _ = fake.frame_senders.lock().unwrap()[idx].send(Ok(TerminalFrame::Resized {
                seq: fake.next_seq(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                controller: TerminalController::Desktop,
            }));
        }
    }
    visual1.run_until_parked();
    fake.attaches.lock().unwrap().clear();

    let win2 = add_window(&mut cx, &store, temp.path(), "remote-mission-win-2");
    win2.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    win2.update(&mut cx, |root, _, cx| {
        root.select_remote_item(workspace::Item::Mission("remote-mission".into()), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let mut visual2 = VisualTestContext::from_window(win2.into(), &cx);
    win2.update(&mut visual2, |root, window, cx| {
        let ws = root.remote_client.remote_mission_workspace().unwrap();
        ws.update(cx, |ws, cx| {
            ws.select_mission_session("m-coder", window, cx);
        });
    })
    .unwrap();
    visual2.refresh().unwrap();
    visual2.run_until_parked();

    assert!(
        fake.attaches
            .lock()
            .unwrap()
            .iter()
            .any(|cfg| cfg.session == "m-coder" && cfg.passive && !cfg.take_control),
        "second window on same remote mission must attach passively"
    );
    assert!(
        visual2.debug_bounds("CONTROL_BAR").is_some()
            && visual2.debug_bounds("CONTROL_BAR_FOCUS_WINDOW").is_some(),
        "passive remote mission window shows local duplicate ControlBar with Focus window"
    );

    // OS focusing win2 must NOT steal Subject::RemoteMission ownership from win1.
    win2.update(&mut visual2, |root, window, cx| {
        window.activate_window();
        root.sync_window_activation(window, cx);
    })
    .unwrap();
    visual2.run_until_parked();
    win2.read_with(&visual2, |root, _| {
        assert!(root.remote_client.workspace().unwrap().mission_secondary);
    })
    .unwrap();

    // Clicking Take control on win2 transfers Subject::RemoteMission ownership to win2.
    let take_btn2 = visual2.debug_bounds("CONTROL_BAR_TAKE_ACTION").unwrap();
    visual2.simulate_click(take_btn2.center(), Default::default());
    visual2.run_until_parked();
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    win2.read_with(&visual2, |root, _| {
        assert!(!root.remote_client.workspace().unwrap().mission_secondary);
    })
    .unwrap();
    win1.read_with(&visual1, |root, _| {
        assert!(root.remote_client.workspace().unwrap().mission_secondary);
    })
    .unwrap();
}

#[test]
fn remote_mission_navigation_after_host_takeback_never_evicts_host_and_feed_take_uses_separate_grids_1563(
) {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    enable_missions(&fake);
    *fake.controller.lock().unwrap() = TerminalController::Desktop;

    let mut data = overview();
    let mut coder = data.sessions["s"].clone();
    coder.title = "Coder".into();
    let mut reviewer = data.sessions["s"].clone();
    reviewer.title = "Reviewer".into();
    let mut shell = data.sessions["s"].clone();
    shell.kind = runner_core::companion::SessionKind::Shell;
    shell.title = "Drawer Shell".into();
    data.sessions.insert("m-coder".into(), coder);
    data.sessions.insert("m-reviewer".into(), reviewer);
    data.sessions.insert("m-shell".into(), shell);
    data.missions[0].members = vec![
        serde_json::from_value(serde_json::json!({
            "handle": "coder", "session": "m-coder", "lead": true
        }))
        .unwrap(),
        serde_json::from_value(serde_json::json!({
            "handle": "reviewer", "session": "m-reviewer", "lead": false
        }))
        .unwrap(),
    ];
    data.missions[0].shells = vec!["m-shell".into()];
    fake.set_overview(data);

    let win = add_window(&mut cx, &store, temp.path(), "remote-mission-nav-1563");
    win.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    win.update(&mut cx, |root, _, cx| {
        root.select_remote_item(workspace::Item::Mission("remote-mission".into()), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(win.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.refresh().unwrap();
    visual.run_until_parked();

    // 1. Initial mission member entry (@coder) takes control.
    let before_entry = fake.attaches.lock().unwrap().len();
    win.update(&mut visual, |root, window, cx| {
        let ws = root.remote_client.remote_mission_workspace().unwrap();
        ws.update(cx, |ws, cx| {
            ws.select_mission_session("m-coder", window, cx)
        });
    })
    .unwrap();
    visual.refresh().unwrap();
    visual.run_until_parked();
    assert!(
        fake.attaches.lock().unwrap()[before_entry..]
            .iter()
            .any(|cfg| cfg.session == "m-coder" && cfg.take_control && !cfg.passive),
        "initial entry to @coder takes control"
    );

    // 2. Host takes back the mission -> @coder receives HostDesktop.
    *fake.controller.lock().unwrap() = TerminalController::HostDesktop;
    let coder_idx = fake
        .attaches
        .lock()
        .unwrap()
        .iter()
        .rposition(|cfg| cfg.session == "m-coder")
        .unwrap();
    fake.frame_senders.lock().unwrap()[coder_idx]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols: 90,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::HostDesktop,
        }))
        .unwrap();
    wait_until(&mut visual, "coder shows HostDesktop", |v| {
        v.executor()
            .advance_clock(std::time::Duration::from_millis(4));
        v.run_until_parked();
        win.read_with(v, |root, _| {
            root.remote_client.workspace().unwrap().terminals["m-coder"]
                .attachment
                .terminal
                .control()
                .controller
                == TerminalController::HostDesktop
        })
        .unwrap()
    });

    // 3. Navigating to never-opened @reviewer AND opening never-opened drawer m-shell MUST NOT
    //    send take_control=true or evict the host!
    let before_nav = fake.attaches.lock().unwrap().len();
    fake.takes.lock().unwrap().clear();
    win.update(&mut visual, |root, window, cx| {
        let ws = root.remote_client.remote_mission_workspace().unwrap();
        ws.update(cx, |ws, cx| {
            ws.select_mission_session("m-reviewer", window, cx);
            ws.toggle_terminal_drawer(window, cx);
        });
    })
    .unwrap();
    visual.refresh().unwrap();
    visual.run_until_parked();
    let nav_attaches = fake.attaches.lock().unwrap()[before_nav..].to_vec();
    assert!(
        nav_attaches
            .iter()
            .any(|cfg| cfg.session == "m-reviewer" && !cfg.take_control && cfg.passive),
        "navigating to never-opened @reviewer after host take-back must observe, got {nav_attaches:?}"
    );
    assert!(
        nav_attaches
            .iter()
            .any(|cfg| cfg.session == "m-shell" && !cfg.take_control && cfg.passive),
        "opening drawer shell after host take-back must observe, got {nav_attaches:?}"
    );
    assert!(
        fake.takes.lock().unwrap().is_empty(),
        "navigation must not issue any take_control RPC"
    );

    // 4. Switch to Mission Feed with drawer open and clear m-coder/m-reviewer pane sizes,
    //    then click explicit Take control from the drawer ControlBar:
    //    hidden members MUST receive member-slot height, NOT drawer height!
    win.update(&mut visual, |root, window, cx| {
        let ws = root.remote_client.remote_mission_workspace().unwrap();
        ws.update(cx, |ws, cx| ws.focus_feed("remote-mission", window, cx));
        if let Some(remote) = root.remote_client.workspace.as_mut() {
            for id in ["m-coder", "m-reviewer"] {
                remote.sizes.remove(id);
                if let Some(pane) = remote.terminals.get(id) {
                    pane.attachment
                        .terminal_interaction
                        .update(cx, |i, _| i.pane_size = None);
                }
            }
        }
    })
    .unwrap();
    visual.refresh().unwrap();
    visual.run_until_parked();
    let expected_member_rows = win
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.read(cx)
                .estimated_mission_terminal_size(window, cx)
                .1
                .max(8)
        })
        .unwrap();
    let drawer_rows = win
        .read_with(&visual, |root, cx| {
            root.remote_client.workspace().unwrap().terminals["m-shell"]
                .attachment
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap()
                .rows
        })
        .unwrap();
    assert_ne!(
        expected_member_rows, drawer_rows,
        "member height and drawer height must differ on Feed with open drawer"
    );

    fake.takes.lock().unwrap().clear();
    let take_btn = visual
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("drawer ControlBar visible on Feed");
    visual.simulate_click(take_btn.center(), Default::default());
    visual.run_until_parked();

    let takes = fake.takes.lock().unwrap().clone();
    let coder_take = takes
        .iter()
        .find(|(_, s, _, _)| s == "m-coder")
        .expect("m-coder taken");
    let reviewer_take = takes
        .iter()
        .find(|(_, s, _, _)| s == "m-reviewer")
        .expect("m-reviewer taken");
    let shell_take = takes
        .iter()
        .find(|(_, s, _, _)| s == "m-shell")
        .expect("m-shell taken");
    assert_eq!(
        coder_take.3, expected_member_rows,
        "hidden member on Feed take must use member slot height, not drawer height"
    );
    assert_eq!(reviewer_take.3, expected_member_rows);
    assert_eq!(
        shell_take.3, drawer_rows,
        "drawer shell must use drawer height, not member slot height"
    );
}

#[test]
fn remote_unequal_window_navigation_away_and_delayed_take_after_demotion_never_write_1563() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    // Two remote tabs: Tab A ("s" + drawer shell "d1") and Tab B ("b").
    let mut data = overview();
    let mut s_drawer = data.sessions["s"].clone();
    s_drawer.kind = runner_core::companion::SessionKind::Shell;
    s_drawer.title = "Tab A Drawer".into();
    let mut s_b = data.sessions["s"].clone();
    s_b.title = "Tab B".into();
    data.sessions.insert("d1".into(), s_drawer);
    data.sessions.insert("b".into(), s_b);
    data.tabs[0].shells = vec!["d1".into()];
    data.tabs.push(
        serde_json::from_value(serde_json::json!({
            "id": "tab-b", "project": "p", "name": "Tab B", "pinned": false,
            "panes": {"session": "b"}, "shells": []
        }))
        .unwrap(),
    );
    fake.set_overview(data);

    // Window 1 (large: 1400x900) owns Tab A ("s" + drawer "d1").
    let win1 = add_window(&mut cx, &store, temp.path(), "unequal-w1");
    win1.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual1 = VisualTestContext::from_window(win1.into(), &cx);
    visual1.simulate_resize(size(px(1400.), px(900.)));
    visual1.refresh().unwrap();
    visual1.run_until_parked();

    // Window 2 (small: 720x500) opens duplicate Tab A -> passive on BOTH "s" and drawer "d1".
    let win2 = add_window(&mut cx, &store, temp.path(), "unequal-w2");
    win2.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual2 = VisualTestContext::from_window(win2.into(), &cx);
    visual2.simulate_resize(size(px(720.), px(500.)));
    visual2.refresh().unwrap();
    visual2.run_until_parked();

    win2.read_with(&visual2, |root, _| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(ws.secondaries.contains("s"));
        assert!(
            ws.secondaries.contains("d1"),
            "drawer shell must be tracked in secondary set along with tab panes"
        );
        assert!(ws.terminals["s"].transport.is_passive());
    })
    .unwrap();

    // 1. W2 navigates away from duplicate Tab A to Tab B while W1 still owns Tab A:
    //    retained transport for "s" in W2 MUST STAY PASSIVE and send ZERO resize pushes for "s"!
    fake.sizes.lock().unwrap().clear();
    win2.update(&mut visual2, |root, _, cx| {
        root.select_remote_item(workspace::Item::Tab("tab-b".into()), cx);
    })
    .unwrap();
    visual2.refresh().unwrap();
    visual2.run_until_parked();

    let addr_s = runner_core::remote::terminal_address("host", "s");
    assert!(
        !fake
            .sizes
            .lock()
            .unwrap()
            .iter()
            .any(|(addr, _, _)| addr == &addr_s),
        "W2 navigating away from duplicate Tab A to Tab B must never promote or resize A"
    );
    win2.read_with(&visual2, |root, _| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(
            ws.terminals["s"].transport.is_passive(),
            "retained hidden Tab A transport in W2 must remain passive"
        );
    })
    .unwrap();

    // 2. Delayed take_back after demotion: calling terminal_take_back on a passive RemoteTransport
    //    must NOT clear passive state and must send ZERO remote_take_control RPC!
    fake.takes.lock().unwrap().clear();
    let (client, _life, transport) = transport::RemoteTransport::client_with_handle(
        fake.client(),
        RemoteTerminal {
            computer: "host".into(),
            session: "s".into(),
            cols: 90,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
            take_control: false,
            passive: false,
        },
        "Remote".into(),
        Arc::new(AtomicBool::new(true)),
    );
    let epoch_before = transport.control_epoch();
    transport.set_passive(true);
    assert!(transport.control_epoch() > epoch_before);
    client.terminal_take_back(&addr_s, 72, 22, 0, 0).unwrap();
    assert!(
        transport.is_passive(),
        "stale terminal_take_back on demoted transport must not clear passive"
    );
    assert!(
        fake.takes.lock().unwrap().is_empty(),
        "stale terminal_take_back after demotion must send zero remote_take_control RPCs"
    );
}

#[test]
fn remote_pending_attachments_honor_deferred_take_and_block_demoted_first_take_1563() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    *fake.controller.lock().unwrap() = TerminalController::HostDesktop;
    fake.set_overview(overview());

    // Part A: Pending secondary Observe attachment receives explicit Take control BEFORE it completes.
    //         Completing the pending attach must honor the deferred Take against the host owner!
    let win1 = add_window(&mut cx, &store, temp.path(), "pending-w1");
    win1.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual1 = VisualTestContext::from_window(win1.into(), &cx);
    visual1.simulate_resize(size(px(1400.), px(900.)));
    visual1.refresh().unwrap();
    visual1.run_until_parked();

    let win2 = add_window(&mut cx, &store, temp.path(), "pending-w2");
    win2.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual2 = VisualTestContext::from_window(win2.into(), &cx);
    visual2.simulate_resize(size(px(900.), px(620.)));
    visual2.refresh().unwrap();
    visual2.run_until_parked();
    // Explicitly re-queue W2's passive attach so "s" sits in remote.pending while W2 is secondary,
    // WITHOUT calling run_until_parked yet!
    win2.update(&mut visual2, |root, window, cx| {
        root.sync_subject_ownership(window, cx);
        let ws = root.remote_client.workspace.as_mut().unwrap();
        ws.terminals.remove("s");
        ws.pending.remove("s");
        ws.secondaries.insert("s".into());
        root.remote_client.attach_remote_panes(cx);
    })
    .unwrap();
    win2.read_with(&visual2, |root, _| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(
            ws.pending.contains_key("s"),
            "session 's' must be in remote.pending before completion"
        );
        assert!(
            ws.pending["s"].transport.is_passive(),
            "pending secondary attach must start passive"
        );
    })
    .unwrap();

    // User clicks Take control in W2 while "s" is STILL pending (LocalDuplicate button is active).
    fake.takes.lock().unwrap().clear();
    win2.update(&mut visual2, |root, window, cx| {
        root.take_control_active_remote_group(window, cx);
    })
    .unwrap();
    win2.read_with(&visual2, |root, _| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(
            ws.pending_takes.contains_key("s"),
            "explicit Take on a pending session must retain deferred take intent"
        );
    })
    .unwrap();

    // Now let the delayed attach complete -> finish_attach_remote_pane must honor pending_takes
    // by issuing remote_take_control against the host owner!
    visual2.run_until_parked();
    assert!(
        fake.takes
            .lock()
            .unwrap()
            .iter()
            .any(|(computer, session, _, _)| computer == "host" && session == "s"),
        "completing a pending attach after explicit Take must send remote_take_control, got {:?}",
        fake.takes.lock().unwrap()
    );

    // Part B: Pending first-Take transport demoted BEFORE its background wire attach runs:
    //         sync_transport_passiveness must flip the pending transport passive so its wire
    //         attach downgrades to Observe (passive=true, take_control=false) and never steals!
    let before_attaches = fake.attaches.lock().unwrap().len();
    fake.takes.lock().unwrap().clear();
    win1.update(&mut visual1, |root, window, cx| {
        let ws = root.remote_client.workspace.as_mut().unwrap();
        ws.terminals.remove("s");
        ws.pending.remove("s");
        ws.pending_takes.clear();
        ws.secondaries.clear();
        ws.take_sessions.insert("s".into());
        // Queue first-Take attach without running background tasks yet.
        root.remote_client.attach_remote_panes(cx);
        assert!(
            !root.remote_client.workspace().unwrap().pending["s"]
                .transport
                .is_passive(),
            "first-Take pending transport starts active before demotion"
        );
        // Demote W1 to secondary before the background task executes its wire call!
        root.remote_client
            .workspace
            .as_mut()
            .unwrap()
            .secondaries
            .insert("s".into());
        root.remote_client.sync_transport_passiveness(cx);
        assert!(
            root.remote_client.workspace().unwrap().pending["s"]
                .transport
                .is_passive(),
            "sync_transport_passiveness must immediately mark pending first-Take transport passive"
        );
        let _ = window;
    })
    .unwrap();
    visual1.run_until_parked();

    let demoted_attaches = fake.attaches.lock().unwrap()[before_attaches..].to_vec();
    assert!(
        !demoted_attaches.is_empty(),
        "pending attach should finish after demotion"
    );
    assert!(
        demoted_attaches
            .iter()
            .all(|cfg| cfg.session == "s" && cfg.passive && !cfg.take_control),
        "demoted pending first-Take transport must downgrade wire attach to passive Observe, got {demoted_attaches:?}"
    );
    assert!(
        fake.takes.lock().unwrap().is_empty(),
        "demoted pending attach must not trigger any remote_take_control"
    );
    win1.read_with(&visual1, |root, _| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(
            ws.terminals["s"].transport.is_passive(),
            "completed demoted pane must remain passive"
        );
    })
    .unwrap();
}

fn enable_upload_features(fake: &Fake) {
    enable_front_page(fake);
    let mut features = fake.features.lock().unwrap();
    features.push(runner_core::companion::UPLOAD_FEATURE.into());
    features.push(runner_core::companion::TERMINAL_PASTE_UPLOADS_FEATURE.into());
}

#[test]
fn remote_upload_clipboard_precedence_stages_temp_pngs_and_cleans_up_on_every_exit() {
    use crate::surfaces::mission_workspace::attachments::{
        clipboard_items, stage_remote_upload_batch, Incoming,
    };
    use gpui::{ClipboardEntry, ClipboardItem, ExternalPaths, Image, ImageFormat};
    use runner_core::attachments::RemoteUploadError;
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let img_path = temp.path().join("photo.png");
    std::fs::write(&img_path, runner_core::attachments::test_png()).unwrap();
    let png = Arc::new(Image::from_bytes(
        ImageFormat::Png,
        runner_core::attachments::test_png(),
    ));

    // 1. Precedence: native files > bitmap > plain text.
    // Clipboard carrying BOTH a file list AND a preview bitmap AND text chooses the file list once!
    let combined = ClipboardItem {
        entries: vec![
            ClipboardEntry::ExternalPaths(ExternalPaths(smallvec::smallvec![img_path.clone()])),
            ClipboardEntry::Image((*png).clone()),
            ClipboardEntry::String(gpui::ClipboardString::new("photo.png".into())),
        ],
    };
    assert_eq!(
        clipboard_items(Some(&combined), Vec::new),
        vec![Incoming::File(img_path.clone())]
    );

    // Fallback native files win over bitmap too.
    let bitmap_with_fallback = ClipboardItem {
        entries: vec![
            ClipboardEntry::Image((*png).clone()),
            ClipboardEntry::String(gpui::ClipboardString::new("ignored".into())),
        ],
    };
    assert_eq!(
        clipboard_items(Some(&bitmap_with_fallback), || vec![img_path
            .to_string_lossy()
            .into_owned()]),
        vec![Incoming::File(img_path.clone())]
    );

    // Bitmap wins over plain text when no files exist.
    assert!(matches!(
        clipboard_items(Some(&bitmap_with_fallback), Vec::new).as_slice(),
        [Incoming::Pixels(_)]
    ));

    // Plain text yields empty Incoming list so normal text paste runs unchanged.
    let plain_text = ClipboardItem::new_string("/tmp/not-probed.png".into());
    assert!(clipboard_items(Some(&plain_text), Vec::new).is_empty());

    // 2. Temp PNG staging & cleanup on preflight failure (1 valid bitmap + 1 invalid bitmap ->
    // first temp PNG is deleted on error!).
    let bad_png = Arc::new(Image::from_bytes(
        ImageFormat::Png,
        b"\x89PNG\r\n\x1a\ncorrupt".to_vec(),
    ));
    let staged_ok = stage_remote_upload_batch(vec![Incoming::Pixels(png.clone())]).unwrap();
    let staged_temp_path = staged_ok.sources[0].path.clone();
    assert_eq!(staged_ok.sources[0].name, "Screenshot-1.png");
    assert!(staged_temp_path.exists());
    drop(staged_ok);
    assert!(
        !staged_temp_path.exists(),
        "dropping StagedRemoteBatch must remove temporary PNG immediately"
    );
    assert!(matches!(
        stage_remote_upload_batch(vec![
            Incoming::Pixels(png.clone()),
            Incoming::Pixels(bad_png)
        ]),
        Err(RemoteUploadError::InvalidImage { .. })
    ));

    // 3. End-to-end GPUI remote terminal paste: temp PNG exists during RPC and is deleted after
    // BOTH success AND RPC failure; plain text paste keeps working unchanged!
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_upload_features(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "remote-upload-precedence");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.refresh().unwrap();
    visual.run_until_parked();
    wait_until(&mut visual, "remote pane attached and capable", |visual| {
        visual.refresh().unwrap();
        visual.run_until_parked();
        window
            .read_with(visual, |root, cx| {
                root.remote_client.remote_terminal_interactive("s", cx)
                    && root.remote_client.workspace().is_some_and(|w| {
                        w.front_page.supports(&[
                            runner_core::companion::UPLOAD_FEATURE,
                            runner_core::companion::TERMINAL_PASTE_UPLOADS_FEATURE,
                        ])
                    })
            })
            .unwrap()
    });
    assert!(
        visual.debug_bounds("TERMINAL_FILE_DROP s").is_some(),
        "capable interactive remote pane must mount file_drop_target"
    );

    // Focus terminal and paste plain text first -> unchanged plain text paste!
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem::new_string("hello plain".into()));
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(fake.upload_calls.lock().unwrap().is_empty());
    assert!(
        fake.input
            .lock()
            .unwrap()
            .iter()
            .any(|(_, bytes)| String::from_utf8_lossy(bytes).contains("hello plain")),
        "plain text paste must continue sending text bytes directly"
    );

    // Paste clipboard screenshot -> RPC succeeds, temp PNG existed during RPC & removed after!
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image((*png).clone())],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    wait_until(&mut visual, "screenshot upload RPC completes", |visual| {
        visual.executor().advance_clock(Duration::from_millis(5));
        visual.run_until_parked();
        fake.upload_calls.lock().unwrap().len() == 1
            && window
                .read_with(visual, |root, cx| {
                    root.app_store
                        .read(cx)
                        .remote_clients
                        .read(cx)
                        .upload_guards
                        .is_active("host", "s")
                        .is_none()
                })
                .unwrap()
    });
    let (computer, session, files) = fake.upload_calls.lock().unwrap()[0].clone();
    assert_eq!((computer.as_str(), session.as_str()), ("host", "s"));
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "Screenshot-1.png");
    assert!(files[0].2, "temp PNG must exist while daemon reads it");
    assert!(
        !files[0].1.exists(),
        "temp PNG must be deleted after successful RPC"
    );

    // Paste screenshot again with injected RPC failure -> temp PNG cleaned up AND error toast shown!
    fake.upload_results
        .lock()
        .unwrap()
        .push_back(Err(ClientError::upload(
            RemoteUploadError::PasteUnconfirmed,
        )));
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image((*png).clone())],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "failed upload RPC cleans up and shows PasteUnconfirmed toast",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(5));
            visual.run_until_parked();
            fake.upload_calls.lock().unwrap().len() == 2
                && window
                    .read_with(visual, |root, cx| {
                        root.toasts.active().is_some_and(|t| {
                            t.tone == ToastTone::Error
                                && t.message
                                    == "Paste unconfirmed. Check the terminal before trying again."
                        }) && root
                            .app_store
                            .read(cx)
                            .remote_clients
                            .read(cx)
                            .upload_guards
                            .is_active("host", "s")
                            .is_none()
                    })
                    .unwrap()
        },
    );
    let failed_temp = fake.upload_calls.lock().unwrap()[1].2[0].1.clone();
    assert!(
        !failed_temp.exists(),
        "temp PNG must be deleted after failed RPC"
    );
}

#[test]
fn remote_upload_older_host_hides_drop_target_keeps_text_paste_and_shows_localized_update_toast() {
    use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    // Older host: standard front-page features WITHOUT `upload` or `terminalPasteUploads`.
    enable_front_page(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "remote-upload-older-host");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.refresh().unwrap();
    visual.run_until_parked();
    wait_until(
        &mut visual,
        "older host pane attached and features discovered",
        |visual| {
            visual.refresh().unwrap();
            visual.run_until_parked();
            window
                .read_with(visual, |root, cx| {
                    root.remote_client.remote_terminal_interactive("s", cx)
                        && root
                            .remote_client
                            .workspace()
                            .is_some_and(|w| w.front_page.features_discovered())
                })
                .unwrap()
        },
    );

    // Drop target MUST be hidden on older host.
    assert!(
        visual.debug_bounds("TERMINAL_FILE_DROP s").is_none(),
        "older host without upload capability must not mount file_drop_target"
    );

    // Plain text paste still works!
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem::new_string("older host text".into()));
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(fake
        .input
        .lock()
        .unwrap()
        .iter()
        .any(|(_, b)| String::from_utf8_lossy(b).contains("older host text")));
    fake.input.lock().unwrap().clear();

    // Pasting screenshot on older host shows localized update toast (EN + zh-hans), sends ZERO
    // upload RPCs, and NEVER falls back to pasting local paths!
    let png = Image::from_bytes(ImageFormat::Png, runner_core::attachments::test_png());
    for (locale, expected) in [
        (
            Locale::English,
            "Update Runner on the remote computer to paste images or files.",
        ),
        (
            Locale::SimplifiedChinese,
            "请更新远程电脑上的 Runner 以粘贴图片或文件。",
        ),
    ] {
        with_locale(locale, || {
            window
                .update(&mut visual, |root, window, cx| {
                    root.remote_client
                        .focus_terminal_and_clear_dropped("s", window, cx);
                    cx.write_to_clipboard(ClipboardItem {
                        entries: vec![ClipboardEntry::Image(png.clone())],
                    });
                    window.dispatch_action(Box::new(Paste), cx);
                })
                .unwrap();
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| {
                    let toast = root.toasts.active().expect("update toast must show");
                    assert_eq!(toast.tone, ToastTone::Error);
                    assert_eq!(toast.message, expected);
                })
                .unwrap();
        });
    }
    assert!(fake.upload_calls.lock().unwrap().is_empty());
    assert!(
        fake.input.lock().unwrap().is_empty(),
        "older host must never fall back to pasting local paths"
    );
}

#[test]
fn remote_upload_300ms_progress_threshold_input_blocking_and_sibling_pane_responsiveness() {
    use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_upload_features(&fake);

    // 2-pane split tab ("s" and sibling "s2").
    let mut ov = fake.overview.lock().unwrap().clone();
    let mut s2 = ov.sessions["s"].clone();
    s2.title = "Sibling".into();
    ov.sessions.insert("s2".into(), s2);
    ov.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "column",
        "sizes": [0.5, 0.5],
        "a": { "session": "s" },
        "b": { "session": "s2" }
    }))
    .unwrap();
    let window = add_window(&mut cx, &store, temp.path(), "remote-upload-blocking");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    fake.set_overview(ov);
    wait_until(&mut visual, "both split panes interactive", |visual| {
        visual.refresh().unwrap();
        visual.run_until_parked();
        window
            .read_with(visual, |root, cx| {
                root.remote_client.remote_terminal_interactive("s", cx)
                    && root.remote_client.remote_terminal_interactive("s2", cx)
            })
            .unwrap()
    });

    // 1. Fast upload (< 300 ms) must NEVER show progress toast!
    let png = Image::from_bytes(ImageFormat::Png, runner_core::attachments::test_png());
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(png.clone())],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "fast upload completes before 300ms",
        |visual| {
            visual.run_until_parked();
            fake.upload_calls.lock().unwrap().len() == 1
                && window
                    .read_with(visual, |root, cx| {
                        root.app_store
                            .read(cx)
                            .remote_clients
                            .read(cx)
                            .upload_guards
                            .is_active("host", "s")
                            .is_none()
                    })
                    .unwrap()
        },
    );
    visual.executor().advance_clock(Duration::from_millis(350));
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.toasts.active().is_none(),
                "fast upload (<300ms) must not show progress toast"
            );
        })
        .unwrap();

    // 2. Slow upload: arm gate so upload stays active across 300 ms threshold!
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    fake.upload_gates
        .lock()
        .unwrap()
        .push_back((entered_tx, release_rx));
    fake.input.lock().unwrap().clear();

    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(png.clone())],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    wait_until(&mut visual, "slow upload enters gated RPC", |visual| {
        visual.run_until_parked();
        entered_rx.try_recv().is_ok()
    });

    // At 299 ms: NO progress toast yet.
    visual.executor().advance_clock(Duration::from_millis(299));
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.toasts.active().is_none(), "no progress toast at 299ms");
        })
        .unwrap();

    // At 300 ms: ToastTone::Info progress toast appears!
    visual.executor().advance_clock(Duration::from_millis(1));
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            let toast = root
                .toasts
                .active()
                .expect("progress toast must appear at 300ms");
            assert_eq!(toast.tone, ToastTone::Info);
            assert_eq!(toast.message, "Uploading image…");
        })
        .unwrap();

    // During upload, attempt Enter, raw key, IME commit, plain text paste, and a second upload in
    // pane "s": ZERO bytes reach daemon, ONE coalesced wait notice is shown!
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
        })
        .unwrap();
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    let first_wait_toast_id = window
        .read_with(&visual, |root, _| {
            let toast = root.toasts.active().expect("wait notice must appear");
            assert_eq!(toast.tone, ToastTone::Info);
            assert_eq!(toast.message, "Wait for the upload to finish.");
            toast.id
        })
        .unwrap();

    // Try printable IME commit, plain text paste, and a second upload on the same terminal:
    window
        .update(&mut visual, |root, window, cx| {
            let input = root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal_input
                .clone();
            input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "typed-ime", window, cx);
            });
            cx.write_to_clipboard(ClipboardItem::new_string("blocked paste".into()));
            window.dispatch_action(Box::new(Paste), cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(png.clone())],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        fake.upload_calls.lock().unwrap().len(),
        2,
        "second upload in same terminal must be rejected without starting RPC"
    );
    assert!(
        fake.input
            .lock()
            .unwrap()
            .iter()
            .all(|(addr, _)| addr != "remote:host:s"),
        "zero blocked keys/IME/pastes may reach target session during upload"
    );
    window
        .read_with(&visual, |root, _| {
            assert_eq!(
                root.toasts.active().map(|t| t.id),
                Some(first_wait_toast_id),
                "wait notice must coalesce to one toast per batch"
            );
        })
        .unwrap();

    // Sibling pane "s2" MUST remain completely responsive while "s" is uploading!
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s2", window, cx);
            let input = root.remote_client.workspace().unwrap().terminals["s2"]
                .attachment
                .terminal_input
                .clone();
            input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "sibling-ok", window, cx);
            });
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        fake.input
            .lock()
            .unwrap()
            .iter()
            .any(|(addr, bytes)| addr == "remote:host:s2" && bytes == b"sibling-ok"),
        "sibling pane must stay responsive while another pane uploads"
    );

    // Release slow upload -> toasts dismissed, guard cleared, NO blocked input replayed, and
    // normal typing into "s" works immediately afterward!
    release_tx.send(()).unwrap();
    wait_until(
        &mut visual,
        "slow upload settles and clears toast",
        |visual| {
            visual.run_until_parked();
            window
                .read_with(visual, |root, cx| {
                    root.toasts.active().is_none()
                        && root
                            .app_store
                            .read(cx)
                            .remote_clients
                            .read(cx)
                            .upload_guards
                            .is_active("host", "s")
                            .is_none()
                })
                .unwrap()
        },
    );
    assert!(
        fake.input
            .lock()
            .unwrap()
            .iter()
            .all(|(addr, _)| addr != "remote:host:s"),
        "blocked input must never be replayed after upload finishes"
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            let input = root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal_input
                .clone();
            input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "after-ok", window, cx);
            });
        })
        .unwrap();
    visual.run_until_parked();
    assert!(fake
        .input
        .lock()
        .unwrap()
        .iter()
        .any(|(addr, bytes)| addr == "remote:host:s" && bytes == b"after-ok"));
}

#[test]
fn remote_upload_stale_completion_after_reattachment_leaves_new_batch_alone() {
    use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
    use runner_core::attachments::RemoteUploadError;
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_upload_features(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "remote-upload-stale-reattach");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    wait_until(&mut visual, "initial remote pane attached", |visual| {
        visual.refresh().unwrap();
        visual.run_until_parked();
        window
            .read_with(visual, |root, cx| {
                root.remote_client.remote_terminal_interactive("s", cx)
            })
            .unwrap()
    });

    // Start batch 1 on attachment 1 (held behind gate 1, configured to fail late).
    let (e1_tx, e1_rx) = mpsc::channel();
    let (r1_tx, r1_rx) = mpsc::channel();
    fake.upload_gates.lock().unwrap().push_back((e1_tx, r1_rx));
    fake.upload_results
        .lock()
        .unwrap()
        .push_back(Err(ClientError::upload(RemoteUploadError::Disconnected)));

    let png = Image::from_bytes(ImageFormat::Png, runner_core::attachments::test_png());
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(png.clone())],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    wait_until(&mut visual, "batch 1 enters RPC", |visual| {
        visual.run_until_parked();
        e1_rx.try_recv().is_ok()
    });
    let batch_1_id = window
        .read_with(&visual, |root, cx| {
            root.app_store
                .read(cx)
                .remote_clients
                .read(cx)
                .upload_guards
                .is_active("host", "s")
                .expect("batch 1 guard must be active")
        })
        .unwrap();

    // Simulate reattachment (`terminal_epoch` bump -> old RemotePane drops & releases batch 1's
    // guard, new attachment attaches cleanly).
    let old_terminal = window
        .read_with(&visual, |root, _| {
            Arc::clone(
                &root.remote_client.workspace().unwrap().terminals["s"]
                    .attachment
                    .terminal,
            )
        })
        .unwrap();
    clients.update(&mut visual, |state, cx| {
        state.terminal_epoch = state.terminal_epoch.wrapping_add(1);
        cx.notify();
    });
    wait_until(&mut visual, "new attachment reattaches", |visual| {
        visual.refresh().unwrap();
        visual.run_until_parked();
        window
            .read_with(visual, |root, cx| {
                root.remote_client.remote_terminal_interactive("s", cx)
                    && root.remote_client.workspace().is_some_and(|w| {
                        w.terminals
                            .get("s")
                            .is_some_and(|p| !Arc::ptr_eq(&p.attachment.terminal, &old_terminal))
                    })
            })
            .unwrap()
    });

    // Start batch 2 on the new attachment (held behind gate 2) and advance 300 ms so batch 2's
    // progress toast is visible!
    let (e2_tx, e2_rx) = mpsc::channel();
    let (r2_tx, r2_rx) = mpsc::channel();
    fake.upload_gates.lock().unwrap().push_back((e2_tx, r2_rx));
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(png.clone())],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    wait_until(&mut visual, "batch 2 enters RPC", |visual| {
        visual.run_until_parked();
        e2_rx.try_recv().is_ok()
    });
    let batch_2_id = window
        .read_with(&visual, |root, cx| {
            root.app_store
                .read(cx)
                .remote_clients
                .read(cx)
                .upload_guards
                .is_active("host", "s")
                .expect("batch 2 guard must be active")
        })
        .unwrap();
    visual.executor().advance_clock(Duration::from_millis(300));
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert_eq!(
                root.toasts.active().map(|t| (t.tone, t.message.as_str())),
                Some((ToastTone::Info, "Uploading image…"))
            );
        })
        .unwrap();

    // Now release STALE batch 1 (which fails with Disconnected): wait until batch 1's UI
    // completion callback has actually executed, then verify batch 2's guard and progress
    // toast stayed completely intact!
    r1_tx.send(()).unwrap();
    wait_until(
        &mut visual,
        "stale batch 1 completion callback ran",
        |visual| {
            visual.run_until_parked();
            window
                .read_with(visual, |root, cx| {
                    root.app_store
                        .read(cx)
                        .remote_clients
                        .read(cx)
                        .upload_guards
                        .is_completed(batch_1_id)
                })
                .unwrap()
        },
    );
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(
                root.app_store
                    .read(cx)
                    .remote_clients
                    .read(cx)
                    .upload_guards
                    .is_active("host", "s"),
                Some(batch_2_id),
                "stale completion from previous attachment must leave new batch guard alone"
            );
            assert_eq!(
                root.toasts.active().map(|t| (t.tone, t.message.as_str())),
                Some((ToastTone::Info, "Uploading image…")),
                "stale completion must not dismiss or clobber new batch progress toast"
            );
        })
        .unwrap();

    // Release batch 2 -> finishes cleanly and clears guard & toast.
    r2_tx.send(()).unwrap();
    wait_until(&mut visual, "batch 2 finishes cleanly", |visual| {
        visual.run_until_parked();
        window
            .read_with(visual, |root, cx| {
                root.toasts.active().is_none()
                    && root
                        .app_store
                        .read(cx)
                        .remote_clients
                        .read(cx)
                        .upload_guards
                        .is_active("host", "s")
                        .is_none()
            })
            .unwrap()
    });
}

#[test]
fn remote_upload_error_messages_localize_in_english_and_simplified_chinese() {
    use crate::surfaces::app_shell::notices::remote_upload_error_message;
    use runner_core::attachments::RemoteUploadError;

    let errors = [
        RemoteUploadError::TooManyFiles { max: 8 },
        RemoteUploadError::FileTooLarge {
            name: "big.bin".into(),
            max_bytes: 10 * 1024 * 1024,
        },
        RemoteUploadError::BatchTooLarge {
            max_bytes: 32 * 1024 * 1024,
        },
        RemoteUploadError::NotRegularFile {
            name: "folder".into(),
        },
        RemoteUploadError::InvalidImage {
            name: "bad.png".into(),
        },
        RemoteUploadError::ImageDimensions {
            name: "huge.png".into(),
        },
        RemoteUploadError::UnreadableFile {
            name: "secret.txt".into(),
        },
        RemoteUploadError::HostUpdateRequired,
        RemoteUploadError::HostBusy,
        RemoteUploadError::ControlLost,
        RemoteUploadError::TerminalNotRunning,
        RemoteUploadError::TerminalNotAttached,
        RemoteUploadError::Disconnected,
        RemoteUploadError::TimedOut,
        RemoteUploadError::Cancelled,
        RemoteUploadError::PasteUnconfirmed,
        RemoteUploadError::UploadInProgress,
        RemoteUploadError::Failed {
            detail: "boom".into(),
        },
    ];
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for error in &errors {
                let resolved = remote_upload_error_message(error).resolve();
                assert!(
                    !resolved.starts_with("client.upload_"),
                    "missing translation key for {error:?} in {locale:?}: {resolved}"
                );
                assert!(!resolved.is_empty());
            }
            if locale == Locale::English {
                assert_eq!(
                    remote_upload_error_message(&RemoteUploadError::PasteUnconfirmed).resolve(),
                    "Paste unconfirmed. Check the terminal before trying again."
                );
                assert_eq!(
                    remote_upload_error_message(&RemoteUploadError::UploadInProgress).resolve(),
                    "Wait for the upload to finish."
                );
            }
        });
    }
}

#[test]
fn remote_upload_preflight_invalidated_by_transient_control_loss_or_disconnect() {
    use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_upload_features(&fake);
    let window = add_window(&mut cx, &store, temp.path(), "remote-upload-preflight-loss");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    wait_until(&mut visual, "remote pane interactive", |visual| {
        visual.refresh().unwrap();
        visual.run_until_parked();
        window
            .read_with(visual, |root, cx| {
                root.remote_client.remote_terminal_interactive("s", cx)
            })
            .unwrap()
    });

    let guards = clients.read_with(&visual, |state, _| state.upload_guards.clone());
    let png = Image::from_bytes(ImageFormat::Png, runner_core::attachments::test_png());

    // 1. Pause preflight, transiently take control back AND reclaim it on the same pane
    //    without changing attachment_generation -> old gesture MUST abort with ZERO RPC calls
    //    and show localized ControlLost feedback on the still-current pane!
    let (e1_tx, e1_rx) = mpsc::channel();
    let (r1_tx, r1_rx) = mpsc::channel();
    guards.push_preflight_gate(e1_tx, r1_rx);
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(png.clone())],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    wait_until(&mut visual, "preflight 1 paused", |visual| {
        visual.run_until_parked();
        e1_rx.try_recv().is_ok()
    });
    let batch_1_id = guards
        .is_active("host", "s")
        .expect("preflight 1 guard must be active");
    let (cols, rows) = window
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().terminals["s"]
                .attachment
                .terminal
                .size()
        })
        .unwrap();
    // Transiently lose control to Host desktop and immediately reclaim control on the same pane!
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Browser {
                channel: 0,
                name: "Host desktop".into(),
            },
        }))
        .unwrap();
    wait_until(&mut visual, "mirror observes control loss", |visual| {
        visual.run_until_parked();
        window
            .read_with(visual, |root, _| {
                !root.remote_client.workspace().unwrap().terminals["s"]
                    .attachment
                    .terminal
                    .control()
                    .desktop()
            })
            .unwrap()
    });
    fake.frame_senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resized {
            seq: fake.next_seq(),
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        }))
        .unwrap();
    wait_until(&mut visual, "mirror observes reclaimed control", |visual| {
        visual.run_until_parked();
        window
            .read_with(visual, |root, _| {
                root.remote_client.workspace().unwrap().terminals["s"]
                    .attachment
                    .terminal
                    .control()
                    .desktop()
            })
            .unwrap()
    });
    r1_tx.send(()).unwrap();
    wait_until(&mut visual, "preflight 1 settles invalidated", |visual| {
        visual.run_until_parked();
        guards.is_completed(batch_1_id)
    });
    assert!(
        fake.upload_calls.lock().unwrap().is_empty(),
        "invalidated preflight must start zero reservations"
    );
    assert!(guards.is_active("host", "s").is_none());
    window
        .read_with(&visual, |root, _| {
            let toast = root
                .toasts
                .active()
                .expect("still-current pane must show localized control-loss feedback");
            assert_eq!(toast.tone, ToastTone::Error);
            assert_eq!(
                toast.message,
                "Lost terminal control before the paste finished."
            );
        })
        .unwrap();

    // 2. Pause preflight, transiently disconnect AND recover the same pane -> old gesture MUST
    //    abort with ZERO RPC calls and show localized Disconnected feedback!
    let (e2_tx, e2_rx) = mpsc::channel();
    let (r2_tx, r2_rx) = mpsc::channel();
    guards.push_preflight_gate(e2_tx, r2_rx);
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(png.clone())],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    wait_until(&mut visual, "preflight 2 paused", |visual| {
        visual.run_until_parked();
        e2_rx.try_recv().is_ok()
    });
    let batch_2_id = guards
        .is_active("host", "s")
        .expect("preflight 2 guard must be active");
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"reconnecting","error":""}),
    );
    wait_until(
        &mut visual,
        "pane observes transient disconnect",
        |visual| {
            visual.run_until_parked();
            window
                .read_with(visual, |root, _| {
                    root.remote_client.workspace().unwrap().connection == Connection::Reconnecting
                })
                .unwrap()
        },
    );
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected","error":""}),
    );
    wait_until(&mut visual, "pane recovers connection", |visual| {
        visual.run_until_parked();
        window
            .read_with(visual, |root, _| {
                root.remote_client.workspace().unwrap().connection == Connection::Connected
            })
            .unwrap()
    });
    r2_tx.send(()).unwrap();
    wait_until(&mut visual, "preflight 2 settles invalidated", |visual| {
        visual.run_until_parked();
        guards.is_completed(batch_2_id)
    });
    assert!(
        fake.upload_calls.lock().unwrap().is_empty(),
        "disconnect-invalidated preflight must start zero reservations"
    );
    assert!(guards.is_active("host", "s").is_none());
    window
        .read_with(&visual, |root, _| {
            let toast = root
                .toasts
                .active()
                .expect("still-current pane must show localized disconnect feedback");
            assert_eq!(toast.tone, ToastTone::Error);
            assert_eq!(toast.message, "Lost connection before the paste completed.");
        })
        .unwrap();

    // 3. A fresh gesture afterward succeeds cleanly.
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s", window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(png)],
            });
            window.dispatch_action(Box::new(Paste), cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "fresh paste succeeds after recovery",
        |visual| {
            visual.run_until_parked();
            fake.upload_calls.lock().unwrap().len() == 1 && guards.is_active("host", "s").is_none()
        },
    );
}

#[test]
fn remote_upload_two_window_owner_departure_keeps_guard_through_rpc_settlement() {
    use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
    use std::sync::mpsc;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_upload_features(&fake);

    // W1 opens remote Tab A ("s") as primary owner; W2 opens the same remote tab as secondary.
    let win1 = add_window(&mut cx, &store, temp.path(), "upload-dep-w1");
    win1.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual1 = VisualTestContext::from_window(win1.into(), &cx);
    visual1.refresh().unwrap();
    visual1.run_until_parked();

    let win2 = add_window(&mut cx, &store, temp.path(), "upload-dep-w2");
    win2.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual2 = VisualTestContext::from_window(win2.into(), &cx);
    visual2.refresh().unwrap();
    visual2.run_until_parked();

    let guards = store.read_with(&cx, |s, cx| s.remote_clients.read(cx).upload_guards.clone());
    let png = Image::from_bytes(ImageFormat::Png, runner_core::attachments::test_png());

    // Passive W2 suppresses image paste completely (zero upload calls, zero guard reservation).
    win2.read_with(&visual2, |root, cx| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(ws.terminals["s"].transport.is_passive());
        assert!(!root.remote_client.remote_terminal_interactive("s", cx));
    })
    .unwrap();
    win2.update(&mut visual2, |root, window, cx| {
        root.remote_client
            .focus_terminal_and_clear_dropped("s", window, cx);
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(png.clone())],
        });
        window.dispatch_action(Box::new(Paste), cx);
    })
    .unwrap();
    visual2.run_until_parked();
    assert!(
        fake.upload_calls.lock().unwrap().is_empty(),
        "passive secondary window must suppress remote image paste"
    );
    assert!(guards.is_active("host", "s").is_none());

    // Gate W1's upload RPC so it remains in flight across W1's departure.
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    fake.upload_gates
        .lock()
        .unwrap()
        .push_back((entered_tx, release_rx));

    win1.update(&mut visual1, |root, window, cx| {
        root.remote_client
            .focus_terminal_and_clear_dropped("s", window, cx);
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(png.clone())],
        });
        window.dispatch_action(Box::new(Paste), cx);
    })
    .unwrap();
    wait_until(&mut visual1, "W1 upload RPC enters gate", |visual| {
        visual.run_until_parked();
        entered_rx.try_recv().is_ok()
    });
    let batch_id = guards
        .is_active("host", "s")
        .expect("W1 upload guard must be active while RPC is gated");

    // Return W1 to This Computer (updating WindowRegistry & dropping W1's RemotePane) while W1's
    // RPC is still running; W2 is promoted to primary owner of the shared stream.
    win1.update(&mut visual1, |root, window, cx| {
        root.return_to_this_computer(window, cx);
    })
    .unwrap();
    visual1.run_until_parked();
    visual2.refresh().unwrap();
    visual2.run_until_parked();
    wait_until(&mut visual2, "W2 promoted to primary owner", |visual| {
        visual.refresh().unwrap();
        visual.run_until_parked();
        win2.read_with(visual, |root, cx| {
            let ws = root.remote_client.workspace().unwrap();
            !ws.terminals["s"].transport.is_passive()
                && root.remote_client.remote_terminal_interactive("s", cx)
        })
        .unwrap()
    });

    // Shared guard must still be held while W1's RPC has not settled: W2 must block Enter and
    // reject a second upload!
    assert_eq!(
        guards.is_active("host", "s"),
        Some(batch_id),
        "dropping W1's RemotePane must not release the shared guard while W1's RPC is in flight"
    );
    fake.input.lock().unwrap().clear();
    win2.update(&mut visual2, |root, window, cx| {
        root.remote_client
            .focus_terminal_and_clear_dropped("s", window, cx);
    })
    .unwrap();
    visual2.simulate_keystrokes("enter");
    visual2.run_until_parked();
    assert!(
        fake.input.lock().unwrap().is_empty(),
        "promoted W2 must block early Enter while W1's RPC is still in flight"
    );
    win2.read_with(&visual2, |root, _| {
        assert_eq!(
            root.toasts.active().map(|t| t.message.as_str()),
            Some("Wait for the upload to finish.")
        );
    })
    .unwrap();

    // A second upload attempt in W2 is also rejected while W1's RPC is in flight.
    win2.update(&mut visual2, |_root, window, cx| {
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(png)],
        });
        window.dispatch_action(Box::new(Paste), cx);
    })
    .unwrap();
    visual2.run_until_parked();
    assert_eq!(
        fake.upload_calls.lock().unwrap().len(),
        1,
        "promoted W2 must not start a second upload while W1's RPC is still in flight"
    );

    // Release W1's RPC -> shared guard clears, and W2 immediately accepts fresh input!
    release_tx.send(()).unwrap();
    wait_until(
        &mut visual2,
        "W1 upload settles and frees guard",
        |visual| {
            visual.run_until_parked();
            guards.is_completed(batch_id) && guards.is_active("host", "s").is_none()
        },
    );

    visual2.simulate_keystrokes("enter");
    visual2.run_until_parked();
    assert!(
        !fake.input.lock().unwrap().is_empty(),
        "promoted W2 must accept fresh Enter once W1's RPC settles"
    );
}

#[test]
fn remote_upload_two_window_passive_observer_return_preserves_owner_preflight_and_blocks_local_take_control(
) {
    use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
    use std::sync::mpsc;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_upload_features(&fake);

    // Two remote tabs: Tab A ("s") and Tab B ("b").
    let mut data = overview();
    let mut s_b = data.sessions["s"].clone();
    s_b.title = "Tab B".into();
    data.sessions.insert("b".into(), s_b);
    data.tabs.push(
        serde_json::from_value(serde_json::json!({
            "id": "tab-b", "project": "p", "name": "Tab B", "pinned": false,
            "panes": {"session": "b"}, "shells": []
        }))
        .unwrap(),
    );
    fake.set_overview(data);

    // 1. W1 opens Tab A ("s", primary, was_secondary = false), then navigates to Tab B ("b"),
    //    leaving "s" retained in W1 with was_secondary = false.
    let win1 = add_window(&mut cx, &store, temp.path(), "upload-obs-w1");
    win1.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual1 = VisualTestContext::from_window(win1.into(), &cx);
    visual1.refresh().unwrap();
    visual1.run_until_parked();

    win1.update(&mut visual1, |root, _, cx| {
        root.select_remote_item(workspace::Item::Tab("tab-b".into()), cx);
    })
    .unwrap();
    visual1.refresh().unwrap();
    visual1.run_until_parked();

    // 2. W2 opens Tab A ("s") and becomes primary owner of "s".
    let win2 = add_window(&mut cx, &store, temp.path(), "upload-obs-w2");
    win2.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual2 = VisualTestContext::from_window(win2.into(), &cx);
    visual2.refresh().unwrap();
    visual2.run_until_parked();
    win2.read_with(&visual2, |root, cx| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(!ws.terminals["s"].transport.is_passive());
        assert!(root.remote_client.remote_terminal_interactive("s", cx));
    })
    .unwrap();

    let guards = store.read_with(&cx, |s, cx| s.remote_clients.read(cx).upload_guards.clone());
    let png = Image::from_bytes(ImageFormat::Png, runner_core::attachments::test_png());

    // Gate W2's preflight, then bring W1 back to Tab A as a passive read-only observer
    // (`was_secondary: false -> is_secondary: true`). W2's preflight MUST NOT be invalidated!
    let (pre1_in_tx, pre1_in_rx) = mpsc::channel();
    let (pre1_rel_tx, pre1_rel_rx) = mpsc::channel();
    guards.push_preflight_gate(pre1_in_tx, pre1_rel_rx);

    win2.update(&mut visual2, |root, window, cx| {
        root.remote_client
            .focus_terminal_and_clear_dropped("s", window, cx);
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(png.clone())],
        });
        window.dispatch_action(Box::new(Paste), cx);
    })
    .unwrap();
    wait_until(&mut visual2, "W2 enters preflight", |visual| {
        visual.run_until_parked();
        pre1_in_rx.try_recv().is_ok()
    });
    let batch1 = guards
        .is_active("host", "s")
        .expect("W2 batch must be active during preflight");

    // W1 returns to Tab A as passive secondary observer.
    win1.update(&mut visual1, |root, _, cx| {
        root.select_remote_item(workspace::Item::Tab("remote-tab".into()), cx);
    })
    .unwrap();
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    visual2.refresh().unwrap();
    visual2.run_until_parked();

    win1.read_with(&visual1, |root, _| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(
            ws.terminals["s"].transport.is_passive(),
            "W1 returning to W2-owned Tab A must be passive"
        );
    })
    .unwrap();
    win2.read_with(&visual2, |root, _| {
        let ws = root.remote_client.workspace().unwrap();
        assert!(
            !ws.terminals["s"].transport.is_passive(),
            "W2 must remain active primary owner"
        );
    })
    .unwrap();

    pre1_rel_tx.send(()).unwrap();
    wait_until(
        &mut visual2,
        "W2 preflight finishes and reaches RPC once",
        |visual| {
            visual.run_until_parked();
            guards.is_completed(batch1)
                && guards.is_active("host", "s").is_none()
                && fake.upload_calls.lock().unwrap().len() == 1
        },
    );

    // 3. Approved Option A: explicit Take control (button or passive Enter) in W1 while W2 has a
    //    pending paste in preflight OR in flight keeps W2 as owner, shows the existing wait notice
    //    in W1, sends zero local/remote control requests, never queues the handoff, and requires a
    //    fresh click after W2's paste settles.
    fake.upload_calls.lock().unwrap().clear();
    fake.takes.lock().unwrap().clear();
    fake.window_takes.lock().unwrap().clear();
    let (pre2_in_tx, pre2_in_rx) = mpsc::channel();
    let (pre2_rel_tx, pre2_rel_rx) = mpsc::channel();
    guards.push_preflight_gate(pre2_in_tx, pre2_rel_rx);
    let (rpc_in_tx, rpc_in_rx) = mpsc::channel();
    let (rpc_rel_tx, rpc_rel_rx) = mpsc::channel();
    fake.upload_gates
        .lock()
        .unwrap()
        .push_back((rpc_in_tx, rpc_rel_rx));

    win2.update(&mut visual2, |root, window, cx| {
        root.remote_client
            .focus_terminal_and_clear_dropped("s", window, cx);
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(png)],
        });
        window.dispatch_action(Box::new(Paste), cx);
    })
    .unwrap();
    wait_until(&mut visual2, "W2 enters second preflight", |visual| {
        visual.run_until_parked();
        pre2_in_rx.try_recv().is_ok()
    });
    let batch2 = guards
        .is_active("host", "s")
        .expect("W2 batch 2 must be active during preflight");

    // During preflight: W1 clicks ControlBar Take control -> blocked with wait notice, W2 stays owner.
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    let take_w1 = visual1
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("passive W1 must render ControlBar Take control button");
    visual1.simulate_click(take_w1.center(), Default::default());
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    visual2.refresh().unwrap();
    visual2.run_until_parked();

    win1.read_with(&visual1, |root, _| {
        assert!(
            root.remote_client.workspace().unwrap().terminals["s"]
                .transport
                .is_passive(),
            "W1 must remain passive when Take control is blocked during preflight"
        );
        let toast = root
            .toasts
            .active()
            .expect("blocked W1 must show coalesced wait notice");
        assert_eq!(toast.tone, ToastTone::Info);
        assert_eq!(toast.message, "Wait for the upload to finish.");
    })
    .unwrap();
    win2.read_with(&visual2, |root, _| {
        assert!(
            !root.remote_client.workspace().unwrap().terminals["s"]
                .transport
                .is_passive(),
            "W2 must remain active owner when W1's Take control is blocked during preflight"
        );
    })
    .unwrap();
    assert!(fake.window_takes.lock().unwrap().is_empty());
    assert!(fake.takes.lock().unwrap().is_empty());

    // Passive Enter in W1 during preflight is also blocked without taking control.
    win1.update(&mut visual1, |root, window, cx| {
        root.remote_client
            .focus_terminal_and_clear_dropped("s", window, cx);
    })
    .unwrap();
    visual1.simulate_keystrokes("enter");
    visual1.run_until_parked();
    assert!(fake.window_takes.lock().unwrap().is_empty());
    assert!(fake.takes.lock().unwrap().is_empty());

    // Release preflight -> W2 enters in-flight RPC; button AND passive Enter in W1 remain blocked.
    pre2_rel_tx.send(()).unwrap();
    wait_until(&mut visual2, "W2 enters in-flight upload RPC", |visual| {
        visual.run_until_parked();
        rpc_in_rx.try_recv().is_ok()
    });
    let take_w1 = visual1
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("passive W1 must still render ControlBar Take control button");
    visual1.simulate_click(take_w1.center(), Default::default());
    visual1.simulate_keystrokes("enter");
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    visual2.refresh().unwrap();
    visual2.run_until_parked();
    win1.read_with(&visual1, |root, _| {
        assert!(
            root.remote_client.workspace().unwrap().terminals["s"]
                .transport
                .is_passive(),
            "W1 must remain passive when Take control is blocked in flight"
        );
    })
    .unwrap();
    win2.read_with(&visual2, |root, _| {
        assert!(
            !root.remote_client.workspace().unwrap().terminals["s"]
                .transport
                .is_passive(),
            "W2 must remain active owner while upload RPC is in flight"
        );
    })
    .unwrap();
    assert!(fake.window_takes.lock().unwrap().is_empty());
    assert!(fake.takes.lock().unwrap().is_empty());

    // Release W2's RPC -> paste succeeds cleanly, W1's wait toast clears, and W1 stays passive
    // (handoff was NOT queued).
    rpc_rel_tx.send(()).unwrap();
    wait_until(&mut visual2, "W2 upload RPC settles cleanly", |visual| {
        visual.run_until_parked();
        guards.is_completed(batch2) && guards.is_active("host", "s").is_none()
    });
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    assert_eq!(
        fake.upload_calls.lock().unwrap().len(),
        1,
        "W2 upload must complete once without cancellation"
    );
    win1.read_with(&visual1, |root, _| {
        assert!(
            root.remote_client.workspace().unwrap().terminals["s"]
                .transport
                .is_passive(),
            "blocked Take control must never queue or auto-transfer after upload settles"
        );
        assert!(
            root.toasts.active().is_none(),
            "wait notice in W1 must clear once W2's batch settles"
        );
    })
    .unwrap();
    win2.read_with(&visual2, |root, _| {
        assert!(
            !root.remote_client.workspace().unwrap().terminals["s"]
                .transport
                .is_passive(),
            "W2 must remain owner until W1 makes a fresh click"
        );
    })
    .unwrap();
    assert!(fake.window_takes.lock().unwrap().is_empty());
    assert!(fake.takes.lock().unwrap().is_empty());

    // Fresh Take control click in W1 after settlement now succeeds and transfers control W2 -> W1.
    let take_w1 = visual1
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("passive W1 must still offer ControlBar Take control for fresh retry");
    visual1.simulate_click(take_w1.center(), Default::default());
    wait_until(
        &mut visual1,
        "fresh Take control click transfers control to W1",
        |visual| {
            visual.refresh().unwrap();
            visual.run_until_parked();
            win1.read_with(visual, |root, _| {
                !root.remote_client.workspace().unwrap().terminals["s"]
                    .transport
                    .is_passive()
            })
            .unwrap()
        },
    );
    wait_until(
        &mut visual2,
        "W2 flips passive after fresh retry",
        |visual| {
            visual.refresh().unwrap();
            visual.run_until_parked();
            win2.read_with(visual, |root, _| {
                root.remote_client.workspace().unwrap().terminals["s"]
                    .transport
                    .is_passive()
            })
            .unwrap()
        },
    );
    assert_eq!(
        fake.window_takes.lock().unwrap().as_slice(),
        &["upload-obs-w1".to_owned()]
    );
    assert!(fake
        .takes
        .lock()
        .unwrap()
        .iter()
        .any(|(_, session, _, _)| session == "s"));
}

#[test]
fn remote_upload_two_window_take_control_blocking_scopes_to_tab_drawer_mission_and_unrelated_groups(
) {
    use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
    use std::sync::mpsc;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    enable_missions(&fake);
    enable_upload_features(&fake);

    let mut data = overview();
    let mut s_drawer = data.sessions["s"].clone();
    s_drawer.kind = runner_core::companion::SessionKind::Shell;
    s_drawer.title = "Tab A Drawer".into();
    let mut s_b = data.sessions["s"].clone();
    s_b.title = "Tab B".into();
    let mut m1_coder = data.sessions["s"].clone();
    m1_coder.title = "M1 Coder".into();
    let mut m1_shell = data.sessions["s"].clone();
    m1_shell.kind = runner_core::companion::SessionKind::Shell;
    m1_shell.title = "M1 Drawer".into();
    let mut m2_coder = data.sessions["s"].clone();
    m2_coder.title = "M2 Coder".into();

    data.sessions.insert("s-drawer".into(), s_drawer);
    data.sessions.insert("b".into(), s_b);
    data.sessions.insert("m1-coder".into(), m1_coder);
    data.sessions.insert("m1-shell".into(), m1_shell);
    data.sessions.insert("m2-coder".into(), m2_coder);
    data.tabs[0].shells = vec!["s-drawer".into()];
    data.tabs.push(
        serde_json::from_value(serde_json::json!({
            "id": "tab-b", "project": "p", "name": "Tab B", "pinned": false,
            "panes": {"session": "b"}, "shells": []
        }))
        .unwrap(),
    );
    data.missions[0].members = vec![serde_json::from_value(serde_json::json!({
        "handle": "coder", "session": "m1-coder", "lead": true
    }))
    .unwrap()];
    data.missions[0].shells = vec!["m1-shell".into()];
    let mut m2 = data.missions[0].clone();
    m2.id = "remote-mission-2".into();
    m2.title = "Mission 2".into();
    m2.members = vec![serde_json::from_value(serde_json::json!({
        "handle": "coder", "session": "m2-coder", "lead": true
    }))
    .unwrap()];
    m2.shells = Vec::new();
    data.missions.push(m2);
    fake.set_overview(data);

    let guards = store.read_with(&cx, |s, cx| s.remote_clients.read(cx).upload_guards.clone());

    // 1. Tab A drawer shell upload blocks W2's Take control on Tab A, while W2 switching to
    //    unrelated Tab B (owned by W3) takes control of Tab B immediately.
    let win1 = add_window(&mut cx, &store, temp.path(), "scope-w1");
    win1.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual1 = VisualTestContext::from_window(win1.into(), &cx);
    visual1.refresh().unwrap();
    visual1.run_until_parked();

    let win2 = add_window(&mut cx, &store, temp.path(), "scope-w2");
    win2.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual2 = VisualTestContext::from_window(win2.into(), &cx);
    visual2.refresh().unwrap();
    visual2.run_until_parked();

    let win3 = add_window(&mut cx, &store, temp.path(), "scope-w3");
    win3.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual3 = VisualTestContext::from_window(win3.into(), &cx);
    win3.update(&mut visual3, |root, _, cx| {
        root.select_remote_item(workspace::Item::Tab("tab-b".into()), cx);
    })
    .unwrap();
    visual3.refresh().unwrap();
    visual3.run_until_parked();

    let drawer_batch = guards
        .try_reserve("host", "s-drawer")
        .expect("reserve Tab A drawer shell upload");
    fake.takes.lock().unwrap().clear();
    fake.window_takes.lock().unwrap().clear();

    let take_tab_a = visual2
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("passive W2 on Tab A must render ControlBar Take control button");
    visual2.simulate_click(take_tab_a.center(), Default::default());
    visual2.refresh().unwrap();
    visual2.run_until_parked();

    win2.read_with(&visual2, |root, _| {
        assert!(
            root.remote_client.workspace().unwrap().terminals["s"]
                .transport
                .is_passive(),
            "Tab A drawer shell upload must block W2's Take control on Tab A"
        );
        let toast = root
            .toasts
            .active()
            .expect("W2 must receive wait notice when Tab A drawer shell is uploading");
        assert_eq!(toast.tone, ToastTone::Info);
        assert_eq!(toast.message, "Wait for the upload to finish.");
    })
    .unwrap();
    assert!(fake.window_takes.lock().unwrap().is_empty());

    // Switch W2 to unrelated Tab B (owned by W3) while Tab A's drawer upload is STILL active:
    // Take control on Tab B must succeed immediately.
    win2.update(&mut visual2, |root, _, cx| {
        root.select_remote_item(workspace::Item::Tab("tab-b".into()), cx);
    })
    .unwrap();
    visual2.refresh().unwrap();
    visual2.run_until_parked();
    let take_tab_b = visual2
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("passive W2 on Tab B must render ControlBar Take control button");
    visual2.simulate_click(take_tab_b.center(), Default::default());
    wait_until(
        &mut visual2,
        "unrelated Tab B Take control succeeds despite Tab A drawer upload",
        |visual| {
            visual.refresh().unwrap();
            visual.run_until_parked();
            win2.read_with(visual, |root, _| {
                !root.remote_client.workspace().unwrap().terminals["b"]
                    .transport
                    .is_passive()
            })
            .unwrap()
        },
    );
    assert!(guards.release("host", "s-drawer", drawer_batch));

    // 2. Remote Mission M1 drawer shell upload blocks W2's Take control (button + passive Enter)
    //    on M1, does NOT block unrelated Mission M2 on the same host, and fresh click works after.
    win1.update(&mut visual1, |root, window, cx| {
        root.select_remote_item(workspace::Item::Mission("remote-mission".into()), cx);
        if let Some(ws) = root.remote_client.remote_mission_workspace() {
            ws.update(cx, |ws, cx| {
                ws.select_mission_session("m1-coder", window, cx);
            });
        }
    })
    .unwrap();
    visual1.refresh().unwrap();
    visual1.run_until_parked();

    win2.update(&mut visual2, |root, window, cx| {
        root.select_remote_item(workspace::Item::Mission("remote-mission".into()), cx);
        if let Some(ws) = root.remote_client.remote_mission_workspace() {
            ws.update(cx, |ws, cx| {
                ws.select_mission_session("m1-coder", window, cx);
            });
        }
    })
    .unwrap();
    visual2.refresh().unwrap();
    visual2.run_until_parked();

    win3.update(&mut visual3, |root, window, cx| {
        root.select_remote_item(workspace::Item::Mission("remote-mission-2".into()), cx);
        if let Some(ws) = root.remote_client.remote_mission_workspace() {
            ws.update(cx, |ws, cx| {
                ws.select_mission_session("m2-coder", window, cx);
            });
        }
    })
    .unwrap();
    visual3.refresh().unwrap();
    visual3.run_until_parked();

    let mission_batch = guards
        .try_reserve("host", "m1-shell")
        .expect("reserve M1 drawer shell upload");
    fake.takes.lock().unwrap().clear();
    fake.window_takes.lock().unwrap().clear();

    let take_m1 = visual2
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("passive W2 on M1 must render ControlBar Take control button");
    visual2.simulate_click(take_m1.center(), Default::default());
    visual2.refresh().unwrap();
    visual2.run_until_parked();
    win2.read_with(&visual2, |root, _| {
        assert!(
            root.remote_client.workspace().unwrap().mission_secondary,
            "M1 drawer shell upload must keep W2 secondary on M1"
        );
        let toast = root
            .toasts
            .active()
            .expect("W2 must receive wait notice on blocked M1 Take control");
        assert_eq!(toast.tone, ToastTone::Info);
        assert_eq!(toast.message, "Wait for the upload to finish.");
    })
    .unwrap();
    assert!(fake.window_takes.lock().unwrap().is_empty());

    // Passive Enter on M1 is also blocked while M1's drawer shell upload is active.
    win2.update(&mut visual2, |root, window, cx| {
        root.remote_client
            .focus_terminal_and_clear_dropped("m1-coder", window, cx);
    })
    .unwrap();
    visual2.simulate_keystrokes("enter");
    visual2.run_until_parked();
    assert!(fake.window_takes.lock().unwrap().is_empty());

    // Unrelated Mission M2 on the same host can still be taken immediately by W2.
    win2.update(&mut visual2, |root, window, cx| {
        root.select_remote_item(workspace::Item::Mission("remote-mission-2".into()), cx);
        if let Some(ws) = root.remote_client.remote_mission_workspace() {
            ws.update(cx, |ws, cx| {
                ws.select_mission_session("m2-coder", window, cx);
            });
        }
    })
    .unwrap();
    visual2.refresh().unwrap();
    visual2.run_until_parked();
    let take_m2 = visual2
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("passive W2 on M2 must render ControlBar Take control button");
    visual2.simulate_click(take_m2.center(), Default::default());
    wait_until(
        &mut visual2,
        "unrelated Mission M2 Take control succeeds despite M1 drawer upload",
        |visual| {
            visual.refresh().unwrap();
            visual.run_until_parked();
            win2.read_with(visual, |root, _| {
                !root.remote_client.workspace().unwrap().mission_secondary
            })
            .unwrap()
        },
    );

    // Release M1 drawer upload, return W2 to M1 -> fresh Take control succeeds.
    assert!(guards.release("host", "m1-shell", mission_batch));
    win2.update(&mut visual2, |root, window, cx| {
        root.select_remote_item(workspace::Item::Mission("remote-mission".into()), cx);
        if let Some(ws) = root.remote_client.remote_mission_workspace() {
            ws.update(cx, |ws, cx| {
                ws.select_mission_session("m1-coder", window, cx);
            });
        }
    })
    .unwrap();
    visual2.refresh().unwrap();
    visual2.run_until_parked();
    let take_m1_retry = visual2
        .debug_bounds("CONTROL_BAR_TAKE_ACTION")
        .expect("passive W2 back on M1 must render ControlBar Take control button");
    visual2.simulate_click(take_m1_retry.center(), Default::default());
    wait_until(
        &mut visual2,
        "fresh Take control on M1 succeeds after M1 upload settles",
        |visual| {
            visual.refresh().unwrap();
            visual.run_until_parked();
            win2.read_with(visual, |root, _| {
                !root.remote_client.workspace().unwrap().mission_secondary
            })
            .unwrap()
        },
    );

    // 3. Progress timer origin check: returning to this computer before 300 ms suppresses a
    //    stray progress toast from the originating window's in-flight RPC.
    win1.update(&mut visual1, |root, _, cx| {
        root.select_remote_item(workspace::Item::Tab("remote-tab".into()), cx);
    })
    .unwrap();
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    let (rpc_in_tx, rpc_in_rx) = mpsc::channel();
    let (rpc_rel_tx, rpc_rel_rx) = mpsc::channel();
    fake.upload_gates
        .lock()
        .unwrap()
        .push_back((rpc_in_tx, rpc_rel_rx));
    let png = Image::from_bytes(ImageFormat::Png, runner_core::attachments::test_png());
    win1.update(&mut visual1, |root, window, cx| {
        root.remote_client
            .focus_terminal_and_clear_dropped("s", window, cx);
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(png)],
        });
        window.dispatch_action(Box::new(Paste), cx);
    })
    .unwrap();
    wait_until(&mut visual1, "W1 enters RPC before 300 ms", |visual| {
        visual.run_until_parked();
        rpc_in_rx.try_recv().is_ok()
    });
    let leave_batch = guards
        .is_active("host", "s")
        .expect("W1 batch active during RPC");
    win1.update(&mut visual1, |root, window, cx| {
        root.return_to_this_computer(window, cx);
    })
    .unwrap();
    visual1.refresh().unwrap();
    visual1.run_until_parked();
    visual1
        .background_executor
        .advance_clock(std::time::Duration::from_millis(350));
    visual1.run_until_parked();
    win1.read_with(&visual1, |root, _| {
        assert!(
            root.toasts.active().is_none(),
            "300 ms progress timer must not show a stray toast after leaving the remote computer"
        );
    })
    .unwrap();
    rpc_rel_tx.send(()).unwrap();
    wait_until(&mut visual1, "departed W1 upload settles", |visual| {
        visual.run_until_parked();
        guards.is_completed(leave_batch) && guards.is_active("host", "s").is_none()
    });
}

#[test]
fn remote_visibility_excludes_maximized_siblings_and_settings_and_keeps_focused_mission_drawer() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_missions(&fake);
    let data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [],
        "tabs": [{
            "id": "remote-split",
            "project": null,
            "name": "Remote split",
            "pinned": false,
            "panes": {
                "split": "horizontal",
                "sizes": [50.0, 50.0],
                "a": {"session": "s1"},
                "b": {"session": "s2"}
            },
            "shells": []
        }],
        "missions": [{
            "id": "remote-mission",
            "project": null,
            "title": "Mission",
            "crew": "Duo",
            "state": "running",
            "pinned": false,
            "members": [{"handle": "coder", "session": "member", "lead": true}],
            "asks": [],
            "shells": ["drawer-shell"]
        }],
        "sessions": {
            "s1": {"kind": "chat", "title": "Split A", "runtime": "codex", "status": "working", "unread": false},
            "s2": {"kind": "chat", "title": "Split B", "runtime": "codex", "status": "working", "unread": false},
            "member": {"kind": "missionSlot", "title": "Coder", "runtime": "codex", "status": "working", "unread": false},
            "drawer-shell": {"kind": "shell", "title": "Shell", "runtime": null, "status": "working", "unread": false}
        }
    }))
    .unwrap();
    fake.set_overview(data.clone());
    let window = add_window(&mut cx, &store, temp.path(), "vis-main");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();

    // Background attention subscription alone (All Hosts) must not emit remote_report_visibility.
    let _bg_follow = clients.update(&mut visual, |state, _| state.follow("host".into()));
    visual.run_until_parked();
    assert!(
        fake.visibility_reports.lock().unwrap().is_empty(),
        "background remote_follow must never report window visibility"
    );
    drop(_bg_follow);

    // 1. Open remote split tab -> both s1 and s2 reported visible, s1 focused when focused.
    window
        .update(&mut visual, |root, window, cx| {
            choose_host(root, window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "split panes attached", |visual| {
        visual.run_until_parked();
        window
            .read_with(visual, |root, _| {
                root.remote_client.workspace().is_some_and(|r| {
                    r.terminals.contains_key("s1") && r.terminals.contains_key("s2")
                })
            })
            .unwrap()
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s1", window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "split visibility reported", |visual| {
        visual.run_until_parked();
        fake.visibility_reports
            .lock()
            .unwrap()
            .last()
            .is_some_and(|(_, comp, focused, visible)| {
                comp.as_deref() == Some("host")
                    && focused.as_deref() == Some("s1")
                    && visible == &["s1", "s2"]
            })
    });

    // Switching focus between attached split panes updates focused via real focus callbacks.
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s2", window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "switching focus between attached splits updates focused pane",
        |visual| {
            visual.run_until_parked();
            fake.visibility_reports.lock().unwrap().last().is_some_and(
                |(_, comp, focused, visible)| {
                    comp.as_deref() == Some("host")
                        && focused.as_deref() == Some("s2")
                        && visible == &["s1", "s2"]
                },
            )
        },
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("s1", window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "switching focus back to s1 updates focused pane",
        |visual| {
            visual.run_until_parked();
            fake.visibility_reports.lock().unwrap().last().is_some_and(
                |(_, comp, focused, visible)| {
                    comp.as_deref() == Some("host")
                        && focused.as_deref() == Some("s1")
                        && visible == &["s1", "s2"]
                },
            )
        },
    );

    // OS window deactivation clears focused while keeping both split panes visible.
    visual.deactivate_window();
    wait_until(
        &mut visual,
        "window deactivation clears focused while keeping split visible",
        |visual| {
            visual.run_until_parked();
            fake.visibility_reports.lock().unwrap().last().is_some_and(
                |(_, comp, focused, visible)| {
                    comp.as_deref() == Some("host") && focused.is_none() && visible == &["s1", "s2"]
                },
            )
        },
    );
    visual.update(|window, _| window.activate_window());
    wait_until(
        &mut visual,
        "window reactivation restores focused pane",
        |visual| {
            visual.run_until_parked();
            fake.visibility_reports.lock().unwrap().last().is_some_and(
                |(_, comp, focused, visible)| {
                    comp.as_deref() == Some("host")
                        && focused.as_deref() == Some("s1")
                        && visible == &["s1", "s2"]
                },
            )
        },
    );

    // 2. Maximize s1's pane -> sibling s2 must be excluded from visible.
    let s1_pane_id = window
        .read_with(&visual, |root, _| {
            root.remote_client
                .layout()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("s1"))
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_maximize_pane(&s1_pane_id, window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "maximized pane hides sibling", |visual| {
        visual.run_until_parked();
        fake.visibility_reports
            .lock()
            .unwrap()
            .last()
            .is_some_and(|(_, comp, focused, visible)| {
                comp.as_deref() == Some("host")
                    && focused.as_deref() == Some("s1")
                    && visible == &["s1"]
            })
    });

    // Restore split -> both s1 and s2 visible again.
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_maximize_pane(&s1_pane_id, window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "restored split shows both panes", |visual| {
        visual.run_until_parked();
        fake.visibility_reports
            .lock()
            .unwrap()
            .last()
            .is_some_and(|(_, _, _, visible)| visible == &["s1", "s2"])
    });

    // 3. Open Settings -> non-terminal view reports empty visible & focused = None.
    let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
    visual.simulate_click(gear.center(), Default::default());
    wait_until(&mut visual, "Settings clears visibility", |visual| {
        visual.run_until_parked();
        fake.visibility_reports
            .lock()
            .unwrap()
            .last()
            .is_some_and(|(_, comp, focused, visible)| {
                comp.as_deref() == Some("host") && focused.is_none() && visible.is_empty()
            })
    });

    // Leave Settings -> visibility returns.
    let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
    visual.simulate_click(back.center(), Default::default());
    wait_until(
        &mut visual,
        "leaving Settings restores visibility",
        |visual| {
            visual.run_until_parked();
            fake.visibility_reports
                .lock()
                .unwrap()
                .last()
                .is_some_and(|(_, _, _, visible)| visible == &["s1", "s2"])
        },
    );

    // 4. Switch to Mission Feed with open drawer shell -> drawer stays eligible and focused!
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(Item::Mission("remote-mission".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| {
                ws.toggle_terminal_drawer(window, cx);
            });
        })
        .unwrap();
    wait_until(&mut visual, "mission drawer shell attached", |visual| {
        visual.run_until_parked();
        window
            .read_with(visual, |root, _| {
                root.remote_client
                    .workspace()
                    .is_some_and(|r| r.terminals.contains_key("drawer-shell"))
            })
            .unwrap()
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.remote_client
                .focus_terminal_and_clear_dropped("drawer-shell", window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "focused mission drawer on Feed is reported focused and visible",
        |visual| {
            visual.run_until_parked();
            fake.visibility_reports.lock().unwrap().last().is_some_and(
                |(_, comp, focused, visible)| {
                    comp.as_deref() == Some("host")
                        && focused.as_deref() == Some("drawer-shell")
                        && visible == &["drawer-shell"]
                },
            )
        },
    );

    // Focusing root (non-terminal) clears focused while keeping open drawer visible.
    window
        .update(&mut visual, |root, window, cx| {
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "blurring terminal clears focused while keeping drawer visible",
        |visual| {
            visual.run_until_parked();
            fake.visibility_reports.lock().unwrap().last().is_some_and(
                |(_, comp, focused, visible)| {
                    comp.as_deref() == Some("host")
                        && focused.is_none()
                        && visible == &["drawer-shell"]
                },
            )
        },
    );

    // 5. Return to local clears remote computer entry.
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "return to local clears remote visibility",
        |visual| {
            visual.run_until_parked();
            fake.visibility_reports.lock().unwrap().last().is_some_and(
                |(_, comp, focused, visible)| {
                    comp.is_none() && focused.is_none() && visible.is_empty()
                },
            )
        },
    );
}

#[test]
fn paused_hidden_remote_shell_tab_surfaces_fresh_overview_titles() {
    use runner_core::protocol::terminal::TerminalFrame;
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());

    let mut data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [],
        "tabs": [
            {
                "id": "tab-shell",
                "project": null,
                "name": "",
                "pinned": false,
                "panes": {"session": "shell-s"},
                "shells": []
            },
            {
                "id": "tab-other",
                "project": null,
                "name": "",
                "pinned": false,
                "panes": {"session": "chat-s"},
                "shells": []
            }
        ],
        "missions": [],
        "sessions": {
            "shell-s": {
                "kind": "shell",
                "title": "newsboat",
                "defaultTitle": "zsh",
                "titlePinned": false,
                "runtime": null,
                "status": "working",
                "unread": false
            },
            "chat-s": {
                "kind": "chat",
                "title": "Other tab",
                "runtime": "codex",
                "status": "working",
                "unread": false
            }
        }
    }))
    .unwrap();
    fake.set_overview(data.clone());

    let window = add_window(&mut cx, &store, temp.path(), "hidden-shell-title");
    window.update(&mut cx, choose_host).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());

    wait_until(&mut visual, "remote shell mirror attached", |visual| {
        visual.executor().advance_clock(Duration::from_millis(4));
        visual.run_until_parked();
        window
            .read_with(visual, |root, _| {
                root.remote_client
                    .workspace()
                    .and_then(|ws| ws.terminals.get("shell-s"))
                    .is_some_and(|pane| pane.attachment.terminal.viewer_count() > 0)
            })
            .unwrap()
    });
    let shell_sender_idx = {
        let attaches = fake.attaches.lock().unwrap();
        attaches
            .iter()
            .position(|req| req.session == "shell-s")
            .expect("shell-s attach recorded")
    };
    fake.frame_entries.lock().unwrap()[shell_sender_idx]
        .recv()
        .unwrap();

    // 1. While Tab 1 is visible, live OSC 2 title wins in both pane header and sidebar.
    fake.frame_senders.lock().unwrap()[shell_sender_idx]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\x1b]2;vim\x1b\\".to_vec().into(),
        }))
        .unwrap();
    wait_until(
        &mut visual,
        "visible shell shows live OSC 2 title",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            visual.debug_bounds("PANE_TITLE:vim").is_some()
                && visual.debug_bounds("SIDEBAR_ITEM_TITLE:vim").is_some()
        },
    );

    // 2. Switch to Tab 2 so Tab 1 (shell-s) becomes hidden and paused (no more Output frames).
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(workspace::Item::Tab("tab-other".into()), cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "tab-other active and shell-s hidden",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            fake.visibility_reports
                .lock()
                .unwrap()
                .last()
                .is_some_and(|(_, comp, _, visible)| {
                    comp.as_deref() == Some("host") && visible == &["chat-s"]
                })
        },
    );

    // 3. Push a shell-title-only Overview update while Tab 1 is paused:
    //    sidebar MUST surface the fresh Overview title ("htop"), not stale cached "vim".
    data.sessions.get_mut("shell-s").unwrap().title = "htop".into();
    fake.set_overview(data.clone());
    wait_until(
        &mut visual,
        "paused hidden shell tab surfaces fresh Overview title in sidebar",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            visual.debug_bounds("SIDEBAR_ITEM_TITLE:htop").is_some()
                && visual.debug_bounds("SIDEBAR_ITEM_TITLE:vim").is_none()
        },
    );

    // 4. A delayed pre-pause OSC 2 frame arriving on the hidden mirror must NEVER override
    //    the fresh Overview title ("htop") or persist in cached live_title, even with NO
    //    additional Overview push.
    fake.frame_senders.lock().unwrap()[shell_sender_idx]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\x1b]2;trailing-stale\x1b\\TRAILING_MARKER"
                .to_vec()
                .into(),
        }))
        .unwrap();
    wait_until(
        &mut visual,
        "delayed pre-pause hidden frame processed without overriding Overview title",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            let processed_and_cleared = window
                .read_with(visual, |root, cx| {
                    let mirror_has_marker = root
                        .remote_client
                        .workspace()
                        .and_then(|ws| ws.terminals.get("shell-s"))
                        .is_some_and(|pane| {
                            let text: String = pane
                                .attachment
                                .terminal
                                .viewport_snapshot()
                                .view()
                                .visible_cells()
                                .map(|cell| cell.c())
                                .collect();
                            text.contains("TRAILING_MARKER")
                                && pane.attachment.terminal.live_title().is_none()
                        });
                    mirror_has_marker && root.attached_title("shell-s", cx).is_none()
                })
                .unwrap();
            processed_and_cleared
                && visual.debug_bounds("SIDEBAR_ITEM_TITLE:htop").is_some()
                && visual
                    .debug_bounds("SIDEBAR_ITEM_TITLE:trailing-stale")
                    .is_none()
        },
    );

    // 5. Switching back to Tab 1 immediately shows the fresh Overview title ("htop")
    //    without flickering back to stale cached mirror titles, and new live OSC 2 takes over.
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(workspace::Item::Tab("tab-shell".into()), cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "switching back to Tab 1 renders fresh Overview title immediately",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            visual.debug_bounds("PANE_TITLE:htop").is_some()
                && visual.debug_bounds("SIDEBAR_ITEM_TITLE:htop").is_some()
                && visual.debug_bounds("PANE_TITLE:trailing-stale").is_none()
                && visual.debug_bounds("PANE_TITLE:vim").is_none()
        },
    );

    fake.frame_senders.lock().unwrap()[shell_sender_idx]
        .send(Ok(TerminalFrame::Output {
            seq: fake.next_seq(),
            bytes: b"\x1b]2;less\x1b\\".to_vec().into(),
        }))
        .unwrap();
    wait_until(
        &mut visual,
        "live OSC 2 resumes winning once Tab 1 is visible again",
        |visual| {
            visual.executor().advance_clock(Duration::from_millis(4));
            visual.run_until_parked();
            visual.debug_bounds("PANE_TITLE:less").is_some()
                && visual.debug_bounds("SIDEBAR_ITEM_TITLE:less").is_some()
        },
    );
}

#[test]
fn remote_mixed_tab_locks_drag_and_gated_fill_and_skips_layout_on_close_and_archive() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let mut data = overview();
    let mut shell_sess = data.sessions["s"].clone();
    shell_sess.runtime = Some("shell".into());
    data.sessions.insert("remote-shell".into(), shell_sess);
    let mut chat_sess = data.sessions["s"].clone();
    chat_sess.runtime = Some("codex".into());
    chat_sess.status.status = runner_core::companion::Status::Stopped;
    data.sessions
        .insert("remote-chat".into(), chat_sess.clone());
    data.sessions.insert("remote-chat-2".into(), chat_sess);
    data.tabs[0].id = "remote-mixed".into();
    data.tabs[0].has_local_files = true;
    data.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.25, 0.75],
        "a": {"session": "remote-shell"},
        "b": {
            "split": "row",
            "sizes": [0.34, 0.66],
            "a": {"session": "remote-chat"},
            "b": {
                "split": "row",
                "sizes": [0.5, 0.5],
                "a": {"session": "remote-chat-2"},
                "b": {"session": null}
            }
        }
    }))
    .unwrap();
    fake.set_overview(data.clone());

    let window = add_window(&mut cx, &store, temp.path(), "remote-mixed-lock");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.update(|window, _| window.activate_window());
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // 1. Flagged mixed tab locks drag grip (no drag handler attached) and refuses move_pane with
    //    host explanation and ZERO `layout` requests!
    let (shell_pane, chat_pane, empty_pane) = window
        .read_with(&visual, |root, _| {
            let layout = root.front_page_layout().unwrap();
            let s = layout
                .root
                .leaves()
                .into_iter()
                .find(|l| l.session_id.as_deref() == Some("remote-shell"))
                .unwrap()
                .id
                .clone();
            let c = layout
                .root
                .leaves()
                .into_iter()
                .find(|l| l.session_id.as_deref() == Some("remote-chat"))
                .unwrap()
                .id
                .clone();
            let e = layout
                .root
                .leaves()
                .into_iter()
                .find(|l| l.session_id.is_none())
                .unwrap()
                .id
                .clone();
            (s, c, e)
        })
        .unwrap();
    let locked_grip_selector: &'static str =
        Box::leak(format!("PANE_DRAG_GRIP_LOCKED:{shell_pane}").into_boxed_str());
    assert!(
        visual.debug_bounds(locked_grip_selector).is_some(),
        "remote mixed tab must lock the pane drag grip"
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.move_pane(
                &shell_pane,
                &chat_pane,
                runner_core::pane_layout::DropSide::Left,
                window,
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(fake.request_count("layout"), 0);

    // 2. Filling an empty leaf on a flagged mixed tab with a GATED runtime refuses with
    //    host explanation BEFORE reserving a pane or starting a runtime update!
    let updates_before = fake.request_count("updateRuntime");
    let launcher = window
        .update(&mut visual, |root, window, cx| {
            root.test_start_gated_codex_in_pane(
                crate::surfaces::panes::PaneKey::new("remote-mixed", &empty_pane),
                window,
                cx,
            )
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        fake.request_count("updateRuntime"),
        updates_before,
        "locked mixed tab must reject gated fill BEFORE starting a runtime update"
    );
    assert_eq!(fake.request_count("layout"), 0);
    launcher.read_with(&visual, |l, _| {
        assert!(
            !l.test_has_update_retry(),
            "locked mixed tab must not reserve/stage an update retry"
        );
        assert_eq!(
            l.test_error(),
            Some(crate::i18n::text("ui.remote_mixed_tab_layout_locked"))
        );
    });

    // 3. `WorkspaceAction::close_session` on `remote-shell` in flagged mixed tab sends `close`,
    //    sends ZERO `layout` requests, and reconciles the surviving two-session host tree!
    let mut after_close = data.clone();
    after_close.sessions.remove("remote-shell");
    after_close.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "split": "row",
        "sizes": [0.5, 0.5],
        "a": {"session": "remote-chat"},
        "b": {"session": "remote-chat-2"}
    }))
    .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.close_terminal_pane(&shell_pane, "remote-shell", window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "remote close RPC sent", |_| {
        fake.request_count("close") == 1
    });
    visual.run_until_parked();
    assert_eq!(
        fake.request_count("layout"),
        0,
        "closing a shell on a has_local_files mixed tab must skip the follow-up layout write"
    );
    fake.set_overview(after_close.clone());
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            let layout = root.front_page_layout().unwrap();
            assert_eq!(layout.session_ids(), vec!["remote-chat", "remote-chat-2"]);
        })
        .unwrap();

    // 4. `WorkspaceAction::archive` on `remote-chat` while `remote-chat-2` STILL survives on the
    //    flagged mixed tab sends `archive`, sends ZERO `layout` requests (proving `has_local_files`
    //    suppresses the follow-up layout write that non-final archive otherwise emits), and
    //    reconciles the surviving host tree!
    let mut after_archive = after_close.clone();
    after_archive.sessions.remove("remote-chat");
    after_archive.tabs[0].panes = serde_json::from_value(serde_json::json!({
        "session": "remote-chat-2"
    }))
    .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            let chat_pane_now = root
                .front_page_layout()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.session_id.as_deref() == Some("remote-chat"))
                .unwrap()
                .id
                .clone();
            root.archive_ended_chat_pane("remote-mixed", &chat_pane_now, "remote-chat", window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "remote archive RPC sent", |_| {
        fake.request_count("archive") == 1
    });
    visual.run_until_parked();
    assert_eq!(
        fake.request_count("layout"),
        0,
        "archiving a chat with another surviving session on a has_local_files mixed tab must skip the follow-up layout write"
    );
    fake.set_overview(after_archive);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            let layout = root.front_page_layout().unwrap();
            assert_eq!(layout.id, "remote-mixed");
            assert_eq!(
                layout.session_ids(),
                vec!["remote-chat-2"],
                "host overview reconciliation must keep surviving remote-chat-2 cleanly"
            );
        })
        .unwrap();

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_workspace_never_shows_or_consumes_split_files_tip() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let local_workspace = temp.path().join("local-workspace");
    std::fs::create_dir_all(&local_workspace).unwrap();

    let mut cx = TestAppContext::single();
    let (store, fake, _clients) = fixture(&mut cx, temp.path());
    *fake.controller.lock().unwrap() = TerminalController::Desktop;

    // Seed an eligible local running chat tab underneath so the test proves the remote
    // workspace guard blocks scheduling even when a local tab would otherwise qualify.
    let local_tab_id = store.update(&mut cx, |store, cx| {
        let core = store.test_core.clone();
        let conn = core.db.get().unwrap();
        let local_cwd = local_workspace.to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root, project_id)
             VALUES (?1, ?1, 'running', 'codex', 'codex', ?2, ?2, NULL)",
            ("local-eligible-chat", local_cwd.as_str()),
        )
        .unwrap();
        let layout = PaneLayout::single(
            Some("local-eligible-chat"),
            &["local-eligible-chat".to_owned()],
        );
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Local Chat",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        drop(conn);
        store.replace_nodes(
            runner_daemon::repo::node::list(&core.db.get().unwrap()).unwrap(),
            cx,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    cx.run_until_parked();

    let window = add_window(&mut cx, &store, temp.path(), "remote-tip-check");
    window
        .update(&mut cx, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.route = AppRoute::Chat;
            root.tabs.activate(&local_tab_id);
            root.choose_computer(computers()[1].clone(), false, window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();

    window
        .read_with(&visual, |root, _| {
            assert!(
                root.remote_client.is_active(),
                "test must be on an active remote workspace"
            );
            assert_eq!(
                root.front_page_layout().map(|l| l.id.as_str()),
                Some("remote-tab"),
                "remote chat tab must be active and rendered"
            );
        })
        .unwrap();

    visual.executor().advance_clock(
        crate::first_time_tips::QUIET_OPPORTUNITY_DELAY + Duration::from_millis(100),
    );
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    assert!(
        visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
        "remote workspace must never display the local Split -> Files tip"
    );
    assert!(
        !store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")),
        "remote workspace must never consume seenTips"
    );

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}
