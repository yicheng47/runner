use super::*;
use crate::{companion::core::DaemonCore, repo, session::runtime::*, AppCore};
use serde_json::{json, Value};

#[derive(Default)]
struct Runtime {
    spawned: tokio::sync::Notify,
    spawns: StdMutex<Vec<(SpawnSpec, Option<std::sync::mpsc::Sender<RuntimeOutput>>)>>,
    inputs: StdMutex<Vec<(String, Vec<u8>)>>,
    input_ready: tokio::sync::Notify,
}

#[tokio::test]
async fn stalled_remote_socket_does_not_delay_local_input_on_the_same_ipc_connection() {
    let host = Host::new().await;
    let local = host.start().await;
    host.wait_live(&local).await;
    let root = super::super::super::tests::socket_root();
    let mut core = host.core.as_ref().clone();
    core.remote = super::super::super::RemoteHandle {
        client: Some(host.fixture.client.clone()),
        ..Default::default()
    };
    let server = super::super::super::tests::SocketHarness::new(root.path(), core).await;
    let ipc = server.client(Duration::from_secs(2)).await;
    let writer = host.fixture.relay.writer.clone();
    writer.blocked.store(true, Ordering::Release);
    let client = host.fixture.client.clone();
    let pending = tokio::spawn(async move { client.overview("2".into()).await });
    writer.entered.notified().await;
    let remote = runner_core::remote::terminal_address("2", &local);
    let caller = ipc.clone();
    let session = local.clone();
    tokio::task::spawn_blocking(move || {
        caller.input(&remote, b"remote").unwrap();
        caller.input(&session, b"local").unwrap();
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let ready = host.runtime.input_ready.notified();
            if host
                .runtime
                .inputs
                .lock()
                .unwrap()
                .iter()
                .any(|(id, bytes)| id == &local && bytes == b"local")
            {
                break;
            }
            ready.await;
        }
    })
    .await
    .expect("local input must not wait for the stalled remote writer");
    writer.blocked.store(false, Ordering::Release);
    writer.waker.wake();
    pending.await.unwrap().unwrap();
    crate::ops::session::session_stop(&host.core, &local).unwrap();
}
impl SessionRuntime for Runtime {
    fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
        let (tx, rx) = std::sync::mpsc::channel();
        let session = RuntimeSession {
            runtime: "fake".into(),
            session_id: spec.session_id.clone(),
        };
        self.spawns.lock().unwrap().push((spec, Some(tx)));
        self.spawned.notify_one();
        Ok((session, OutputStream::new(rx, Default::default())))
    }
    fn stop(&self, session: &RuntimeSession) -> RuntimeResult<()> {
        for (spec, tx) in self.spawns.lock().unwrap().iter_mut() {
            if spec.session_id == session.session_id {
                tx.take();
            }
        }
        Ok(())
    }
    fn send_bytes(&self, session: &RuntimeSession, bytes: &[u8]) -> RuntimeResult<()> {
        self.inputs
            .lock()
            .unwrap()
            .push((session.session_id.clone(), bytes.to_vec()));
        self.input_ready.notify_one();
        Ok(())
    }
    fn send_key(&self, _: &RuntimeSession, _: &str) -> RuntimeResult<()> {
        Ok(())
    }
    fn resize(&self, _: &RuntimeSession, _: u16, _: u16, _: u16, _: u16) -> RuntimeResult<()> {
        Ok(())
    }
    fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
        Ok(Some(SessionStatus {
            alive: false,
            exit_code: Some(0),
            ..Default::default()
        }))
    }
}
struct Host {
    fixture: Fixture,
    core: Arc<AppCore>,
    runtime: Arc<Runtime>,
    _root: tempfile::TempDir,
}
impl Host {
    async fn new() -> Self {
        Self::with_features(crate::companion::FEATURES).await
    }
    async fn with_features(features: &[&'static str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut core = crate::test_support::test_core_in(root.path().into());
        core.usage = Arc::new(crate::usage::UsageService::without_fetch());
        let runtime = Arc::new(Runtime::default());
        core.sessions = crate::session::SessionManager::new(
            core.runtime_shell_env.clone(),
            core.runtime_discovery.clone(),
            runtime.clone(),
        );
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "role", "coder", "codex", "codex");
        let now = chrono::Utc::now();
        repo::crew::insert(
            &conn,
            &repo::crew::CrewRow {
                id: "crew".into(),
                name: "Test crew".into(),
                system_prompt_addendum: None,
                created_at: now,
                updated_at: now,
            },
        )
        .unwrap();
        crate::test_support::insert_test_slot(&conn, "slot", "crew", "role", "coder", 0, true);
        drop(conn);
        let core = Arc::new(core);
        let fixture = Fixture::with_host(Arc::new(MemoryStore::default()), features).await;
        assert!(fixture
            .core
            .backend
            .set(Arc::new(DaemonCore::new(Arc::downgrade(&core))))
            .is_ok());
        fixture.pair().await;
        Self {
            fixture,
            core,
            runtime,
            _root: root,
        }
    }
    async fn request_raw(&self, mut value: Value) -> runner_core::protocol::ClientResult<Value> {
        value["id"] = json!(999);
        let message = c::ClientMessage::decode(&serde_json::to_vec(&value).unwrap()).unwrap();
        self.fixture
            .client
            .request("2".into(), message)
            .await
            .map(|reply| reply.result)
    }
    async fn request(&self, value: Value) -> Result<Value> {
        self.request_raw(value).await.map_err(|error| error.message)
    }
    async fn ok(&self, value: Value) -> Value {
        let kind = value["type"].as_str().unwrap_or("unknown").to_owned();
        self.request(value)
            .await
            .unwrap_or_else(|e| panic!("{kind}: {e}"))
    }
    fn path(&self) -> String {
        self._root.path().to_str().unwrap().into()
    }
    async fn start(&self) -> String {
        self.ok(
            json!({"type":"startChat","runtime":"codex","cwd":self.path(),"cols":123,"rows":45}),
        )
        .await["session"]
            .as_str()
            .unwrap()
            .into()
    }
    async fn layout(&self, tab: &str, session: Option<&str>, project: Option<&str>) {
        self.ok(json!({"type":"layout","target":{"kind":"tab","id":tab},"project":project,"name":"Chat","panes":{"id":"p1","session":session},"shells":[]})).await;
    }
    async fn wait_spawns(&self, count: usize) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ready = self.runtime.spawned.notified();
                if self.runtime.spawns.lock().unwrap().len() >= count {
                    break;
                }
                ready.await;
            }
        })
        .await
        .unwrap();
    }
    async fn wait_live(&self, session: &str) {
        let mut events = self.core.events.subscribe();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !self.core.sessions.session_live(session) {
                events.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
    }
    fn latest_size(&self) -> (u16, u16) {
        let spawns = self.runtime.spawns.lock().unwrap();
        let size = spawns.last().and_then(|spawn| spawn.0.initial_size);
        drop(spawns);
        size.expect("runtime spawn has a size")
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        for (_, tx) in self.runtime.spawns.lock().unwrap().iter_mut() {
            tx.take();
        }
        let conn = self.core.db.get().unwrap();
        for mission in repo::mission::list(&conn, None).unwrap() {
            self.core.routers.unregister(&mission.id);
            self.core.buses.unmount(&mission.id);
        }
    }
}

#[tokio::test]
async fn actions_use_real_operations_over_the_relay_and_keep_host_state_authoritative() {
    let host = Host::new().await;
    let mut events = host.core.events.subscribe();
    let project = host
        .ok(json!({"type":"createProject","name":"Project","path":host.path()}))
        .await["project"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = host.start().await;
    assert_eq!(host.latest_size(), (123, 45));
    let tab = ulid::Ulid::new().to_string();
    host.layout(&tab, Some(&session), None).await;
    let overview = host.fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(
        overview.tabs[0].panes,
        c::Pane::Leaf {
            session: Some(session.clone())
        }
    );
    assert!(overview.sessions.contains_key(&session));
    host.ok(json!({"type":"rename","target":{"kind":"session","id":session},"name":"Named chat"}))
        .await;
    assert_eq!(
        repo::session::get_row(&host.core.db.get().unwrap(), &session)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Named chat")
    );
    for target in [
        json!({"kind":"tab","id":tab}),
        json!({"kind":"project","id":project}),
    ] {
        host.ok(json!({"type":"rename","target":target,"name":"Renamed"}))
            .await;
    }
    host.ok(json!({"type":"pin","target":{"kind":"tab","id":tab},"pinned":true}))
        .await;
    host.ok(json!({"type":"reorderPinned","order":[{"kind":"tab","id":tab}]}))
        .await;
    host.ok(json!({"type":"move","target":{"kind":"tab","id":tab},"project":project,"order":[]}))
        .await;
    let overview = host.fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(overview.tabs[0].project.as_deref(), Some(project.as_str()));
    assert!(overview.tabs[0].pinned);
    assert_eq!(overview.tabs[0].name, "Renamed");
    let blocked = host
        .request(json!({"type":"deleteProject","project":project,"force":false}))
        .await
        .unwrap_err();
    assert!(blocked.contains("running"));
    let before = serde_json::to_value(overview).unwrap();
    assert!(host
        .request(
            json!({"type":"move","target":{"kind":"tab","id":tab},"project":"missing","order":[]})
        )
        .await
        .is_err());
    assert_eq!(
        serde_json::to_value(host.fixture.client.overview("2".into()).await.unwrap()).unwrap(),
        before
    );
    assert!(host
        .request(json!({"type":"settings","value":"private-body-canary"}))
        .await
        .is_err());
    let names: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
        .map(|event| event.name)
        .collect();
    assert!(names.contains(&"chat/layout-changed"));
    assert!(names.contains(&"project/changed"));
    host.ok(json!({"type":"stop","session":session})).await;
    host.ok(json!({"type":"resume","session":session,"cols":101,"rows":31}))
        .await;
    assert_eq!(host.latest_size(), (101, 31));
    assert!(host
        .request(json!({"type":"restart","session":session,"cols":102,"rows":32}))
        .await
        .is_err());
    let source = ulid::Ulid::new().to_string();
    let mut row = repo::session::SessionRowDb::new_running(source.clone());
    row.status = crate::model::SessionStatus::Stopped;
    row.agent_session_key = Some(uuid::Uuid::new_v4().to_string());
    row.agent_runtime = Some("claude-code".into());
    row.launch_definition = Some(crate::test_support::session_definition(
        "claude-code",
        "m8-fake-claude",
    ));
    row.cwd = Some(host.path());
    repo::session::insert(&host.core.db.get().unwrap(), &row).unwrap();
    let fork = host
        .ok(json!({"type":"fork","session":source,"title":"Fork","cols":103,"rows":33}))
        .await["session"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(fork, session);
    assert_eq!(host.latest_size(), (103, 33));
    host.ok(json!({"type":"archive","target":{"kind":"session","id":fork}}))
        .await;
    host.ok(json!({"type":"archive","target":{"kind":"session","id":session}}))
        .await;
    let empty = ulid::Ulid::new().to_string();
    host.layout(&empty, None, None).await;
    host.ok(json!({"type":"archive","target":{"kind":"tab","id":empty}}))
        .await;
    assert!(
        repo::session::get_row(&host.core.db.get().unwrap(), &session)
            .unwrap()
            .unwrap()
            .archived_at
            .is_some()
    );
    let shell = host
        .ok(json!({"type":"startShell","cwd":host.path(),"cols":90,"rows":25}))
        .await["session"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(host.latest_size(), (90, 25));
    host.ok(json!({"type":"close","session":shell})).await;
    host.ok(json!({"type":"deleteProject","project":project,"force":false}))
        .await;
    assert!(host
        .fixture
        .client
        .overview("2".into())
        .await
        .unwrap()
        .projects
        .is_empty());
}

#[tokio::test]
async fn catalog_and_folders_are_projections_without_configuration_or_file_names() {
    let host = Host::new().await;
    std::fs::create_dir(host._root.path().join("subfolder")).unwrap();
    std::fs::write(
        host._root.path().join("private-file-canary"),
        "private-body-canary",
    )
    .unwrap();
    host.core.db.get().unwrap().execute("UPDATE roles SET command='private-command-canary', env_json='{}', system_prompt='private-body-canary' WHERE id='role'",[]).unwrap();
    crate::db::app_state_set(&host.core.db.get().unwrap(),"claude_accounts",&json!({"accounts":[{"id":"named","name":"Work","folder":"private-config-path-canary","native":false}],"main_id":"named","active_id":"named"}).to_string()).unwrap();
    let catalog = host.ok(json!({"type":"catalog"})).await;
    let catalog: c::Catalog = serde_json::from_value(catalog).unwrap();
    assert_eq!(catalog.accounts[0].name, "Work");
    assert_eq!(catalog.active_account, "named");
    assert_eq!(catalog.crews[0].slots[0].handle, "coder");
    assert_eq!(catalog.roles[0].name, "coder");
    let encoded = serde_json::to_string(&catalog).unwrap();
    for canary in [
        "private-config-path-canary",
        "private-command-canary",
        "private-body-canary",
        "folder\"",
        "environment",
        "configDir",
    ] {
        assert!(!encoded.contains(canary), "{canary}");
    }
    let folders = host.ok(json!({"type":"folders","path":host.path()})).await;
    assert!(folders["folders"]
        .as_array()
        .unwrap()
        .contains(&json!("subfolder")));
    assert!(!folders.to_string().contains("private-file-canary"));
    for path in [
        host._root.path().join("private-file-canary"),
        host._root.path().join("missing"),
    ] {
        let error = host
            .request(json!({"type":"folders","path":path}))
            .await
            .unwrap_err();
        assert!(!error.contains("private-file-canary"));
    }
    let folders = host.ok(json!({"type":"folders","path":null})).await;
    assert!(folders["path"].is_string());
    assert!(host.request(json!({"type":"startChat","runtime":"codex","cwd":host._root.path().join("missing"),"cols":80,"rows":24})).await.is_err());
    assert!(host.runtime.spawns.lock().unwrap().is_empty());
}

async fn remote_event(
    events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
    name: &str,
) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.name == name {
                return event.payload;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn missions_feed_pages_follows_answers_and_posts_cross_the_real_host_adapter() {
    let host = Host::new().await;
    let mut events = host.fixture.client.0.events.subscribe();
    host.fixture
        .client
        .follow("2".into(), 7, true)
        .await
        .unwrap();
    let mission=host.ok(json!({"type":"startMission","crew":"crew","title":"Mission","goal":"Do the task","cwd":host.path(),"cols":111,"rows":41})).await["mission"].as_str().unwrap().to_owned();
    host.wait_spawns(1).await;
    assert_eq!(host.latest_size(), (111, 41));
    let member = repo::session::list_for_mission(&host.core.db.get().unwrap(), &mission).unwrap()
        [0]
    .session
    .id
    .clone();
    host.wait_live(&member).await;
    host.ok(json!({"type":"restart","session":member,"cols":113,"rows":43}))
        .await;
    assert_eq!(host.latest_size(), (113, 43));
    let push = remote_event(&mut events, "remote/overview").await;
    if push["overview"]["missions"].as_array().unwrap().is_empty() {
        let push = remote_event(&mut events, "remote/overview").await;
        assert_eq!(push["overview"]["missions"][0]["id"], mission);
    }
    let mut host_events = host.core.events.subscribe();
    for (kind, id) in [("mission", mission.as_str())] {
        host.ok(json!({"type":"rename","target":{"kind":kind,"id":id},"name":"Renamed mission"}))
            .await;
        host.ok(json!({"type":"pin","target":{"kind":kind,"id":id},"pinned":true}))
            .await;
    }
    let changed: Vec<_> = std::iter::from_fn(|| host_events.try_recv().ok())
        .filter(|event| event.name == "mission/changed")
        .collect();
    assert_eq!(changed.len(), 2);
    assert!(changed
        .iter()
        .all(|event| event.payload == json!({"mission_id":mission})));
    let project = host
        .ok(json!({"type":"createProject","name":"Missions","path":host.path()}))
        .await["project"]
        .as_str()
        .unwrap()
        .to_owned();
    host.ok(json!({"type":"move","target":{"kind":"mission","id":mission},"project":project,"order":[]})).await;
    host.ok(json!({"type":"layout","target":{"kind":"mission","id":mission},"name":"unused","panes":{"id":"m1","session":member},"shells":[]})).await;
    let node = repo::node::find_by_ref(
        &host.core.db.get().unwrap(),
        repo::node::NodeType::Mission,
        &mission,
    )
    .unwrap()
    .unwrap();
    let layout: Value = serde_json::from_str(node.layout.as_deref().unwrap()).unwrap();
    assert!(layout.get("slots").is_none());
    assert!(layout.get("tree").is_none());
    assert_eq!(layout["drawer"]["shells"], json!([]));
    let page = host
        .ok(json!({"type":"feed","mission":mission,"limit":1}))
        .await;
    assert_eq!(page["entries"].as_array().unwrap().len(), 1);
    let before = page["before"].as_str().unwrap();
    let previous = host
        .ok(json!({"type":"feed","mission":mission,"before":before,"limit":500}))
        .await;
    assert!(!previous["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["id"] == page["entries"][0]["id"]));
    assert_eq!(previous["before"], Value::Null);
    host.ok(json!({"type":"follow","mission":mission})).await;
    let dir = runner_core::event_log::mission_dir(host._root.path(), Some("crew"), &mission);
    let log = runner_core::event_log::EventLog::open(&dir).unwrap();
    let question = log
        .append(runner_core::model::EventDraft::signal(
            Some("crew"),
            &mission,
            "coder",
            "ask",
            json!({"prompt":"Proceed?","choices":["yes","no"],"on_behalf_of":"coder"}),
        ))
        .unwrap();
    host.core
        .events
        .emit("event/appended", &json!({"mission_id":mission}));
    let append = remote_event(&mut events, "remote/feed").await;
    assert_eq!(append["computer"], host.fixture.fingerprint());
    assert_eq!(append["feed"]["entries"][0]["id"], question.id);
    host.ok(json!({"type":"post","mission":mission,"to":["coder"],"text":"private-body-canary"}))
        .await;
    host.ok(json!({"type":"answer","mission":mission,"question":question.id,"text":"yes"}))
        .await;
    host.core
        .events
        .emit("event/appended", &json!({"mission_id":mission}));
    let mut delivered = vec![];
    while delivered.len() < 2 {
        let append = remote_event(&mut events, "remote/feed").await;
        // The router appends its mission_warning signals on its own
        // thread, so one can land between the post and the answer.
        delivered.extend(
            append["feed"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|entry| entry["kind"] != "signal")
                .cloned(),
        );
    }
    assert_eq!(delivered[0]["kind"], "message");
    assert_eq!(delivered[0]["to"], json!(["coder"]));
    assert_eq!(delivered[1]["kind"], "answer");
    assert!(host
        .request(json!({"type":"answer","mission":mission,"question":question.id,"text":"again"}))
        .await
        .is_err());
    let page = host
        .ok(json!({"type":"feed","mission":mission,"limit":500}))
        .await;
    let entries = page["entries"].as_array().unwrap();
    assert!(entries
        .iter()
        .any(|entry| entry["kind"] == "answer" && entry["question"] == question.id));
    assert!(
        crate::ops::mission::feed::mission_status(&host.core, &mission)
            .unwrap()
            .pending_asks
            .is_empty()
    );
    host.ok(json!({"type":"unfollow","mission":mission})).await;
    while events.try_recv().is_ok() {}
    host.ok(json!({"type":"post","mission":mission,"to":[],"text":"After unfollow"}))
        .await;
    host.core
        .events
        .emit("event/appended", &json!({"mission_id":mission}));
    host.fixture.client.overview("2".into()).await.unwrap();
    while let Ok(event) = events.try_recv() {
        assert_ne!(event.name, "remote/feed");
    }
    host.ok(json!({"type":"stopMission","mission":mission}))
        .await;
    host.ok(json!({"type":"resumeMission","mission":mission,"cols":112,"rows":42}))
        .await;
    assert_eq!(host.latest_size(), (112, 42));
    host.ok(json!({"type":"archive","target":{"kind":"mission","id":mission}}))
        .await;
    assert!(repo::mission::get(&host.core.db.get().unwrap(), &mission)
        .unwrap()
        .unwrap()
        .archived_at
        .is_some());
}

#[tokio::test]
async fn a_started_terminal_attaches_with_take_at_the_client_size_and_revocation_refuses_actions() {
    let host = Host::new().await;
    let session = host.start().await;
    let terminal = host
        .fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: session.clone(),
            cols: 123,
            rows: 45,
            cell_width: 0,
            cell_height: 0,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!((terminal.snapshot.cols, terminal.snapshot.rows), (123, 45));
    assert!(matches!(
        terminal.snapshot.controller,
        TerminalController::Desktop
    ));
    let keys = host.fixture.client.keys().await.unwrap();
    let paired = keys.0.values().next().unwrap();
    let public = remote::HostKey::from_private(&paired.private.0)
        .unwrap()
        .public;
    host.fixture
        .host(HostCommand::RevokeDevice(remote::fingerprint(&public)))
        .await;
    let error = host
        .request(json!({"type":"stop","session":session}))
        .await
        .unwrap_err();
    assert!(!error.contains("private-body-canary"));
    assert!(host.core.sessions.session_live(&session));
}

#[tokio::test]
async fn generic_requests_cannot_bypass_terminal_input_route_guards() {
    let fixture = Fixture::new().await;
    let request = c::ClientMessage::Input(c::InputRequest {
        id: 1,
        session: "session".into(),
        data: c::TerminalBytes(b"private-terminal-canary".to_vec()),
    });
    assert!(fixture.client.request("2".into(), request).await.is_err());
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_followed_feed_keeps_the_shared_route_alive_without_an_overview_follower() {
    let host = Host::new().await;
    let out = crate::ops::mission::start(
        &mut host.core.db.get().unwrap(),
        host._root.path(),
        runner_core::protocol::MissionStart {
            crew_id: Some("crew".into()),
            scope: runner_core::protocol::ProjectScope::Root,
            title: "Feed".into(),
            goal_override: None,
            cwd: Some(host.path()),
            worktree: None,
            started_by_session_id: None,
            no_report: false,
        },
    )
    .unwrap();
    host.ok(json!({"type":"follow","mission":out.mission.id}))
        .await;
    tokio::time::pause();
    super::keep_alive(&host.fixture, 65).await;
    tokio::time::resume();
    host.fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(host.fixture.relay.opens.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn role_starts_preserve_the_local_scope_and_working_folder_fallback() {
    let host = Host::new().await;
    let project = host
        .ok(json!({"type":"createProject","name":"Project","path":host.path()}))
        .await["project"]
        .as_str()
        .unwrap()
        .to_owned();
    host.core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE roles SET working_dir=?1 WHERE id='role'",
            [host.path()],
        )
        .unwrap();
    let session = host
        .ok(json!({"type":"startChat","role":"role","cols":121,"rows":35}))
        .await["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let row = repo::session::get_row(&host.core.db.get().unwrap(), &session)
        .unwrap()
        .unwrap();
    assert_eq!(row.cwd.as_deref(), Some(host.path().as_str()));
    assert!(row.project_id.is_none());
    assert_eq!(host.latest_size(), (121, 35));
    host.layout(
        &ulid::Ulid::new().to_string(),
        Some(&session),
        Some(&project),
    )
    .await;
    let result = host
        .ok(json!({"type":"deleteProject","project":project,"force":true}))
        .await;
    assert_eq!(result["archivedSessions"], json!([session]));
    assert!(
        repo::session::get_row(&host.core.db.get().unwrap(), &session)
            .unwrap()
            .unwrap()
            .archived_at
            .is_some()
    );
}

#[tokio::test]
async fn action_results_carry_the_negotiated_features_for_frontend_gating() {
    let host = Host::new().await;
    let reply = host
        .fixture
        .client
        .request(
            "2".into(),
            c::ClientMessage::Overview(c::OverviewRequest { id: 999 }),
        )
        .await
        .unwrap();
    assert!(reply.result["tabs"].is_array());
    for name in c::ActionRequest::NAMES {
        assert!(reply.features.iter().any(|feature| feature == name));
    }
}

#[tokio::test]
async fn viewing_a_crashed_remote_chat_clears_attention_without_starting_it() {
    let host = Host::new().await;
    let mut row = repo::session::SessionRowDb::new_running("crashed".into());
    row.status = crate::model::SessionStatus::Crashed;
    row.agent_runtime = Some("codex".into());
    row.agent_command = Some("codex".into());
    row.agent_session_key = Some("conversation".into());
    row.stopped_at = Some(chrono::Utc::now() - chrono::Duration::seconds(1));
    {
        let conn = host.core.db.get().unwrap();
        repo::session::insert(&conn, &row).unwrap();
        repo::session_attention::record_completion(&conn, &row.id, false, 100).unwrap();
    }
    host.layout(&ulid::Ulid::new().to_string(), Some(&row.id), None)
        .await;
    let mut events = host.fixture.client.0.events.subscribe();
    host.fixture
        .client
        .follow("2".into(), 7, true)
        .await
        .unwrap();
    let before = remote_event(&mut events, "remote/overview").await;
    assert_eq!(before["overview"]["sessions"][&row.id]["status"], "error");
    assert_eq!(before["overview"]["sessions"][&row.id]["unread"], true);

    host.ok(json!({"type":"markViewed","session":row.id})).await;
    let push = remote_event(&mut events, "remote/session-status").await;
    assert_eq!(push["status"]["session"], row.id);
    assert_eq!(push["status"]["status"], "error");
    assert_eq!(push["status"]["errorAcknowledged"], true);
    assert_eq!(push["status"]["unread"], false);
    let after = host.ok(json!({"type":"overview"})).await;
    assert_eq!(after["sessions"][&row.id]["errorAcknowledged"], true);
    let saved = repo::session::get_row(&host.core.db.get().unwrap(), &row.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.status, row.status);
    assert_eq!(saved.agent_session_key, row.agent_session_key);
    assert_eq!(saved.stopped_at, row.stopped_at);
    assert!(!host.core.sessions.session_live(&row.id));
    assert!(host.runtime.spawns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn remote_layouts_reject_chat_drawers_and_preserve_mission_shell_ownership() {
    let host = Host::new().await;
    let session = host.start().await;
    let mut shells = vec![];
    for _ in 0..2 {
        shells.push(
            host.ok(json!({"type":"startShell","cwd":host.path(),"cols":80,"rows":24}))
                .await["session"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let tab = ulid::Ulid::new().to_string();
    host.layout(&tab, Some(&session), None).await;
    assert!(host.request(json!({"type":"layout","target":{"kind":"tab","id":tab},"name":"Split","panes":{"id":"p1","session":session},"shells":shells})).await.is_err());
    host.ok(json!({"type":"layout","target":{"kind":"tab","id":tab},"name":"Split","panes":{"id":"p1","session":session},"shells":[]})).await;
    let layout: Value = serde_json::from_str(
        repo::node::get(&host.core.db.get().unwrap(), &tab)
            .unwrap()
            .unwrap()
            .layout
            .as_deref()
            .unwrap(),
    )
    .unwrap();
    assert!(layout.get("drawer").is_none());
    shells.reverse();
    let drawer =
        json!({"shells":shells,"open":true,"height":456.0,"active":1,"futurePresentation":true});
    let mission=host.ok(json!({"type":"startMission","crew":"crew","title":"Drawer","cwd":host.path(),"cols":80,"rows":24})).await["mission"].as_str().unwrap().to_owned();
    let member = repo::session::list_for_mission(&host.core.db.get().unwrap(), &mission).unwrap()
        [0]
    .session
    .id
    .clone();
    host.wait_live(&member).await;
    let node = repo::node::find_by_ref(
        &host.core.db.get().unwrap(),
        repo::node::NodeType::Mission,
        &mission,
    )
    .unwrap()
    .unwrap();
    crate::ops::node::node_mission_layout_set(
        &host.core,
        &node.id,
        json!({"drawer":drawer}).to_string(),
    )
    .unwrap();
    host.ok(json!({"type":"layout","target":{"kind":"mission","id":mission},"name":"unused","panes":{"id":"member","session":member},"shells":[shells[1],shells[0]]})).await;
    let saved: Value = serde_json::from_str(
        repo::node::get(&host.core.db.get().unwrap(), &node.id)
            .unwrap()
            .unwrap()
            .layout
            .as_deref()
            .unwrap(),
    )
    .unwrap();
    let mut expected = drawer;
    expected["shells"] = json!([shells[1], shells[0]]);
    expected["active"] = json!(0);
    assert_eq!(saved, json!({"drawer":expected}));
    assert!(host.request(json!({"type":"layout","target":{"kind":"mission","id":mission},"name":"unused","panes":{"id":"member","session":member},"shells":[member]})).await.is_err());
    host.ok(json!({"type":"archive","target":{"kind":"mission","id":mission}}))
        .await;
    for shell in shells {
        assert!(repo::session::get_row(&host.core.db.get().unwrap(), &shell)
            .unwrap()
            .is_none());
    }
}

fn feed_mission(host: &Host) -> (String, runner_core::event_log::EventLog) {
    let out = crate::ops::mission::start(
        &mut host.core.db.get().unwrap(),
        host._root.path(),
        runner_core::protocol::MissionStart {
            crew_id: Some("crew".into()),
            scope: runner_core::protocol::ProjectScope::Root,
            title: "Feed fixture".into(),
            goal_override: None,
            cwd: Some(host.path()),
            worktree: None,
            started_by_session_id: None,
            no_report: false,
        },
    )
    .unwrap();
    let mission = out.mission.id;
    let path = runner_core::event_log::mission_dir(host._root.path(), Some("crew"), &mission);
    (
        mission,
        runner_core::event_log::EventLog::open(&path).unwrap(),
    )
}

#[tokio::test]
async fn feed_filters_noise_before_paging_and_advances_past_noise_only_tails() {
    let host = Host::new().await;
    let (mission, log) = feed_mission(&host);
    let mut ids = vec![];
    for i in 0..2 {
        ids.push(
            log.append(runner_core::model::EventDraft::message(
                Some("crew"),
                &mission,
                "human",
                None,
                format!("Visible {i}"),
            ))
            .unwrap()
            .id,
        );
        for signal in ["session_status", "inbox_read"] {
            log.append(runner_core::model::EventDraft::signal(
                Some("crew"),
                &mission,
                "coder",
                signal,
                json!({"prompt":"hidden-canary","state":"busy"}),
            ))
            .unwrap();
        }
    }
    let newest = host
        .ok(json!({"type":"feed","mission":mission,"limit":1}))
        .await;
    assert_eq!(newest["entries"][0]["id"], ids[1]);
    let older = host
        .ok(json!({"type":"feed","mission":mission,"limit":1,"before":newest["before"]}))
        .await;
    assert_eq!(older["entries"][0]["id"], ids[0]);
    let page = host
        .ok(json!({"type":"feed","mission":mission,"limit":2}))
        .await;
    assert_eq!(page["entries"].as_array().unwrap().len(), 2);
    assert!(!page.to_string().contains("hidden-canary"));
    let backend = DaemonCore::new(Arc::downgrade(&host.core));
    let cursor = backend.feed_cursor(&mission).unwrap();
    let mut events = host.fixture.client.0.events.subscribe();
    host.ok(json!({"type":"follow","mission":mission})).await;
    for signal in ["session_status", "inbox_read"] {
        log.append(runner_core::model::EventDraft::signal(
            Some("crew"),
            &mission,
            "coder",
            signal,
            json!({"prompt":"hidden-canary"}),
        ))
        .unwrap();
    }
    let updates = backend.feed_since(&mission, cursor).unwrap();
    assert!(updates.entries.is_empty());
    assert!(updates.cursor > cursor);
    assert!(!updates.more);
    host.core
        .events
        .emit("event/appended", &json!({"mission_id":mission}));
    host.fixture.client.overview("2".into()).await.unwrap();
    let visible = log
        .append(runner_core::model::EventDraft::message(
            Some("crew"),
            &mission,
            "human",
            None,
            "After noise",
        ))
        .unwrap();
    host.core
        .events
        .emit("event/appended", &json!({"mission_id":mission}));
    let append = remote_event(&mut events, "remote/feed").await;
    assert_eq!(append["feed"]["entries"].as_array().unwrap().len(), 1);
    assert_eq!(append["feed"]["entries"][0]["id"], visible.id);
}

#[tokio::test]
async fn a_single_append_drains_later_feeds_after_idle_noise_and_deleted_subscriptions() {
    let host = Host::new().await;
    let mut missions: Vec<_> = (0..16).map(|_| feed_mission(&host)).collect();
    missions.sort_by(|a, b| a.0.cmp(&b.0));
    for (mission, _) in &missions {
        host.ok(json!({"type":"follow","mission":mission})).await;
    }
    repo::mission::delete_many(
        &host.core.db.get().unwrap(),
        std::slice::from_ref(&missions[0].0),
    )
    .unwrap();
    missions[1]
        .1
        .append(runner_core::model::EventDraft::signal(
            Some("crew"),
            &missions[1].0,
            "coder",
            "session_status",
            json!({"state":"busy"}),
        ))
        .unwrap();
    let (mission, log) = missions.last().unwrap();
    let visible = log
        .append(runner_core::model::EventDraft::message(
            Some("crew"),
            mission,
            "human",
            None,
            "Only the final feed has visible work",
        ))
        .unwrap();
    let mut events = host.fixture.client.0.events.subscribe();
    host.core
        .events
        .emit("event/appended", &json!({"mission_id":mission}));
    let append = remote_event(&mut events, "remote/feed").await;
    assert_eq!(append["feed"]["mission"], *mission);
    assert_eq!(append["feed"]["entries"].as_array().unwrap().len(), 1);
    assert_eq!(append["feed"]["entries"][0]["id"], visible.id);
    assert_eq!(host.fixture.relay.opens.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn large_feed_pages_and_incremental_pushes_keep_the_shared_terminal_route_usable() {
    let host = Host::new().await;
    let (mission, log) = feed_mission(&host);
    let shell = host
        .ok(json!({"type":"startShell","cwd":host.path(),"cols":80,"rows":24}))
        .await["session"]
        .as_str()
        .unwrap()
        .to_owned();
    host.ok(json!({"type":"layout","target":{"kind":"tab","id":ulid::Ulid::new().to_string()},"name":"Terminal","panes":{"id":"p1","session":shell},"shells":[]})).await;
    let mut terminal = host
        .fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: shell.clone(),
            cols: 80,
            rows: 24,
            cell_width: 0,
            cell_height: 0,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    let mut events = host.fixture.client.0.events.subscribe();
    host.ok(json!({"type":"follow","mission":mission})).await;
    let mut adapter = crate::companion::Adapter::new(
        Arc::new(DaemonCore::new(Arc::downgrade(&host.core))),
        42,
        "budget probe".into(),
    )
    .unwrap();
    adapter
        .request(c::ClientMessage::Follow(c::MissionRequest {
            id: 1,
            mission: mission.clone(),
        }))
        .await
        .unwrap();
    loop {
        if let Some(bytes) = adapter.next(true).await.unwrap() {
            let c::HostMessage::Result(reply) = serde_json::from_slice(&bytes).unwrap() else {
                panic!("follow result expected")
            };
            assert_eq!(reply.id, 1);
            break;
        }
        adapter.changed().await.unwrap();
    }
    let mut ids = vec![];
    for i in 0..512 {
        let text = format!("packet-{i}: {}", "x".repeat(3072));
        ids.push(
            log.append(runner_core::model::EventDraft::message(
                Some("crew"),
                &mission,
                "human",
                None,
                text,
            ))
            .unwrap()
            .id,
        );
    }
    let huge = log
        .append(runner_core::model::EventDraft::message(
            Some("crew"),
            &mission,
            "human",
            None,
            "private-oversize-canary".repeat(60_000),
        ))
        .unwrap();
    ids.push(huge.id.clone());
    ids.push(
        log.append(runner_core::model::EventDraft::message(
            Some("crew"),
            &mission,
            "human",
            None,
            "After oversized entry",
        ))
        .unwrap()
        .id,
    );
    host.core
        .events
        .emit("event/appended", &json!({"mission_id":mission}));
    adapter.changed().await.unwrap();
    adapter.in_flight(c::MAX_MESSAGE_SIZE - 10);
    assert!(adapter.next(true).await.unwrap().is_none());
    adapter.in_flight(0);
    let mut probed = vec![];
    while probed.len() < ids.len() {
        let Some(bytes) = adapter.next(true).await.unwrap() else {
            adapter.changed().await.unwrap();
            continue;
        };
        let c::HostMessage::FeedAppended(feed) = serde_json::from_slice(&bytes).unwrap() else {
            continue;
        };
        assert!(bytes.len() <= crate::companion::feed::MAX_BATCH_BYTES);
        probed.extend(feed.entries.into_iter().map(|entry| entry.id));
    }
    assert_eq!(probed, ids);
    let mut delivered = vec![];
    let mut batches = 0;
    while delivered.len() < ids.len() {
        let append = remote_event(&mut events, "remote/feed").await;
        assert!(
            serde_json::to_vec(&append).unwrap().len() <= crate::companion::feed::MAX_BATCH_BYTES
        );
        assert!(!append.to_string().contains("private-oversize-canary"));
        for entry in append["feed"]["entries"].as_array().unwrap() {
            if entry["id"] == huge.id {
                assert_eq!(entry["signal"], "feedEntryTooLarge");
            }
            delivered.push(entry["id"].as_str().unwrap().to_owned());
        }
        batches += 1;
    }
    assert!(batches > 1);
    assert_eq!(delivered, ids);
    let mut before = Value::Null;
    let mut paged = vec![];
    loop {
        let page = host
            .ok(json!({"type":"feed","mission":mission,"before":before,"limit":500}))
            .await;
        assert!(
            serde_json::to_vec(&page).unwrap().len() <= crate::companion::feed::MAX_BATCH_BYTES
        );
        assert!(!page.to_string().contains("private-oversize-canary"));
        paged.extend(
            page["entries"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|entry| {
                    let id = entry["id"].as_str().unwrap();
                    ids.iter()
                        .any(|expected| expected == id)
                        .then(|| id.to_owned())
                }),
        );
        before = page["before"].clone();
        if before.is_null() {
            break;
        }
    }
    let mut newest_first = ids;
    newest_first.reverse();
    assert_eq!(paged, newest_first);
    host.fixture
        .client
        .viewport("2".into(), shell.clone(), 91, 31, 0, 0, true)
        .await
        .unwrap();
    host.fixture
        .client
        .input("2".into(), shell.clone(), b"still usable".to_vec())
        .await
        .unwrap();
    let tx = host
        .runtime
        .spawns
        .lock()
        .unwrap()
        .iter()
        .find(|(spec, _)| spec.session_id == shell)
        .unwrap()
        .1
        .clone()
        .unwrap();
    tx.send(RuntimeOutput::Stream(b"terminal after backlog".to_vec()))
        .unwrap();
    let output = tokio::task::spawn_blocking(move || loop {
        if let TerminalFrame::Output { bytes, .. } = terminal.frames.recv().unwrap() {
            if bytes == b"terminal after backlog" {
                break bytes;
            }
        }
    });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), output)
            .await
            .unwrap()
            .unwrap(),
        b"terminal after backlog"
    );
    host.fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(host.fixture.relay.opens.load(Ordering::Relaxed), 1);
}

fn role_request(kind: &str) -> Value {
    json!({"type":kind,"role":"role","handle":"builder","name":"Builder","runtime":"codex","command":null,"args":["--profile","work"],"workingDir":"/tmp","systemPrompt":"Build carefully.","model":"model","effort":"high","speed":"fast","permissionMode":"auto"})
}

fn assert_change_events(
    events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
    expected: &[&str],
) {
    let mut actual = Vec::new();
    while let Ok(event) = events.try_recv() {
        if matches!(event.name, "role/changed" | "crew/changed" | "slot/changed") {
            assert_eq!(event.payload, Value::Null);
            actual.push(event.name);
        }
    }
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn role_and_crew_actions_round_trip_through_the_host_operations_and_emit_events() {
    let host = Host::new().await;
    let mut events = host.core.events.subscribe();
    let created = host.ok(role_request("createRole")).await;
    let role = created["role"].as_str().unwrap();
    assert_change_events(&mut events, &["role/changed"]);
    host.core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE roles SET env_json = ?1 WHERE id = ?2",
            rusqlite::params![r#"{"API_KEY":"private-env-canary"}"#, role],
        )
        .unwrap();
    let read = host.ok(json!({"type":"role","role":role})).await;
    assert_eq!(
        read,
        json!({"id":role,"handle":"builder","name":"Builder","runtime":"codex","command":"codex","args":["--profile","work","--ask-for-approval","on-request","--sandbox","workspace-write"],"workingDir":"/tmp","systemPrompt":"Build carefully.","model":"model","effort":"high","speed":"fast","permissionMode":"auto"})
    );
    assert!(!read.to_string().contains("env"));
    let mut update = role_request("updateRole");
    update["role"] = json!(role);
    update["command"] = json!("custom-codex");
    update["handle"] = json!("cannot-rename-role");
    update["env"] = json!({"API_KEY":"must-not-store"});
    update["permissionMode"] = Value::Null;
    for field in ["workingDir", "systemPrompt", "model", "effort", "speed"] {
        update[field] = Value::Null;
    }
    assert_eq!(host.ok(update).await, Value::Null);
    assert_change_events(&mut events, &["role/changed"]);
    let read = host.ok(json!({"type":"role","role":role})).await;
    assert_eq!(read["args"], json!(["--profile", "work"]));
    assert_eq!(read["command"], "custom-codex");
    assert_eq!(read["handle"], "builder");
    assert_eq!(read["permissionMode"], "default");
    for field in ["workingDir", "systemPrompt", "model", "effort", "speed"] {
        assert!(read[field].is_null());
    }
    let stored = repo::role::get(&host.core.db.get().unwrap(), role)
        .unwrap()
        .unwrap();
    assert_eq!(stored.env["API_KEY"], "private-env-canary");
    let crew = host
        .ok(json!({"type":"createCrew","name":"Pair","conventions":"Review everything."}))
        .await["crew"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_change_events(&mut events, &["crew/changed"]);
    let first = host.ok(json!({"type":"addSlot","crew":crew,"role":role,"handle":"coder","runtime":null,"model":null})).await["slot"].as_str().unwrap().to_owned();
    assert_change_events(&mut events, &["slot/changed"]);
    let second = host.ok(json!({"type":"addSlot","crew":crew,"role":role,"handle":"reviewer","runtime":"codex","model":"slot-model"})).await["slot"].as_str().unwrap().to_owned();
    assert_change_events(&mut events, &["slot/changed"]);
    assert_eq!(host.ok(json!({"type":"updateSlot","slot":second,"handle":"critic","runtime":"codex","model":"slot-model","effort":"low","speed":"standard"})).await, Value::Null);
    assert_change_events(&mut events, &["slot/changed"]);
    host.core
        .db
        .get()
        .unwrap()
        .execute("UPDATE slots SET lead = 1 WHERE crew_id = ?1", [&crew])
        .unwrap();
    let read = host.ok(json!({"type":"crew","crew":crew})).await;
    assert_eq!(
        read,
        json!({"id":crew,"name":"Pair","conventions":"Review everything.","slots":[{"id":first,"handle":"coder","role":role,"lead":false,"runtime":null,"model":null,"effort":null,"speed":null},{"id":second,"handle":"critic","role":role,"lead":false,"runtime":"codex","model":"slot-model","effort":"low","speed":"standard"}]})
    );
    assert!(!read.to_string().contains("env"));
    assert_eq!(
        host.ok(json!({"type":"reorderSlots","crew":crew,"order":[second,first]}))
            .await,
        Value::Null
    );
    assert_change_events(&mut events, &["slot/changed"]);
    let read = host.ok(json!({"type":"crew","crew":crew})).await;
    assert_eq!(read["slots"][0]["id"], second);
    assert_eq!(read["slots"][0]["lead"], false);
    assert_eq!(read["slots"][1]["lead"], false);
    assert_eq!(host.ok(json!({"type":"updateSlot","slot":second,"handle":"critic","runtime":null,"model":null,"effort":null,"speed":null})).await, Value::Null);
    assert_change_events(&mut events, &["slot/changed"]);
    let read = host.ok(json!({"type":"crew","crew":crew})).await;
    for field in ["runtime", "model", "effort", "speed"] {
        assert!(read["slots"][0][field].is_null());
    }
    assert_eq!(
        host.ok(json!({"type":"removeSlot","slot":second})).await,
        Value::Null
    );
    assert_change_events(&mut events, &["slot/changed"]);
    let read = host.ok(json!({"type":"crew","crew":crew})).await;
    assert_eq!(read["slots"].as_array().unwrap().len(), 1);
    assert_eq!(read["slots"][0]["lead"], false);
    assert_eq!(
        host.ok(json!({"type":"updateCrew","crew":crew,"name":"Updated","conventions":null}))
            .await,
        Value::Null
    );
    assert_change_events(&mut events, &["crew/changed"]);
    let read = host.ok(json!({"type":"crew","crew":crew})).await;
    assert_eq!(read["name"], "Updated");
    assert!(read["conventions"].is_null());
    assert_eq!(
        host.ok(json!({"type":"deleteCrew","crew":crew})).await,
        Value::Null
    );
    assert_change_events(&mut events, &["crew/changed", "slot/changed"]);
    assert!(repo::slot::get(&host.core.db.get().unwrap(), &first)
        .unwrap()
        .is_none());
    assert_eq!(
        host.ok(json!({"type":"deleteRole","role":role})).await,
        Value::Null
    );
    assert_change_events(&mut events, &["role/changed"]);
    assert!(repo::role::get(&host.core.db.get().unwrap(), role)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn role_and_crew_actions_reject_invalid_fields_and_unknown_ids_without_leaking_diagnostics() {
    use crate::companion::core::Core;
    let host = Host::new().await;
    let backend = DaemonCore::new(Arc::downgrade(&host.core));
    let mut events = host.core.events.subscribe();
    let reject = |mut value: Value, code: c::ErrorCode, message: &str| {
        value["id"] = json!(7);
        let request = serde_json::from_value(value).unwrap();
        let error = Core::action(&backend, request).unwrap_err();
        assert_eq!(error.0, code);
        assert_eq!(error.1, message);
        assert!(!error.1.contains("private-canary"));
    };
    for (kind, field) in [
        ("role", "role"),
        ("crew", "crew"),
        ("updateRole", "role"),
        ("deleteRole", "role"),
        ("updateCrew", "crew"),
        ("deleteCrew", "crew"),
        ("addSlot", "crew"),
        ("updateSlot", "slot"),
        ("removeSlot", "slot"),
        ("reorderSlots", "crew"),
    ] {
        let mut value = match kind {
            "updateRole" => role_request(kind),
            "updateCrew" => json!({"type":kind,"name":"Crew"}),
            "addSlot" => json!({"type":kind,"role":"role","handle":"new"}),
            "updateSlot" => json!({"type":kind,"handle":"new"}),
            "reorderSlots" => json!({"type":kind,"order":[]}),
            _ => json!({"type":kind}),
        };
        value[field] = json!("missing-private-canary");
        let message = match field {
            "role" => "No role has that id.",
            "crew" => "No crew has that id.",
            _ => "No slot has that id.",
        };
        reject(value, c::ErrorCode::NotFound, message);
    }
    reject(
        json!({"type":"addSlot","crew":"crew","role":"missing-private-canary","handle":"new"}),
        c::ErrorCode::NotFound,
        "No role has that id.",
    );
    for kind in ["createRole", "updateRole"] {
        for (field, invalid) in [
            ("name", json!("  ")),
            ("runtime", json!("unknown-private-canary")),
            ("runtime", json!("shell")),
            ("speed", json!("unknown-private-canary")),
            ("permissionMode", json!("unknown-private-canary")),
        ] {
            let mut value = role_request(kind);
            value[field] = invalid;
            reject(
                value,
                c::ErrorCode::BadRequest,
                "The action has invalid fields.",
            );
        }
    }
    for handle in [
        "",
        "UPPER",
        "has space",
        "-prefix",
        "abcdefghijklmnopqrstuvwxyz1234567",
    ] {
        let mut value = role_request("createRole");
        value["handle"] = json!(handle);
        reject(
            value,
            c::ErrorCode::BadRequest,
            "The action has invalid fields.",
        );
        for kind in ["addSlot", "updateSlot"] {
            reject(
                json!({"type":kind,"crew":"crew","role":"role","slot":"slot","handle":handle}),
                c::ErrorCode::BadRequest,
                "The action has invalid fields.",
            );
        }
    }
    for kind in ["createCrew", "updateCrew"] {
        reject(
            json!({"type":kind,"crew":"crew","name":"  "}),
            c::ErrorCode::BadRequest,
            "The action has invalid fields.",
        );
    }
    for kind in ["addSlot", "updateSlot"] {
        for runtime in ["shell", "unknown-private-canary"] {
            reject(
                json!({"type":kind,"crew":"crew","role":"role","slot":"slot","handle":"valid","runtime":runtime}),
                c::ErrorCode::BadRequest,
                "The action has invalid fields.",
            );
        }
    }
    reject(
        json!({"type":"updateSlot","slot":"slot","handle":"valid","speed":"unknown-private-canary"}),
        c::ErrorCode::BadRequest,
        "The action has invalid fields.",
    );
    for order in [
        json!([]),
        json!(["slot", "slot"]),
        json!(["missing-private-canary"]),
    ] {
        reject(
            json!({"type":"reorderSlots","crew":"crew","order":order}),
            c::ErrorCode::BadRequest,
            "The action has invalid fields.",
        );
    }
    let mut value = role_request("createRole");
    value["handle"] = json!("coder");
    reject(
        value,
        c::ErrorCode::Failed,
        "That role handle is already in use. Choose another handle in the catalog.",
    );
    reject(
        json!({"type":"addSlot","crew":"crew","role":"role","handle":"coder"}),
        c::ErrorCode::Failed,
        "That slot handle is already in use. Choose another handle in the crew.",
    );
    let other = host
        .ok(json!({"type":"addSlot","crew":"crew","role":"role","handle":"other"}))
        .await["slot"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_change_events(&mut events, &["slot/changed"]);
    reject(
        json!({"type":"updateSlot","slot":other,"handle":"coder","runtime":"claude-code"}),
        c::ErrorCode::Failed,
        "That slot handle is already in use. Choose another handle in the crew.",
    );
    let stored = repo::slot::get(&host.core.db.get().unwrap(), &other)
        .unwrap()
        .unwrap();
    assert_eq!(stored.slot_handle, "other");
    assert_eq!(stored.runtime_override, None);
    reject(json!({"type":"deleteRole","role":"role"}), c::ErrorCode::Failed, "This role is used by crews. Remove its slots from the crews in the catalog before deleting it.");
    // An operation's other diagnostics, including supplied prompts, stay generic.
    let mut value = role_request("createRole");
    value["systemPrompt"] = json!("private-canary".repeat(2000));
    reject(
        value,
        c::ErrorCode::Failed,
        "The host could not complete the request.",
    );
    assert_change_events(&mut events, &[]);
    host.ok(json!({"type":"deleteCrew","crew":"crew"})).await;
    assert_change_events(&mut events, &["crew/changed", "slot/changed"]);
    {
        let conn = host.core.db.get().unwrap();
        let mut chat = repo::session::SessionRowDb::new_running("chat-private-canary".into());
        chat.role_id = Some("role".into());
        repo::session::insert(&conn, &chat).unwrap();
    }
    reject(
        json!({"type":"deleteRole","role":"role"}),
        c::ErrorCode::Failed,
        "This role has unarchived chats. Archive them on the host before deleting it.",
    );
    {
        let conn = host.core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET archived_at = ?1 WHERE id = 'chat-private-canary'",
            [chrono::Utc::now().to_rfc3339()],
        )
        .unwrap();
        let now = chrono::Utc::now();
        repo::mission::insert(
            &conn,
            &repo::mission::MissionRow {
                id: "mission-private-canary".into(),
                crew_id: None,
                project_id: None,
                title: "private-canary".into(),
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
        let mut member = repo::session::SessionRowDb::new_running("member-private-canary".into());
        member.role_id = Some("role".into());
        member.mission_id = Some("mission-private-canary".into());
        repo::session::insert(&conn, &member).unwrap();
    }
    reject(
        json!({"type":"deleteRole","role":"role"}),
        c::ErrorCode::Failed,
        "This role is used by unarchived missions. Archive them on the host before deleting it.",
    );
    assert_change_events(&mut events, &[]);
}

#[tokio::test]
async fn role_permission_modes_match_the_desktop_inference_and_preserve_sent_args_on_null_update() {
    let host = Host::new().await;
    for (runtime, args, mode) in [
        (
            "claude-code",
            json!(["--permission-mode", "acceptEdits"]),
            json!("acceptEdits"),
        ),
        (
            "codex",
            json!([
                "--ask-for-approval",
                "never",
                "--sandbox",
                "workspace-write"
            ]),
            json!("bypass"),
        ),
        (
            "trae",
            json!(["--permission-mode", "auto"]),
            json!("default"),
        ),
        ("pi", json!([]), Value::Null),
    ] {
        let mut update = role_request("updateRole");
        update["runtime"] = json!(runtime);
        update["args"] = args.clone();
        update["permissionMode"] = Value::Null;
        host.ok(update).await;
        let read = host.ok(json!({"type":"role","role":"role"})).await;
        assert_eq!(read["permissionMode"], mode, "{runtime}");
        assert_eq!(read["args"], args);
        assert_eq!(
            read["command"],
            crate::model::Runtime::parse(runtime)
                .unwrap()
                .command()
                .unwrap()
        );
    }
    let mut update = role_request("updateRole");
    update["permissionMode"] = json!("bypass");
    host.ok(update).await;
    assert_eq!(
        host.ok(json!({"type":"role","role":"role"})).await["permissionMode"],
        "bypass"
    );
    let mut create = role_request("createRole");
    create["permissionMode"] = Value::Null;
    create["args"] = json!([
        "--ask-for-approval",
        "never",
        "--sandbox",
        "workspace-write"
    ]);
    let id = host.ok(create).await["role"].as_str().unwrap().to_owned();
    let read = host.ok(json!({"type":"role","role":id})).await;
    assert_eq!(read["permissionMode"], "default");
    assert_eq!(read["args"], json!([]));
}

#[tokio::test]
async fn usage_is_forwarded_with_the_negotiated_features() {
    let host = Host::new().await;
    let result = host
        .fixture
        .client
        .request(
            "2".into(),
            serde_json::from_value(json!({"type":"usage","id":1,"popover":true})).unwrap(),
        )
        .await
        .unwrap();
    assert!(result.features.iter().any(|feature| feature == "usage"));
    let usage: c::Usage = serde_json::from_value(result.result).unwrap();
    assert!(usage.agents.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn remote_launch_refusal_keeps_the_typed_runtime_version_gate() {
    use std::os::unix::fs::PermissionsExt;
    let host = Host::new().await;
    crate::test_support::isolate_runtime_path(&host.core, None);
    let executable = host._root.path().join("codex-fixture");
    std::fs::write(&executable, "#!/bin/sh\necho 'codex-cli 0.147.0'\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    crate::db::set_runtime_override(&host.core.db, "codex", executable.to_str()).unwrap();
    host.core
        .runtime_discovery
        .write()
        .unwrap()
        .versions
        .set_installed(
            runner_core::protocol::Runtime::Codex,
            executable.to_str().unwrap(),
            Some("0.147.0"),
        );
    let request = c::ClientMessage::decode(&serde_json::to_vec(&json!({"type":"startChat","id":1,"runtime":"codex","cwd":host.path(),"cols":80,"rows":24})).unwrap()).unwrap();
    let error = host
        .fixture
        .client
        .request("2".into(), request)
        .await
        .unwrap_err();
    let gate = error
        .version_gate
        .expect("remote refusal lost its typed recovery details");
    assert_eq!(gate.runtime, runner_core::protocol::Runtime::Codex);
    assert_eq!(gate.installed_version, "0.147.0");
    assert_eq!(gate.min_version, "0.164.0");
    assert!(error.message.contains("Settings → Agents"));

    let mission = {
        let mut conn = host.core.db.get().unwrap();
        let mission = crate::ops::mission::start(
            &mut conn,
            &host.core.app_data_dir,
            runner_core::protocol::StartMissionInput {
                crew_id: Some("crew".into()),
                project_id: None,
                title: "Old Codex mission".into(),
                goal_override: None,
                cwd: Some(host.path()),
                worktree: None,
                started_by_session_id: None,
                no_report: false,
            },
        )
        .unwrap()
        .mission;
        let role = crate::ops::role::get(&conn, "role").unwrap();
        let mut row = crate::test_support::test_session_row(
            "old-codex",
            crate::model::SessionStatus::Stopped,
        );
        row.mission_id = Some(mission.id.clone());
        row.role_id = Some("role".into());
        row.slot_id = Some("slot".into());
        row.agent_runtime = Some("codex".into());
        row.agent_command = Some("codex".into());
        row.launch_definition = Some(crate::session::launch_definition::from_effective(&role));
        crate::test_support::insert_session_row(&conn, &row).unwrap();
        mission
    };
    let local = crate::daemon::InProcessTransport::client(host.core.as_ref().clone());
    assert_eq!(
        local
            .mission_resume(&mission.id)
            .unwrap_err()
            .version_gate
            .unwrap()
            .installed_version,
        "0.147.0"
    );
    let request = c::ClientMessage::decode(
        &serde_json::to_vec(
            &json!({"type":"resumeMission","id":2,"mission":mission.id,"cols":80,"rows":24}),
        )
        .unwrap(),
    )
    .unwrap();
    let error = host
        .fixture
        .client
        .request("2".into(), request)
        .await
        .unwrap_err();
    assert_eq!(error.version_gate.unwrap().min_version, "0.164.0");
}

#[tokio::test]
async fn remote_mission_link_and_unlink_apply_host_rules_and_update_the_overview() {
    let host = Host::new().await;
    let mut events = host.core.events.subscribe();
    let project = host
        .ok(json!({"type":"createProject","name":"Other","path":host.path()}))
        .await["project"]
        .as_str()
        .unwrap()
        .to_owned();
    let chat = host.start().await;
    host.wait_live(&chat).await;
    let second_chat = host.start().await;
    host.wait_live(&second_chat).await;
    let archived_chat = host.start().await;
    host.ok(json!({"type":"stop","session":archived_chat}))
        .await;
    host.ok(json!({"type":"archive","target":{"kind":"session","id":archived_chat}}))
        .await;
    let shell = host
        .ok(json!({"type":"startShell","cwd":host.path(),"cols":80,"rows":24}))
        .await["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let other_project_chat = host
        .ok(json!({
            "type":"startChat",
            "runtime":"codex",
            "project":project,
            "cwd":host.path(),
            "cols":80,
            "rows":24
        }))
        .await["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let tab = ulid::Ulid::new().to_string();
    host.layout(&tab, Some(&chat), None).await;
    let second_tab = ulid::Ulid::new().to_string();
    host.layout(&second_tab, Some(&second_chat), None).await;

    let mission = host
        .ok(json!({
            "type":"startMission",
            "crew":"crew",
            "title":"Linkable mission",
            "cwd":host.path(),
            "cols":80,
            "rows":24
        }))
        .await["mission"]
        .as_str()
        .unwrap()
        .to_owned();
    let overview = host.fixture.client.overview("2".into()).await.unwrap();
    let member_session = overview.missions[0].members[0].session.clone();
    assert_eq!(overview.missions[0].linked_chat, None);

    // Drain prior events before checking link/unlink emissions.
    while events.try_recv().is_ok() {}

    let link_reply = tokio::time::timeout(
        Duration::from_secs(5),
        host.fixture.client.request(
            "2".into(),
            c::ClientMessage::decode(
                &serde_json::to_vec(&json!({
                    "type":"linkMission",
                    "id":1,
                    "mission":mission,
                    "session":chat
                }))
                .unwrap(),
            )
            .unwrap(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(link_reply.features.iter().any(|f| f == "linkMission"));
    assert!(link_reply.features.iter().any(|f| f == "unlinkMission"));
    assert_eq!(link_reply.result, Value::Null);

    let mut saw_mission_changed = false;
    while let Ok(event) = events.try_recv() {
        if event.name == "mission/changed" {
            saw_mission_changed = true;
        }
    }
    assert!(saw_mission_changed, "linkMission must emit mission/changed");

    let overview = host.fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(
        overview.missions[0].linked_chat,
        Some(c::LinkedChat {
            session_id: chat.clone(),
            title: overview.sessions[&chat].title.clone(),
            archived: false,
            reports: true,
        })
    );

    // Move link to a second direct agent chat in the same scope.
    assert_eq!(
        host.ok(json!({"type":"linkMission","mission":mission,"session":second_chat}))
            .await,
        Value::Null
    );
    let overview = host.fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(
        overview.missions[0]
            .linked_chat
            .as_ref()
            .map(|c| c.session_id.as_str()),
        Some(second_chat.as_str())
    );

    // Reject non-linkable targets without changing the existing link.
    for target in [
        archived_chat.as_str(),
        shell.as_str(),
        member_session.as_str(),
        other_project_chat.as_str(),
        "missing-chat-canary",
    ] {
        let error = host
            .request(json!({"type":"linkMission","mission":mission,"session":target}))
            .await
            .unwrap_err();
        assert_eq!(
            error, "The remote computer refused the request.",
            "{target}"
        );
        assert!(!error.contains("missing-chat-canary"));
        let stored = crate::ops::mission::get(&host.core.db.get().unwrap(), &mission).unwrap();
        assert_eq!(
            stored.linked_chat.map(|c| c.session_id),
            Some(second_chat.clone()),
            "{target}"
        );
    }

    // Unlink clears the link and keeps the mission unarchived.
    while events.try_recv().is_ok() {}
    assert_eq!(
        host.ok(json!({"type":"unlinkMission","mission":mission}))
            .await,
        Value::Null
    );
    let mut saw_unlink_changed = false;
    while let Ok(event) = events.try_recv() {
        if event.name == "mission/changed" {
            saw_unlink_changed = true;
        }
    }
    assert!(
        saw_unlink_changed,
        "unlinkMission must emit mission/changed"
    );
    let overview = host.fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(overview.missions.len(), 1);
    assert_eq!(overview.missions[0].linked_chat, None);

    let stored = crate::ops::mission::get(&host.core.db.get().unwrap(), &mission).unwrap();
    assert!(stored.archived_at.is_none());
    assert_eq!(stored.linked_chat, None);
}

#[tokio::test]
async fn claim_control_uses_if_free_and_never_steals_when_host_or_other_browser_wins_the_race() {
    let host = Host::new().await;
    let session = host.start().await;
    host.wait_live(&session).await;
    let mut attachment = host
        .fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: session.clone(),
            cols: 80,
            rows: 24,
            cell_width: 0,
            cell_height: 0,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(attachment.snapshot.controller, TerminalController::Desktop);

    for winner in ["desktop", "browser", "free"] {
        host.core
            .sessions
            .browser_resize(
                &session,
                77,
                "Transient",
                90,
                25,
                0,
                0,
                true,
                false,
                &host.core.db,
            )
            .unwrap();
        host.core.sessions.release_browser(&session, 77);
        loop {
            let (next, frame) = receive_terminal(attachment).await;
            attachment = next;
            if matches!(
                frame,
                TerminalFrame::Resized {
                    controller: TerminalController::None,
                    ..
                }
            ) {
                break;
            }
        }

        let writer = host.fixture.relay.writer.clone();
        writer.blocked.store(true, Ordering::Release);
        let client = host.fixture.client.clone();
        let target = session.clone();
        let claiming = tokio::spawn(async move {
            client
                .claim_control("2".into(), target, 132, 43, 0, 0)
                .await
        });
        writer.entered.notified().await;

        match winner {
            "desktop" => {
                host.core
                    .sessions
                    .take_back_terminal(&session, 100, 30, 0, 0, &host.core.db)
                    .unwrap();
            }
            "browser" => {
                host.core
                    .sessions
                    .browser_resize(
                        &session,
                        99,
                        "Other laptop",
                        104,
                        32,
                        0,
                        0,
                        true,
                        false,
                        &host.core.db,
                    )
                    .unwrap();
            }
            "free" => {}
            _ => unreachable!(),
        }

        writer.blocked.store(false, Ordering::Release);
        writer.waker.wake();
        claiming.await.unwrap().unwrap();

        loop {
            let (next, frame) = receive_terminal(attachment).await;
            attachment = next;
            if matches!(frame, TerminalFrame::Resync) {
                break;
            }
        }
        let refreshed = host
            .fixture
            .client
            .attach(RemoteTerminal {
                computer: "2".into(),
                session: session.clone(),
                cols: 132,
                rows: 43,
                cell_width: 0,
                cell_height: 0,
                take_control: false,
                passive: false,
            })
            .await
            .unwrap();
        drop(attachment);
        attachment = refreshed;

        let host_size = host.core.sessions.terminal_model(&session).unwrap().size();
        let host_controller = host.core.sessions.browser_controller(&session, 1);
        match winner {
            "desktop" => {
                assert_eq!(host_size, (100, 30));
                assert_eq!(host_controller, c::Controller::Desktop);
                assert_eq!(
                    (attachment.snapshot.cols, attachment.snapshot.rows),
                    (100, 30)
                );
                assert_eq!(
                    attachment.snapshot.controller,
                    TerminalController::HostDesktop
                );
            }
            "browser" => {
                assert_eq!(host_size, (104, 32));
                assert_eq!(
                    host_controller,
                    c::Controller::Browser {
                        name: "Other laptop".into(),
                    }
                );
                assert_eq!(
                    (attachment.snapshot.cols, attachment.snapshot.rows),
                    (104, 32)
                );
                assert_eq!(
                    attachment.snapshot.controller,
                    TerminalController::Browser {
                        channel: 0,
                        name: "Other laptop".into(),
                    }
                );
            }
            "free" => {
                assert_eq!(host_size, (132, 43));
                assert_eq!(host_controller, c::Controller::You);
                assert_eq!(
                    (attachment.snapshot.cols, attachment.snapshot.rows),
                    (132, 43)
                );
                assert_eq!(attachment.snapshot.controller, TerminalController::Desktop);
            }
            _ => unreachable!(),
        }
    }
    crate::ops::session::session_stop(&host.core, &session).unwrap();
}

#[tokio::test]
async fn remote_mission_role_add_remove_and_rejections_preserve_allowlisted_messages() {
    for rejection in crate::error::RoleRejection::ALL {
        let expected = rejection.companion_message();
        assert_eq!(
            super::route::request_error(&c::ErrorMessage {
                id: Some(1),
                code: c::ErrorCode::Failed,
                message: expected.into(),
                versions: None,
                version_gate: None,
                worktree_error: None,
            }),
            expected
        );
    }
    assert_eq!(
        super::route::request_error(&c::ErrorMessage {
            id: Some(1),
            code: c::ErrorCode::Failed,
            message: "arbitrary /host/path error".into(),
            versions: None,
            version_gate: None,
            worktree_error: None,
        }),
        "The remote computer refused the request."
    );

    let host = Host::new().await;
    let mission = host
        .ok(json!({
            "type":"startMission",
            "crew":"crew",
            "title":"Remote roles mission",
            "cwd":host.path(),
            "cols":80,
            "rows":24
        }))
        .await["mission"]
        .as_str()
        .unwrap()
        .to_owned();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while host.core.sessions.has_pending_mission_spawns(&mission)
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Add a worker remotely with an explicit handle.
    let added = host
        .ok(json!({
            "type":"addMissionRole",
            "mission":mission,
            "role":"role",
            "handle":"rmr-dup",
            "cols":100,
            "rows":30
        }))
        .await;
    assert_eq!(added["mission"], mission);
    assert_eq!(added["handle"], "rmr-dup");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while host.core.sessions.has_pending_mission_spawns(&mission)
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Duplicate handle reaches the viewer with the exact mapped host message (not the generic fallback).
    let dup_error = host
        .request(json!({
            "type":"addMissionRole",
            "mission":mission,
            "role":"role",
            "handle":"rmr-dup",
            "cols":100,
            "rows":30
        }))
        .await
        .unwrap_err();
    assert_eq!(dup_error, "That handle is already in use in this mission.");

    // Removing a missing handle returns the exact NotInMission message.
    let missing_error = host
        .request(json!({
            "type":"removeMissionRole",
            "mission":mission,
            "handle":"no-such-role"
        }))
        .await
        .unwrap_err();
    assert_eq!(missing_error, "That role is not in this mission.");

    // Removing @rmr-dup succeeds, populates Overview.removedHandles, and guards re-add / re-remove.
    let removed = host
        .ok(json!({
            "type":"removeMissionRole",
            "mission":mission,
            "handle":"rmr-dup"
        }))
        .await;
    assert_eq!(removed["handle"], "rmr-dup");
    let overview = host.fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(overview.missions[0].removed_handles, vec!["rmr-dup"]);

    let reuse_error = host
        .request(json!({
            "type":"addMissionRole",
            "mission":mission,
            "role":"role",
            "handle":"rmr-dup",
            "cols":100,
            "rows":30
        }))
        .await
        .unwrap_err();
    assert_eq!(
        reuse_error,
        "That handle was already removed from this mission; choose another handle."
    );

    let already_removed_error = host
        .request(json!({
            "type":"removeMissionRole",
            "mission":mission,
            "handle":"rmr-dup"
        }))
        .await
        .unwrap_err();
    assert_eq!(
        already_removed_error,
        "That role was already removed from this mission."
    );

    // Archiving/stopping the mission surfaces NotRunning verbatim on add.
    host.core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE missions SET status='completed' WHERE id=?1",
            rusqlite::params![&mission],
        )
        .unwrap();
    let stopped_error = host
        .request(json!({
            "type":"addMissionRole",
            "mission":mission,
            "role":"role",
            "handle":"after-stop",
            "cols":100,
            "rows":30
        }))
        .await
        .unwrap_err();
    assert_eq!(stopped_error, "The mission is not running.");
}

#[tokio::test]
async fn remote_terminal_attach_viewport_take_control_and_claim_carry_cell_size() {
    use runner_terminal::kitty::CellSize;

    let host = Host::new().await;
    let session = host.start().await;
    host.wait_live(&session).await;

    let mut attachment = host
        .fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: session.clone(),
            cols: 100,
            rows: 30,
            cell_width: 18,
            cell_height: 36,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(
        (
            attachment.snapshot.cols,
            attachment.snapshot.rows,
            attachment.snapshot.cell_width,
            attachment.snapshot.cell_height
        ),
        (100, 30, 18, 36)
    );
    assert_eq!(
        host.core
            .sessions
            .terminal_model(&session)
            .unwrap()
            .cell_size(),
        CellSize {
            width: 18,
            height: 36
        }
    );

    host.fixture
        .client
        .viewport("2".into(), session.clone(), 110, 35, 20, 40, false)
        .await
        .unwrap();
    let (next, frame) = receive_terminal(attachment).await;
    attachment = next;
    assert!(matches!(
        frame,
        TerminalFrame::Resized {
            cols: 110,
            rows: 35,
            cell_width: 20,
            cell_height: 40,
            ..
        }
    ));
    assert_eq!(
        host.core
            .sessions
            .terminal_model(&session)
            .unwrap()
            .cell_size(),
        CellSize {
            width: 20,
            height: 40
        }
    );

    // Zero cell size on take_control preserves current cell size.
    host.fixture
        .client
        .viewport("2".into(), session.clone(), 112, 36, 0, 0, true)
        .await
        .unwrap();
    let (next, frame) = receive_terminal(attachment).await;
    attachment = next;
    assert!(matches!(
        frame,
        TerminalFrame::Resized {
            cols: 112,
            rows: 36,
            cell_width: 20,
            cell_height: 40,
            ..
        }
    ));

    // IfFree claim_control with (0, 0) preserves host's cell size instead of overwriting with stale cache.
    host.core
        .sessions
        .browser_resize(
            &session,
            77,
            "Transient",
            90,
            25,
            14,
            28,
            true,
            false,
            &host.core.db,
        )
        .unwrap();
    host.core.sessions.release_browser(&session, 77);
    loop {
        let (next, frame) = receive_terminal(attachment).await;
        attachment = next;
        if matches!(
            frame,
            TerminalFrame::Resized {
                controller: TerminalController::None,
                cell_width: 14,
                cell_height: 28,
                ..
            }
        ) {
            break;
        }
    }
    host.fixture
        .client
        .claim_control("2".into(), session.clone(), 114, 34, 0, 0)
        .await
        .unwrap();
    assert_eq!(
        host.core
            .sessions
            .terminal_model(&session)
            .unwrap()
            .cell_size(),
        CellSize {
            width: 14,
            height: 28
        }
    );
    let (next, frame) = receive_terminal(attachment).await;
    assert!(matches!(frame, TerminalFrame::Resync));
    drop(next);
    attachment = host
        .fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: session.clone(),
            cols: 114,
            rows: 34,
            cell_width: 0,
            cell_height: 0,
            take_control: false,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(
        (
            attachment.snapshot.cell_width,
            attachment.snapshot.cell_height
        ),
        (14, 28)
    );

    // Explicit non-zero cell size on claim_control updates host cell size.
    host.fixture
        .client
        .claim_control("2".into(), session.clone(), 120, 40, 22, 44)
        .await
        .unwrap();
    let (next, frame) = receive_terminal(attachment).await;
    attachment = next;
    assert!(matches!(
        frame,
        TerminalFrame::Resized {
            cols: 120,
            rows: 40,
            cell_width: 22,
            cell_height: 44,
            ..
        }
    ));
    assert_eq!(
        host.core
            .sessions
            .terminal_model(&session)
            .unwrap()
            .cell_size(),
        CellSize {
            width: 22,
            height: 44
        }
    );
    drop(attachment);
}

fn git_in(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("git command");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn init_remote_test_repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("apps/web")).unwrap();
    git_in(dir, &["init", "-q", "-b", "main"]);
    git_in(dir, &["config", "user.name", "Runner Test"]);
    git_in(dir, &["config", "user.email", "test@runner.local"]);
    std::fs::write(dir.join("README.md"), "remote\n").unwrap();
    std::fs::write(dir.join("apps/web/index.ts"), "export {};\n").unwrap();
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "-q", "-m", "initial"]);
}

#[tokio::test]
async fn remote_worktree_mixed_version_partial_capabilities_and_downgrade_refuse_before_host() {
    const WORKTREE_FEATURES: &[&str] = &[
        "worktreeCheckout",
        "worktreeList",
        "worktreeBranches",
        "worktreeCheck",
        "worktreeStart",
        "worktreeArchivePreview",
        "worktreeRemove",
        "worktreeRestore",
    ];
    let legacy_features: Vec<&'static str> = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| !WORKTREE_FEATURES.contains(f))
        .collect();

    // 1. Older host without worktree features: legacy start works, worktree start/remove/restore
    //    are refused by the sending route BEFORE reaching the host.
    let legacy_host = Host::with_features(&legacy_features).await;
    let repo = legacy_host._root.path().join("repo");
    init_remote_test_repo(&repo);
    let wt = repo.join(".worktrees/feat-keep");
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/keep",
            &wt.to_string_lossy(),
        ],
    );

    let err = legacy_host
        .request_raw(json!({
            "type": "startChat",
            "role": "role",
            "runtime": null,
            "model": null,
            "effort": null,
            "speed": null,
            "project": null,
            "cwd": repo.to_string_lossy(),
            "worktree": {"branch": "feat/blocked"},
            "cols": 80,
            "rows": 24
        }))
        .await
        .unwrap_err();
    assert_eq!(err.message, super::route::WORKTREE_UNSUPPORTED_ERROR);
    assert!(
        legacy_host.runtime.spawns.lock().unwrap().is_empty(),
        "unsupported worktreeStart must never start a chat in the original folder"
    );
    assert!(!repo.join(".worktrees/feat-blocked").exists());

    let remove_err = legacy_host
        .request_raw(json!({
            "type": "worktreeRemove",
            "mainCheckout": repo.to_string_lossy(),
            "path": wt.to_string_lossy(),
            "branch": "feat/keep"
        }))
        .await
        .unwrap_err();
    assert_eq!(remove_err.message, super::route::WORKTREE_UNSUPPORTED_ERROR);
    assert!(wt.exists(), "unsupported worktreeRemove must never delete");

    // Legacy start without worktree still succeeds on the older host.
    let legacy_session = legacy_host
        .ok(json!({
            "type": "startChat",
            "role": "role",
            "runtime": null,
            "model": null,
            "effort": null,
            "speed": null,
            "project": null,
            "cwd": repo.to_string_lossy(),
            "cols": 80,
            "rows": 24
        }))
        .await["session"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!legacy_session.is_empty());

    // 2. Partial capabilities: host advertises checkout + list + preview, but NOT worktreeStart/Remove/Restore.
    let partial_features: Vec<&'static str> = legacy_features
        .iter()
        .copied()
        .chain(["worktreeCheckout", "worktreeList", "worktreeArchivePreview"])
        .collect();
    let partial_host = Host::with_features(&partial_features).await;
    let partial_repo = partial_host._root.path().join("repo");
    init_remote_test_repo(&partial_repo);
    assert!(partial_host
        .request_raw(json!({"type": "worktreeCheckout", "cwd": partial_repo.to_string_lossy()}))
        .await
        .is_ok());
    assert!(partial_host
        .request_raw(json!({"type": "worktreeBranches", "cwd": partial_repo.to_string_lossy()}))
        .await
        .is_err());
    assert!(partial_host
        .request_raw(json!({
            "type": "startShell",
            "project": null,
            "cwd": partial_repo.to_string_lossy(),
            "worktree": {"branch": "feat/partial"},
            "cols": 80,
            "rows": 24
        }))
        .await
        .is_err());
    assert!(partial_host.runtime.spawns.lock().unwrap().is_empty());

    // 3. Downgrade between selection and send: capable host downgrades across reconnect, then
    //    sending a pre-selected worktree start / restore fails before enqueue with zero host mutation.
    let host = Host::new().await;
    let d_repo = host._root.path().join("repo");
    init_remote_test_repo(&d_repo);
    let check_ok = host
        .ok(json!({
            "type": "worktreeCheck",
            "cwd": d_repo.to_string_lossy(),
            "branch": "feat/after-downgrade"
        }))
        .await;
    assert_eq!(check_ok["status"], "newBranch");

    // Host downgrades to pre-#1414 features and drops the active route; client reconnects.
    let mut events = host.fixture.client.0.events.subscribe();
    host.fixture.set_features(legacy_features.clone()).await;
    host.fixture.drop_route().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = events.recv().await.unwrap();
            if ev.name == "remote/connection" {
                break;
            }
        }
    })
    .await
    .expect("client must observe dropped route");
    // Reconnect on the downgraded route (ordinary overview succeeds with legacy features).
    host.fixture.client.overview("2".into()).await.unwrap();

    // Sending the already-chosen worktreeStart fails at the route without creating anything on host!
    let downgraded_err = host
        .request_raw(json!({
            "type": "startChat",
            "role": "role",
            "runtime": null,
            "model": null,
            "effort": null,
            "speed": null,
            "project": null,
            "cwd": d_repo.to_string_lossy(),
            "worktree": {"branch": "feat/after-downgrade"},
            "cols": 80,
            "rows": 24
        }))
        .await
        .unwrap_err();
    assert_eq!(
        downgraded_err.message,
        super::route::WORKTREE_UNSUPPORTED_ERROR
    );
    assert!(host.runtime.spawns.lock().unwrap().is_empty());
    assert!(!d_repo.join(".worktrees/feat-after-downgrade").exists());

    // Also restoreInMain: true is refused after downgrade without mutating host DB.
    let downgraded_restore = host
        .request_raw(json!({
            "type": "resume",
            "session": "missing-session",
            "cols": 80,
            "rows": 24,
            "restoreInMain": true
        }))
        .await
        .unwrap_err();
    assert_eq!(
        downgraded_restore.message,
        super::route::WORKTREE_UNSUPPORTED_ERROR
    );
}

#[tokio::test]
async fn remote_worktree_typed_errors_and_whole_mission_failures_propagate_end_to_end() {
    use runner_core::protocol::{WorktreeError, WorktreeErrorKind};

    let host = Host::new().await;
    let repo = host._root.path().join("repo");
    init_remote_test_repo(&repo);
    let project = host
        .ok(json!({
            "type": "createProject",
            "name": "WT Repo",
            "path": repo.to_string_lossy()
        }))
        .await["project"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Dirty & staleTarget removal errors preserve typed WorktreeError without raw git stderr.
    let wt_dirty = repo.join(".worktrees/feat-dirty");
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/dirty",
            &wt_dirty.to_string_lossy(),
        ],
    );
    std::fs::write(wt_dirty.join("mod.txt"), "dirty\n").unwrap();

    let norm_repo = runner_core::app_paths::normalize_checkout_path(&repo);
    let norm_wt_dirty = runner_core::app_paths::normalize_checkout_path(&wt_dirty);
    let dirty_err = host
        .request_raw(json!({
            "type": "worktreeRemove",
            "mainCheckout": norm_repo.to_string_lossy(),
            "path": norm_wt_dirty.to_string_lossy(),
            "branch": "feat/dirty"
        }))
        .await
        .unwrap_err();
    assert_eq!(dirty_err.worktree_error(), Some(&WorktreeError::dirty()));
    assert!(!dirty_err.message.contains("fatal:"));
    assert!(wt_dirty.exists());

    let stale_err = host
        .request_raw(json!({
            "type": "worktreeRemove",
            "mainCheckout": norm_repo.to_string_lossy(),
            "path": norm_wt_dirty.to_string_lossy(),
            "branch": "feat/other"
        }))
        .await
        .unwrap_err();
    assert_eq!(
        stale_err.worktree_error(),
        Some(&WorktreeError::stale_target())
    );
    assert!(wt_dirty.exists());

    // 2. Ambiguous branch resume error preserves candidateBranches end-to-end over Companion!
    let wt_ambig = repo.join(".worktrees/feat-a-b");
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/a-b",
            &wt_ambig.to_string_lossy(),
        ],
    );
    git_in(&repo, &["branch", "feat/a/b"]);
    git_in(&repo, &["worktree", "remove", &wt_ambig.to_string_lossy()]);
    {
        let conn = host.core.db.get().unwrap();
        let mut row = crate::test_support::test_session_row(
            "remote-ambig-chat",
            crate::model::SessionStatus::Stopped,
        );
        row.role_id = Some("role".into());
        row.project_id = Some(project.clone());
        row.cwd = Some(wt_ambig.to_string_lossy().into_owned());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }
    let ambig_err = host
        .request_raw(json!({
            "type": "resume",
            "session": "remote-ambig-chat",
            "cols": 80,
            "rows": 24
        }))
        .await
        .unwrap_err();
    let wt_err = ambig_err.worktree_error().expect("typed worktreeError");
    assert_eq!(wt_err.kind, WorktreeErrorKind::BranchAmbiguous);
    assert!(wt_err.candidate_branches.contains(&"feat/a-b".to_owned()));
    assert!(wt_err.candidate_branches.contains(&"feat/a/b".to_owned()));

    // 3. Whole-mission resume preserves typed branchGone + checkoutReappeared + restoreInMain!
    let wt_m = repo.join(".worktrees/feat-mission");
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/mission",
            &wt_m.to_string_lossy(),
        ],
    );
    git_in(&repo, &["worktree", "remove", &wt_m.to_string_lossy()]);
    git_in(&repo, &["branch", "-D", "feat/mission"]);
    {
        let conn = host.core.db.get().unwrap();
        conn.execute(
            "INSERT INTO missions(id,crew_id,project_id,title,status,cwd,started_at)
             VALUES ('m-remote-wt','crew',?1,'Remote WT','running',?2,'2026-11-17T00:00:00Z')",
            [project.as_str(), wt_m.to_string_lossy().as_ref()],
        )
        .unwrap();
        let mut s = crate::test_support::test_session_row(
            "ms-remote-1",
            crate::model::SessionStatus::Stopped,
        );
        s.mission_id = Some("m-remote-wt".into());
        s.slot_id = Some("slot".into());
        s.role_id = Some("role".into());
        s.project_id = Some(project.clone());
        s.cwd = Some(wt_m.to_string_lossy().into_owned());
        crate::test_support::insert_session_row(&conn, &s).unwrap();
    }
    let m_err = host
        .request_raw(json!({
            "type": "resumeMission",
            "mission": "m-remote-wt",
            "cols": 80,
            "rows": 24
        }))
        .await
        .unwrap_err();
    assert_eq!(m_err.worktree_error(), Some(&WorktreeError::branch_gone()));

    // Recreate the worktree on disk -> restoreInMain: true refuses with CheckoutReappeared!
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/mission",
            &wt_m.to_string_lossy(),
        ],
    );
    let reappeared = host
        .request_raw(json!({
            "type": "resumeMission",
            "mission": "m-remote-wt",
            "cols": 80,
            "rows": 24,
            "restoreInMain": true
        }))
        .await
        .unwrap_err();
    assert_eq!(
        reappeared.worktree_error(),
        Some(&WorktreeError::checkout_reappeared())
    );
    // Remove again + delete branch -> restoreInMain: true succeeds and relocates to main!
    git_in(&repo, &["worktree", "remove", &wt_m.to_string_lossy()]);
    git_in(&repo, &["branch", "-D", "feat/mission"]);
    let restored = host
        .ok(json!({
            "type": "resumeMission",
            "mission": "m-remote-wt",
            "cols": 80,
            "rows": 24,
            "restoreInMain": true
        }))
        .await;
    assert_eq!(restored["sessions"], json!(["ms-remote-1"]));
}

#[tokio::test]
async fn disconnect_during_worktree_remove_does_not_replay_write_on_reconnect() {
    let host = Host::new().await;
    let repo = host._root.path().join("repo");
    init_remote_test_repo(&repo);
    let wt = repo.join(".worktrees/feat-drop");
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/drop",
            &wt.to_string_lossy(),
        ],
    );

    // Block the writer so the client queues `worktreeRemove`, then drop the route before delivery.
    let writer = host.fixture.relay.writer.clone();
    writer.blocked.store(true, Ordering::Release);
    let client = host.fixture.client.clone();
    let norm_repo = runner_core::app_paths::normalize_checkout_path(&repo);
    let norm_wt = runner_core::app_paths::normalize_checkout_path(&wt);
    let req = c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeRemove {
        id: 0,
        main_checkout: norm_repo.to_string_lossy().into_owned(),
        path: norm_wt.to_string_lossy().into_owned(),
        branch: Some("feat/drop".into()),
        commit: None,
    }));
    let pending = tokio::spawn(async move { client.request("2".into(), req).await });
    writer.entered.notified().await;
    host.fixture.drop_route().await;
    writer.blocked.store(false, Ordering::Release);
    writer.waker.wake();

    let err = pending.await.unwrap().unwrap_err();
    assert!(
        err.message.contains("dropped") || err.message.contains("closed"),
        "expected drop error, got: {}",
        err.message
    );
    // Wait for reconnect and confirm a read succeeds while the dropped write was NEVER replayed!
    let check = host
        .ok(json!({
            "type": "worktreeCheckout",
            "cwd": wt.to_string_lossy()
        }))
        .await;
    assert_eq!(check["checkout"]["status"], "git");
    assert!(
        wt.exists(),
        "dropped worktreeRemove write must never replay on reconnect"
    );
}

#[tokio::test]
async fn worktree_remove_requires_both_preview_and_remove_capabilities_at_route_level() {
    for omitted in ["worktreeArchivePreview", "worktreeRemove"] {
        let features: Vec<&'static str> = crate::companion::FEATURES
            .iter()
            .copied()
            .filter(|f| *f != omitted)
            .collect();
        let host = Host::with_features(&features).await;
        let err = host
            .request_raw(json!({
                "type": "worktreeRemove",
                "mainCheckout": "/tmp/repo",
                "path": "/tmp/repo/.worktrees/feat-a",
                "branch": "feat/a"
            }))
            .await
            .unwrap_err();
        assert!(
            err.message.to_lowercase().contains("update")
                || err.message.to_lowercase().contains("support")
                || err.message.to_lowercase().contains("unavailable"),
            "omitting {omitted} must block worktreeRemove before send: {}",
            err.message
        );
    }
}

#[tokio::test]
async fn two_client_handoff_through_server_socket_and_mirror_recovers_size_without_detach_1679() {
    let host = Host::new().await;
    let session = host.start().await;
    host.wait_live(&session).await;

    // Wire Client B's real runnerd IPC server (`server.rs` + `SocketTransport`) + `TerminalMirror`.
    let root_b = super::super::super::tests::socket_root();
    let mut client_b_core = crate::test_support::test_core_in(root_b.path().into());
    client_b_core.events = host.fixture.client.0.events.clone();
    client_b_core.remote = super::super::super::RemoteHandle {
        client: Some(host.fixture.client.clone()),
        ..Default::default()
    };
    let server_b =
        super::super::super::tests::SocketHarness::new(root_b.path(), client_b_core).await;
    let ipc_b = server_b.client(Duration::from_secs(5)).await;

    let config_b = RemoteTerminal {
        computer: "2".into(),
        session: session.clone(),
        cols: 120,
        rows: 40,
        cell_width: 0,
        cell_height: 0,
        take_control: true,
        passive: false,
    };
    let address_b = config_b.address();
    let transport_b = IpcRemoteMirrorTransport::new(ipc_b.clone(), config_b);
    let wake_notify = Arc::new(tokio::sync::Notify::new());
    let wake = wake_notify.clone();
    let mirror_b = tokio::task::spawn_blocking(move || {
        runner_terminal::terminal::TerminalMirror::attach_remote(
            runner_core::protocol::DaemonClient::new(transport_b),
            address_b,
            Arc::new(move || wake.notify_waiters()),
        )
        .unwrap()
    })
    .await
    .unwrap();
    let _view_b = mirror_b.view();

    assert_eq!(mirror_b.size(), (120, 40));
    assert_eq!(mirror_b.control().controller, TerminalController::Desktop);
    assert_eq!(
        host.core.sessions.terminal_model(&session).unwrap().size(),
        (120, 40)
    );

    // Helper: create and pair a real second remote client (Client A, simulating iPhone) on the
    // same host `Channels` + `LingerStore` relay.
    let make_client_a = || async {
        let root_a = tempfile::tempdir().unwrap();
        let saved_a = Saved {
            version: 1,
            origin: "https://relay.invalid".into(),
            host_id: "1".into(),
            relay_url: "wss://relay.invalid/relay/host".into(),
            account: Default::default(),
            host_name: "iPhone".into(),
            fingerprint: "iphone-local".into(),
            activated: true,
            claim_expires_at: chrono::Utc::now(),
            paused: true,
            stopped: None,
        };
        saved_a.save(root_a.path()).unwrap();
        let store_a = Arc::new(MemoryStore::default());
        store_a
            .put(
                &saved_a.origin,
                &serde_json::to_vec(&Secrets {
                    v: 2,
                    key: None,
                    credential: Secret("iphone-credential".into()),
                })
                .unwrap(),
            )
            .unwrap();
        let (status_a, status_rx_a) = watch::channel(RemoteStatus {
            state: RemoteState::Paused,
            origin: saved_a.origin.clone(),
            host_id: Some(saved_a.host_id.clone()),
            ..Default::default()
        });
        let cancel_a = CancellationToken::new();
        let signal_a = Arc::new(liveness::Signal::default());
        let (wake_a, wake_rx_a) = watch::channel(0u64);
        let client_a = Client::new(
            root_a.path().into(),
            store_a,
            status_rx_a,
            crate::events::EventChannel::new(),
            cancel_a.clone(),
            transport::HttpClient::new(),
            signal_a.subscribe_power(),
            wake_rx_a,
            Clock {
                wall: Some(host.fixture.wall.clone()),
                disable_native_watch: true,
            },
        );
        assert!(client_a.0.service.set(host.fixture.relay.clone()).is_ok());
        client_a
            .pair_link(host.fixture.open_pairing_link())
            .await
            .unwrap();
        (root_a, status_a, wake_a, cancel_a, client_a)
    };

    // Round 1: Client A takes control at (52, 36), then sends explicit `Detach`.
    // Round 2: Client A takes control at (52, 36), then drops its channel into `LingerStore`.
    for drop_into_linger in [false, true] {
        let (_root_a, _status_a, _wake_a, cancel_a, client_a) = make_client_a().await;
        let attach_a = client_a
            .attach(RemoteTerminal {
                computer: "2".into(),
                session: session.clone(),
                cols: 52,
                rows: 36,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        assert_eq!(attach_a.snapshot.controller, TerminalController::Desktop);

        // Client B's TerminalMirror observes iPhone's (52, 36) size and Browser controller.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = wake_notify.notified();
                if mirror_b.size() == (52, 36)
                    && matches!(
                        mirror_b.control().controller,
                        TerminalController::Browser { ref name, .. } if name == "iPhone"
                    )
                {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("Client B mirror must observe iPhone taking control at (52, 36)");

        // Client A leaves via explicit Detach (round 1) or channel drop into LingerStore (round 2).
        // On channel drop, keep `attach_a` alive until `LingerStore` parking is confirmed so
        // dropping `attach_a` cannot schedule `ClientMessage::Detach`.
        let detaches_before_exit = host.fixture.core.detach_calls.lock().unwrap().len();
        let _held_attach_a = if drop_into_linger {
            cancel_a.cancel();
            Some(attach_a)
        } else {
            drop(attach_a);
            None
        };

        // Wait for Client B's TerminalMirror to observe Controller::None (and LingerStore parking
        // on the channel-loss round).
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = wake_notify.notified();
                let parked_ready = !drop_into_linger || host.fixture.linger.len() == 1;
                if mirror_b.control().controller == TerminalController::None && parked_ready {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("Client B mirror must observe Controller::None after Client A leaves");

        let client_a_explicit_detaches: Vec<_> = host
            .fixture
            .core
            .detach_calls
            .lock()
            .unwrap()
            .iter()
            .skip(detaches_before_exit)
            .filter(|(_, ch, release)| *ch != 1 && *release)
            .cloned()
            .collect();
        if drop_into_linger {
            assert_eq!(
                host.fixture.linger.len(),
                1,
                "channel drop must park Client A's terminal in LingerStore"
            );
            assert!(
                client_a_explicit_detaches.is_empty(),
                "channel drop must release via LingerStore/channel lease, not ClientMessage::Detach: {client_a_explicit_detaches:?}"
            );
        } else {
            assert_eq!(
                host.fixture.linger.len(),
                0,
                "explicit Detach must not park in LingerStore"
            );
            assert!(
                !client_a_explicit_detaches.is_empty(),
                "round 1 must release via explicit ClientMessage::Detach"
            );
        }

        let epoch_before = mirror_b.attach_epoch();
        let attaches_before = host.fixture.core.attaches.load(Ordering::Relaxed);
        let detaches_before = host.fixture.core.detach_calls.lock().unwrap().len();
        let sizes_before = host.fixture.core.sizes.lock().unwrap().len();

        // Client B claims control at (120, 40) through real IPC server + SocketTransport.
        let ipc_call = ipc_b.clone();
        let target = session.clone();
        tokio::task::spawn_blocking(move || {
            ipc_call
                .remote_claim_control("2".into(), target, 120, 40, 0, 0)
                .unwrap()
        })
        .await
        .unwrap();

        // MirrorActor::start_resync() processes wire::RESYNC while keeping active_subscription
        // alive until complete_resync() runs restore() (+1) and install_subscription() (+1),
        // advancing attach_epoch by +2.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = wake_notify.notified();
                if mirror_b.attach_epoch() >= epoch_before + 2
                    && mirror_b.size() == (120, 40)
                    && mirror_b.control().controller == TerminalController::Desktop
                {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("Client B mirror must complete resync replacement and restore (120, 40)");
        mirror_b.flush();

        // Barrier through the same IPC connection (ordered after wire::DETACH from dropping the
        // old subscription inside complete_resync) + live input + host route flush.
        let ipc_barrier = ipc_b.clone();
        let input_addr = runner_core::remote::terminal_address("2", &session);
        let probe_bytes = if drop_into_linger {
            b"post-linger-ok".to_vec()
        } else {
            b"post-detach-ok".to_vec()
        };
        let expected_input = probe_bytes.clone();
        tokio::task::spawn_blocking(move || {
            ipc_barrier.remote_overview("2".into()).unwrap();
            ipc_barrier.input(&input_addr, &probe_bytes).unwrap();
        })
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ready = host.runtime.input_ready.notified();
                if host
                    .runtime
                    .inputs
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(id, bytes)| id == &session && bytes == &expected_input)
                {
                    break;
                }
                ready.await;
            }
        })
        .await
        .expect("recovered Client B stream must deliver live input to host");
        host.fixture.client.overview("2".into()).await.unwrap();

        assert_eq!(
            mirror_b.attach_epoch(),
            epoch_before + 2,
            "claim + resync must replace the mirror subscription exactly once (linger={drop_into_linger})"
        );
        assert_eq!(
            host.core.sessions.terminal_model(&session).unwrap().size(),
            (120, 40)
        );
        assert_eq!(
            host.core.sessions.browser_controller(&session, 1),
            c::Controller::You
        );
        assert_eq!(
            host.fixture.core.attaches.load(Ordering::Relaxed),
            attaches_before + 1,
            "claim + resync must perform exactly one host Attach(IfFree), never a detach + cold attach (linger={drop_into_linger})"
        );
        let new_if_free_sizes: Vec<_> = host
            .fixture
            .core
            .sizes
            .lock()
            .unwrap()
            .iter()
            .skip(sizes_before)
            .filter(|(_, _, mode)| *mode == "ifFree")
            .copied()
            .collect();
        assert_eq!(
            new_if_free_sizes,
            vec![(120, 40, "ifFree")],
            "host must observe exactly one IfFree resize at (120, 40) (linger={drop_into_linger})"
        );
        let new_client_b_detaches: Vec<_> = host
            .fixture
            .core
            .detach_calls
            .lock()
            .unwrap()
            .iter()
            .skip(detaches_before)
            .filter(|(_, ch, release)| *ch == 1 && *release)
            .cloned()
            .collect();
        assert!(
            new_client_b_detaches.is_empty(),
            "Client B must send zero ClientMessage::Detach frames during claim/resync (linger={drop_into_linger}): {new_client_b_detaches:?}"
        );
        drop(_held_attach_a);
        cancel_a.cancel();
    }

    drop(mirror_b);
    crate::ops::session::session_stop(&host.core, &session).unwrap();
}

#[tokio::test]
async fn remote_session_launch_capabilities_downgrade_refuses_before_host_without_dropping_fields_1807(
) {
    let host = Host::new().await;
    let dir = host._root.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();

    // 1. Capable host advertises all three new features and supports createTab + initialPrompt.
    let overview_reply = host
        .fixture
        .client
        .request(
            "2".into(),
            c::ClientMessage::Overview(c::OverviewRequest { id: 0 }),
        )
        .await
        .unwrap();
    for feature in [
        c::START_CHAT_PROMPT_FEATURE,
        c::CREATE_TAB_FEATURE,
        c::ARCHIVE_WITH_MISSIONS_FEATURE,
    ] {
        assert!(
            overview_reply.features.iter().any(|f| f == feature),
            "host must advertise {feature}"
        );
    }

    let started = host
        .ok(json!({
            "type": "startChat",
            "role": "role",
            "runtime": null,
            "model": null,
            "effort": null,
            "speed": null,
            "project": null,
            "cwd": dir.to_string_lossy(),
            "initialPrompt": "ONE-TURN-REMOTE-1807",
            "createTab": true,
            "cols": 120,
            "rows": 40
        }))
        .await;
    let session_id = started["session"].as_str().unwrap().to_owned();
    let tab_id = started["tabId"].as_str().unwrap().to_owned();
    assert!(started["paneId"].as_str().is_some());
    assert!(!tab_id.is_empty());
    assert_eq!(host.runtime.spawns.lock().unwrap().len(), 1);

    // 2. Host downgrades across a route reconnect to omit startChatPrompt, createTab,
    //    and archiveWithMissions.
    let downgraded_features: Vec<&'static str> = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| {
            *f != c::START_CHAT_PROMPT_FEATURE
                && *f != c::CREATE_TAB_FEATURE
                && *f != c::ARCHIVE_WITH_MISSIONS_FEATURE
        })
        .collect();
    let mut events = host.fixture.client.0.events.subscribe();
    host.fixture.set_features(downgraded_features).await;
    host.fixture.drop_route().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = events.recv().await.unwrap();
            if ev.name == "remote/connection" {
                break;
            }
        }
    })
    .await
    .expect("client must observe dropped route");
    host.fixture.client.overview("2".into()).await.unwrap();

    // StartChat with initialPrompt or createTab, StartShell with createTab, and Fork with createTab
    // are refused at the sending route BEFORE reaching the downgraded host.
    let err_prompt = host
        .request_raw(json!({
            "type": "startChat",
            "role": "role",
            "runtime": null,
            "model": null,
            "effort": null,
            "speed": null,
            "project": null,
            "cwd": dir.to_string_lossy(),
            "initialPrompt": "MUST-NOT-DROP",
            "createTab": false,
            "cols": 120,
            "rows": 40
        }))
        .await
        .unwrap_err();
    assert_eq!(
        err_prompt.message,
        super::route::START_CHAT_PROMPT_UNSUPPORTED_ERROR
    );

    let err_chat_tab = host
        .request_raw(json!({
            "type": "startChat",
            "role": "role",
            "runtime": null,
            "model": null,
            "effort": null,
            "speed": null,
            "project": null,
            "cwd": dir.to_string_lossy(),
            "createTab": true,
            "cols": 120,
            "rows": 40
        }))
        .await
        .unwrap_err();
    assert_eq!(
        err_chat_tab.message,
        super::route::CREATE_TAB_UNSUPPORTED_ERROR
    );

    let err_shell_tab = host
        .request_raw(json!({
            "type": "startShell",
            "project": null,
            "cwd": dir.to_string_lossy(),
            "createTab": true,
            "cols": 120,
            "rows": 40
        }))
        .await
        .unwrap_err();
    assert_eq!(
        err_shell_tab.message,
        super::route::CREATE_TAB_UNSUPPORTED_ERROR
    );

    let err_fork_tab = host
        .request_raw(json!({
            "type": "fork",
            "session": session_id,
            "title": null,
            "createTab": true,
            "cols": 120,
            "rows": 40
        }))
        .await
        .unwrap_err();
    assert_eq!(
        err_fork_tab.message,
        super::route::CREATE_TAB_UNSUPPORTED_ERROR
    );

    assert_eq!(
        host.runtime.spawns.lock().unwrap().len(),
        1,
        "downgraded route must refuse new launch fields with zero host spawns"
    );

    // Desktop's legacy `archive` with `withMissions: true` must still pass through
    // the route when `archiveWithMissions` is not advertised so desktop fallback keeps working.
    host.ok(json!({
        "type": "archive",
        "target": {"kind": "session", "id": session_id},
        "withMissions": true
    }))
    .await;
    assert!(
        repo::session::get_row(&host.core.db.get().unwrap(), &session_id)
            .unwrap()
            .unwrap()
            .archived_at
            .is_some(),
        "legacy desktop archive withMissions must still reach the host"
    );
}

#[tokio::test]
async fn remote_feed_include_all_and_answer_note_downgrade_refuse_independently_1806() {
    let host = Host::new().await;
    let dir = host._root.path().join("work-1806");
    std::fs::create_dir_all(&dir).unwrap();

    // 1. Capable host advertises both feedIncludeAll and answerNote.
    let overview_reply = host
        .fixture
        .client
        .request(
            "2".into(),
            c::ClientMessage::Overview(c::OverviewRequest { id: 0 }),
        )
        .await
        .unwrap();
    assert!(overview_reply.supports_remote_mission_extensions);
    for feature in [c::FEED_INCLUDE_ALL_FEATURE, c::ANSWER_NOTE_FEATURE] {
        assert!(
            overview_reply.features.iter().any(|f| f == feature),
            "host must advertise {feature}"
        );
    }

    // Start a crew mission and seed two pending questions plus hidden feed events.
    let started = host
        .ok(json!({
            "type": "startMission",
            "crew": "crew",
            "project": null,
            "title": "Remote 1806",
            "goal": "Test feed and answer extensions",
            "cwd": dir.to_string_lossy(),
            "cols": 120,
            "rows": 40
        }))
        .await;
    let mission_id = started["mission"].as_str().unwrap().to_owned();
    let mission_dir =
        runner_core::event_log::mission_dir(&host.core.app_data_dir, Some("crew"), &mission_id);
    let log = runner_core::event_log::EventLog::open(&mission_dir).unwrap();
    let q1 = log
        .append(runner_core::EventDraft::signal(
            Some("crew"),
            &mission_id,
            "coder",
            "ask",
            json!({"prompt": "Ship with note?", "choices": ["Yes", "No"]}),
        ))
        .unwrap()
        .id;
    let q2 = log
        .append(runner_core::EventDraft::signal(
            Some("crew"),
            &mission_id,
            "coder",
            "ask",
            json!({"prompt": "Plain answer?", "choices": ["Yes", "No"]}),
        ))
        .unwrap()
        .id;
    log.append(runner_core::EventDraft::signal(
        Some("crew"),
        &mission_id,
        "coder",
        "session_status",
        json!({"state": "idle", "status": {"lifecycle": "error"}}),
    ))
    .unwrap();
    log.append(runner_core::EventDraft::signal(
        Some("crew"),
        &mission_id,
        "coder",
        "inbox_read",
        json!({"through_id": q1}),
    ))
    .unwrap();

    // Capable host accepts AnswerRequest with note and FeedRequest with includeAll.
    host.ok(json!({
        "type": "answer",
        "mission": mission_id,
        "question": q1,
        "text": "Yes",
        "note": "Use the development profile only."
    }))
    .await;
    let full_feed: c::FeedPage = serde_json::from_value(
        host.ok(json!({
            "type": "feed",
            "mission": mission_id,
            "before": null,
            "limit": 50,
            "includeAll": true
        }))
        .await,
    )
    .unwrap();
    assert!(full_feed.entries.iter().any(|e| matches!(
        &e.content,
        c::FeedContent::Answer {
            question,
            text,
            note: Some(note),
        } if question == &q1 && text == "Yes" && note == "Use the development profile only."
    )));
    assert!(full_feed.entries.iter().any(|e| matches!(
        &e.content,
        c::FeedContent::Signal { signal, .. } if signal == "session_status"
    )));
    assert!(full_feed.entries.iter().any(|e| matches!(
        &e.content,
        c::FeedContent::Signal { signal, .. } if signal == "inbox_read"
    )));

    // 2. Host downgrades to omit ONLY `feedIncludeAll` (keeping `answerNote`).
    let without_feed_all: Vec<&'static str> = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| *f != c::FEED_INCLUDE_ALL_FEATURE)
        .collect();
    let mut events = host.fixture.client.0.events.subscribe();
    host.fixture.set_features(without_feed_all).await;
    host.fixture.drop_route().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = events.recv().await.unwrap();
            if ev.name == "remote/connection" {
                break;
            }
        }
    })
    .await
    .expect("client must observe dropped route");
    host.fixture.client.overview("2".into()).await.unwrap();

    let err_feed_all = host
        .request_raw(json!({
            "type": "feed",
            "mission": mission_id,
            "before": null,
            "limit": 50,
            "includeAll": true
        }))
        .await
        .unwrap_err();
    assert_eq!(
        err_feed_all.message,
        runner_core::remote::FEED_INCLUDE_ALL_UNSUPPORTED_ERROR
    );

    // Default feed (includeAll omitted/false) still works against the downgraded host.
    let legacy_feed: c::FeedPage = serde_json::from_value(
        host.ok(json!({
            "type": "feed",
            "mission": mission_id,
            "before": null,
            "limit": 50
        }))
        .await,
    )
    .unwrap();
    assert!(legacy_feed.entries.iter().all(|e| !matches!(
        &e.content,
        c::FeedContent::Signal { signal, .. }
            if signal == "session_status" || signal == "inbox_read"
    )));

    // 3. Host downgrades to omit ONLY `answerNote` (keeping `feedIncludeAll`).
    let without_answer_note: Vec<&'static str> = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| *f != c::ANSWER_NOTE_FEATURE)
        .collect();
    host.fixture.set_features(without_answer_note).await;
    host.fixture.drop_route().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = events.recv().await.unwrap();
            if ev.name == "remote/connection" {
                break;
            }
        }
    })
    .await
    .expect("client must observe dropped route");
    host.fixture.client.overview("2".into()).await.unwrap();

    // Answer with note is refused BEFORE dispatch, so q2 stays pending on the host!
    let err_answer_note = host
        .request_raw(json!({
            "type": "answer",
            "mission": mission_id,
            "question": q2,
            "text": "Yes",
            "note": "Must never be dropped"
        }))
        .await
        .unwrap_err();
    assert_eq!(
        err_answer_note.message,
        runner_core::remote::ANSWER_NOTE_UNSUPPORTED_ERROR
    );
    assert_eq!(
        crate::ops::mission::feed::mission_status(&host.core, &mission_id)
            .unwrap()
            .pending_ask_count,
        1,
        "downgraded route must not submit an unnoted answer when note was requested"
    );

    // Unnoted answer still succeeds against the host without `answerNote`,
    // and includeAll feed still succeeds because `feedIncludeAll` is present.
    host.ok(json!({
        "type": "answer",
        "mission": mission_id,
        "question": q2,
        "text": "Yes"
    }))
    .await;
    assert_eq!(
        crate::ops::mission::feed::mission_status(&host.core, &mission_id)
            .unwrap()
            .pending_ask_count,
        0
    );
    let full_again: c::FeedPage = serde_json::from_value(
        host.ok(json!({
            "type": "feed",
            "mission": mission_id,
            "before": null,
            "limit": 50,
            "includeAll": true
        }))
        .await,
    )
    .unwrap();
    assert!(full_again.entries.iter().any(|e| matches!(
        &e.content,
        c::FeedContent::Signal { signal, .. } if signal == "inbox_read"
    )));

    crate::daemon::block_on(crate::ops::mission::mission_stop_impl(
        &host.core, mission_id,
    ))
    .unwrap();
}
