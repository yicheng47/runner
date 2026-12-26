use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Entity, TestAppContext};
use runner_core::protocol::{
    ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
};

use super::badges::{checkout_badges, BadgeConsumerKey, CheckoutBadgeService};
use super::dirty::DirtyTracker;
use super::watch::WatchObserver;
use super::{FilesEvent, FilesView, UnifiedViewer};
use crate::surfaces::changes::ChangesView;
use crate::surfaces::side_panel::{PanelContext, PanelSubject, PanelSurface};

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
        ])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("a.txt"), "initial\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "init"]);
    runner_core::app_paths::normalize_checkout_path(dir)
}

fn sql(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
}

struct WatchGate {
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

struct ControlledTransport {
    core: runner_daemon::AppCore,
    watch_calls: AtomicUsize,
    watch_ok: AtomicUsize,
    watch_err: AtomicUsize,
    unwatch_calls: AtomicUsize,
    watched_status_calls: AtomicUsize,
    watched_status_done: AtomicUsize,
    watched_status_err: AtomicUsize,
    status_calls: AtomicUsize,
    files_root_calls: AtomicUsize,
    fail_next_watch_calls: AtomicUsize,
    timeout_after_subscribe_calls: AtomicUsize,
    fail_next_watched_status_calls: AtomicUsize,
    before_watch_gate: Mutex<Option<WatchGate>>,
    after_watch_gate: Mutex<Option<WatchGate>>,
    wsl_stopped_root: Mutex<Option<PathBuf>>,
}

impl ControlledTransport {
    fn new(core: runner_daemon::AppCore) -> Arc<Self> {
        Arc::new(Self {
            core,
            watch_calls: AtomicUsize::new(0),
            watch_ok: AtomicUsize::new(0),
            watch_err: AtomicUsize::new(0),
            unwatch_calls: AtomicUsize::new(0),
            watched_status_calls: AtomicUsize::new(0),
            watched_status_done: AtomicUsize::new(0),
            watched_status_err: AtomicUsize::new(0),
            status_calls: AtomicUsize::new(0),
            files_root_calls: AtomicUsize::new(0),
            fail_next_watch_calls: AtomicUsize::new(0),
            timeout_after_subscribe_calls: AtomicUsize::new(0),
            fail_next_watched_status_calls: AtomicUsize::new(0),
            before_watch_gate: Mutex::new(None),
            after_watch_gate: Mutex::new(None),
            wsl_stopped_root: Mutex::new(None),
        })
    }

    fn stage_before_watch_gate(
        &self,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.before_watch_gate.lock().unwrap() = Some(WatchGate {
            entered: entered_tx,
            release: release_rx,
        });
        (entered_rx, release_tx)
    }

    fn stage_after_watch_gate(
        &self,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.after_watch_gate.lock().unwrap() = Some(WatchGate {
            entered: entered_tx,
            release: release_rx,
        });
        (entered_rx, release_tx)
    }
}

impl Transport for ControlledTransport {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        match &request {
            Request::files_watch { .. } => {
                self.watch_calls.fetch_add(1, Ordering::AcqRel);
                let should_fail = self
                    .fail_next_watch_calls
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                    .is_ok();
                let before_gate = self.before_watch_gate.lock().unwrap().take();
                if let Some(gate) = before_gate {
                    let _ = gate.entered.send(());
                    let _ = gate.release.recv();
                }
                if should_fail {
                    self.core.files.fail_next_watch();
                }
                let result =
                    runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request);
                if matches!(result, Ok(Response::files_watch(Ok(())))) {
                    let after_gate = self.after_watch_gate.lock().unwrap().take();
                    if let Some(gate) = after_gate {
                        let _ = gate.entered.send(());
                        let _ = gate.release.recv();
                    }
                }
                if matches!(result, Ok(Response::files_watch(Ok(()))))
                    && self
                        .timeout_after_subscribe_calls
                        .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                        .is_ok()
                {
                    self.watch_err.fetch_add(1, Ordering::AcqRel);
                    return Err(ClientError::msg(
                        "runnerd request timed out after subscribe",
                    ));
                }
                match &result {
                    Ok(Response::files_watch(Ok(()))) => {
                        self.watch_ok.fetch_add(1, Ordering::AcqRel);
                    }
                    Ok(Response::files_watch(Err(_))) | Err(_) => {
                        self.watch_err.fetch_add(1, Ordering::AcqRel);
                    }
                    _ => {}
                }
                result
            }
            Request::files_unwatch { .. } => {
                self.unwatch_calls.fetch_add(1, Ordering::AcqRel);
                runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request)
            }
            Request::files_watched_status { .. } => {
                self.watched_status_calls.fetch_add(1, Ordering::AcqRel);
                if self
                    .fail_next_watched_status_calls
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                    .is_ok()
                {
                    self.watched_status_err.fetch_add(1, Ordering::AcqRel);
                    self.watched_status_done.fetch_add(1, Ordering::AcqRel);
                    return Ok(Response::files_watched_status(Err(ClientError::msg(
                        "injected watched_status failure",
                    ))));
                }
                let result =
                    runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request);
                self.watched_status_done.fetch_add(1, Ordering::AcqRel);
                result
            }
            Request::files_root { .. } => {
                self.files_root_calls.fetch_add(1, Ordering::AcqRel);
                if let Some(path) = self.wsl_stopped_root.lock().unwrap().clone() {
                    return Ok(Response::files_root(Ok(
                        runner_core::protocol::files::FilesRootOutcome::WslStopped {
                            path,
                            distro: "Ubuntu".into(),
                        },
                    )));
                }
                runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request)
            }
            Request::files_status { .. } => {
                self.status_calls.fetch_add(1, Ordering::AcqRel);
                runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request)
            }
            _ => runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request),
        }
    }

    fn subscribe(&self) -> Box<dyn EventSubscription> {
        runner_daemon::daemon::InProcessTransport(self.core.clone()).subscribe()
    }
}

struct SwappableTransport {
    active: Mutex<(u64, Arc<ControlledTransport>)>,
}

impl SwappableTransport {
    fn new(initial: Arc<ControlledTransport>) -> Arc<Self> {
        Arc::new(Self {
            active: Mutex::new((0, initial)),
        })
    }

    fn swap_to(&self, next: Arc<ControlledTransport>) -> u64 {
        let mut slot = self.active.lock().unwrap();
        slot.0 = slot.0.wrapping_add(1);
        slot.1 = next;
        slot.0
    }
}

impl Transport for SwappableTransport {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        let active = Arc::clone(&self.active.lock().unwrap().1);
        active.call(request)
    }

    fn subscribe(&self) -> Box<dyn EventSubscription> {
        let active = Arc::clone(&self.active.lock().unwrap().1);
        active.subscribe()
    }
}

impl runner_app::bootstrap::ConnectionPin for SwappableTransport {
    fn generation(&self) -> u64 {
        self.active.lock().unwrap().0
    }

    fn pinned_connection(&self) -> (u64, DaemonClient) {
        let slot = self.active.lock().unwrap();
        (
            slot.0,
            DaemonClient::new(Arc::clone(&slot.1) as Arc<dyn Transport>),
        )
    }
}

fn new_replacement_core(dir: &Path, repo: &Path) -> runner_daemon::AppCore {
    std::fs::create_dir_all(dir).unwrap();
    let env = Arc::new(std::sync::RwLock::new(
        runner_daemon::shell_path::LoginShellEnv::default(),
    ));
    let discovery = Arc::new(std::sync::RwLock::new(
        runner_daemon::shell_path::DiscoveryState::startup(None, None),
    ));
    let core = crate::test_support::core(
        Arc::new(runner_daemon::db::open_fixture_pool(&dir.join("runner.db")).unwrap()),
        dir.to_path_buf(),
        runner_daemon::session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(runner_daemon::session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );
    seed_repo_db(&core, repo, None);
    core
}

fn seed_repo_db(core: &runner_daemon::AppCore, repo_a: &Path, repo_b: Option<&Path>) {
    let conn = core.db.get().unwrap();
    let repo_a_sql = sql(repo_a);
    conn.execute_batch(&format!(
        "INSERT INTO projects (id, name, cwd, position, created_at)
         VALUES ('proj', 'proj', '{repo_a_sql}', 0, '2026-12-26T00:00:00Z');
         INSERT INTO sessions (id, status, agent_runtime, agent_command, cwd, project_id)
         VALUES ('sess-a', 'stopped', 'shell', 'shell', '{repo_a_sql}', 'proj'),
                ('sess-b', 'stopped', 'shell', 'shell', '{repo_a_sql}', 'proj');"
    ))
    .unwrap();
    if let Some(repo_b) = repo_b {
        let repo_b_sql = sql(repo_b);
        conn.execute_batch(&format!(
            "INSERT INTO projects (id, name, cwd, position, created_at)
             VALUES ('proj-b', 'proj-b', '{repo_b_sql}', 1, '2026-12-26T00:00:00Z');
             INSERT INTO sessions (id, status, agent_runtime, agent_command, cwd, project_id)
             VALUES ('sess-c', 'stopped', 'shell', 'shell', '{repo_b_sql}', 'proj-b');"
        ))
        .unwrap();
    }
}

fn wait_until(
    cx: &mut TestAppContext,
    what: &str,
    mut ready: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        cx.run_until_parked();
        if ready(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn wait_gate(cx: &mut TestAppContext, entered: &std::sync::mpsc::Receiver<()>, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        cx.run_until_parked();
        if entered.try_recv().is_ok() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn session_ctx(id: &str) -> PanelContext {
    PanelContext {
        subject: PanelSubject::Session(id.into()),
        surface: PanelSurface::Chat,
        cwd: None,
        project: Some("proj".into()),
        remote: false,
        following: None,
        peer_root: None,
    }
}

fn assert_survivor_receives_live_edit(
    cx: &mut TestAppContext,
    view_a: &Entity<FilesView>,
    watched_root: &Path,
    filename: &str,
) {
    let edited = watched_root.join(filename);
    let mut last_write = Instant::now() - Duration::from_secs(2);
    wait_until(
        cx,
        &format!("survivor A receives live edit for {filename}"),
        |cx| {
            if last_write.elapsed() >= Duration::from_millis(400) {
                std::fs::write(&edited, format!("edit-{:?}\n", Instant::now())).unwrap();
                last_write = Instant::now();
            }
            view_a.read_with(cx, |v, _| {
                v.git_status()
                    .is_some_and(|s| s.entries.iter().any(|entry| entry.path == filename))
            })
        },
    );
}

fn setup_store(
    temp: &Path,
    repo_a: &Path,
    repo_b: Option<&Path>,
) -> (
    TestAppContext,
    Entity<crate::app_store::AppStore>,
    runner_daemon::AppCore,
    Arc<ControlledTransport>,
) {
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp);
    let core = store.read_with(&cx, |s, _| s.test_core.clone());
    seed_repo_db(&core, repo_a, repo_b);
    let transport = ControlledTransport::new(core.clone());
    store.update(&mut cx, |store, cx| {
        store.set_watch_connection_for_test(
            DaemonClient::new(Arc::clone(&transport) as Arc<dyn Transport>),
            None,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));
    (cx, store, core, transport)
}

fn start_survivor_a(
    cx: &mut TestAppContext,
    core: &runner_daemon::AppCore,
    transport: &ControlledTransport,
    repo: &Path,
) -> (Entity<FilesView>, Entity<UnifiedViewer>, PathBuf) {
    use runner_core::protocol::files::{FilesStatusChanged, GitStatus, FILES_STATUS_EVENT};

    let mut sent = core.events.subscribe();
    let viewer_a = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
    let view_a = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer_a.clone(), cx));
    view_a.update(cx, |v, cx| v.set_shown(true, cx));
    wait_until(cx, "survivor A registers watch and reads status", |cx| {
        transport.watch_ok.load(Ordering::Acquire) >= 1
            && transport.watched_status_done.load(Ordering::Acquire) >= 1
            && core.files.watch_subscriber_count(0, repo) >= 1
            && view_a.read_with(cx, |v, _| {
                v.git_status().is_some()
                    && v.watched().is_some()
                    && v.watch_registration().is_idle()
            })
    });
    let watched_root = view_a
        .read_with(cx, |v, _| v.root().map(|r| r.path.clone()))
        .expect("survivor A resolved root");
    wait_until(cx, "survivor A watcher initial FILES_STATUS_EVENT", |_| {
        std::iter::from_fn(|| sent.try_recv().ok()).any(|event| {
            event.name == FILES_STATUS_EVENT
                && serde_json::from_value::<FilesStatusChanged>(event.payload)
                    .is_ok_and(|update| update.root == watched_root)
        })
    });
    // Flush FilesHub's background event thread through a FIFO marker so the watcher's
    // initial `FILES_STATUS_EVENT` cannot arrive later and clear consumer B's `status_error`.
    let marker = GitStatus::new(Vec::new(), vec!["startup-marker".into()]);
    core.events.emit(
        FILES_STATUS_EVENT,
        &FilesStatusChanged {
            root: watched_root.clone(),
            status: marker.clone(),
            watch_id: 0,
            flush_seq: None,
            initial: false,
        },
    );
    wait_until(cx, "FilesHub drained startup status through marker", |cx| {
        view_a.read_with(cx, |v, _| v.git_status().as_ref() == Some(&marker))
    });
    cx.run_until_parked();
    (view_a, viewer_a, watched_root)
}

#[derive(Clone, Copy, Debug)]
enum ConsumerKind {
    ChangesView,
    FilesView,
    UnifiedViewer,
    CheckoutBadges,
    DirtyTracker,
}

#[derive(Clone, Copy, Debug)]
enum TeardownMode {
    Hide,
    Drop,
}

enum ConsumerHandle {
    Changes {
        view: Entity<ChangesView>,
        _viewer: Entity<UnifiedViewer>,
    },
    Files {
        view: Entity<FilesView>,
        _viewer: Entity<UnifiedViewer>,
    },
    Viewer(Entity<UnifiedViewer>),
    Badges(Entity<CheckoutBadgeService>, BadgeConsumerKey),
    Dirty(Entity<DirtyTracker>),
}

impl ConsumerHandle {
    fn start(
        kind: ConsumerKind,
        cx: &mut TestAppContext,
        store: &Entity<crate::app_store::AppStore>,
        watched_root: &Path,
        owner: gpui::EntityId,
    ) -> Self {
        match kind {
            ConsumerKind::ChangesView => {
                let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
                let view = cx.new(|cx| ChangesView::new(session_ctx("sess-b"), viewer.clone(), cx));
                view.update(cx, |v, cx| v.set_shown(true, cx));
                Self::Changes {
                    view,
                    _viewer: viewer,
                }
            }
            ConsumerKind::FilesView => {
                let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
                let view = cx.new(|cx| FilesView::new(session_ctx("sess-b"), viewer.clone(), cx));
                view.update(cx, |v, cx| v.set_shown(true, cx));
                Self::Files {
                    view,
                    _viewer: viewer,
                }
            }
            ConsumerKind::UnifiedViewer => {
                let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
                wait_until(cx, "UnifiedViewer B root resolved", |cx| {
                    viewer.read_with(cx, |v, _| v.root_path().is_some())
                });
                viewer.update(cx, |v, cx| {
                    v.open_pinned_file("a.txt".into(), None, cx);
                    v.set_shown(true, false, false, cx);
                });
                Self::Viewer(viewer)
            }
            ConsumerKind::CheckoutBadges => {
                let client = store.read_with(cx, |s, _| s.client.clone());
                let badges = cx.update(|cx| checkout_badges(&client, cx));
                let win = cx.add_window(|_, _| gpui::Empty);
                let key = BadgeConsumerKey::Pane {
                    window_id: win.window_id(),
                    tab_id: "tab-b".into(),
                    pane_id: "pane-b".into(),
                };
                badges.update(cx, |svc, cx| {
                    svc.set_consumer(key.clone(), owner, watched_root.to_path_buf(), cx);
                });
                Self::Badges(badges, key)
            }
            ConsumerKind::DirtyTracker => {
                let tracker = cx.new(DirtyTracker::new);
                let ctx_b = session_ctx("sess-b");
                tracker.update(cx, |t, cx| {
                    t.sync(&ctx_b, None, false, None, None, cx);
                });
                Self::Dirty(tracker)
            }
        }
    }

    fn is_watch_idle(&self, cx: &TestAppContext) -> bool {
        match self {
            Self::Changes { view, .. } => {
                view.read_with(cx, |v, _| v.watch_registration().is_idle())
            }
            Self::Files { view, .. } => view.read_with(cx, |v, _| v.watch_registration().is_idle()),
            Self::Viewer(viewer) => viewer.read_with(cx, |v, _| v.watch_registration().is_idle()),
            Self::Badges(badges, _) => badges.read_with(cx, |b, _| b.all_registrations_idle()),
            Self::Dirty(tracker) => tracker.read_with(cx, |t, _| t.watch.is_idle()),
        }
    }

    fn is_confirmed(&self, cx: &TestAppContext, root: &Path) -> bool {
        match self {
            Self::Changes { view, .. } => view.read_with(cx, |v, _| v.watched().is_some()),
            Self::Files { view, .. } => view.read_with(cx, |v, _| v.watched().is_some()),
            Self::Viewer(viewer) => viewer.read_with(cx, |v, _| v.watched().is_some()),
            Self::Badges(badges, _) => badges.read_with(cx, |b, _| {
                b.watch_registration(root)
                    .is_some_and(|reg| reg.is_confirmed())
            }),
            Self::Dirty(tracker) => tracker.read_with(cx, |t, _| t.watch.is_confirmed()),
        }
    }

    fn has_failed(&self, cx: &TestAppContext, root: &Path) -> bool {
        match self {
            Self::Changes { view, .. } => {
                view.read_with(cx, |v, _| v.watch_registration().has_failed())
            }
            Self::Files { view, .. } => {
                view.read_with(cx, |v, _| v.watch_registration().has_failed())
            }
            Self::Viewer(viewer) => {
                viewer.read_with(cx, |v, _| v.watch_registration().has_failed())
            }
            Self::Badges(badges, _) => badges.read_with(cx, |b, _| {
                b.watch_registration(root)
                    .is_some_and(|reg| reg.has_failed())
            }),
            Self::Dirty(tracker) => tracker.read_with(cx, |t, _| t.watch.has_failed()),
        }
    }

    fn retrigger_same_demand(
        &self,
        cx: &mut TestAppContext,
        watched_root: &Path,
        owner: gpui::EntityId,
    ) {
        match self {
            Self::Changes { view, .. } => {
                view.update(cx, |v, cx| v.set_shown(true, cx));
            }
            Self::Files { view, .. } => {
                view.update(cx, |v, cx| v.set_shown(true, cx));
            }
            Self::Viewer(viewer) => {
                viewer.update(cx, |v, cx| v.set_shown(true, false, false, cx));
            }
            Self::Badges(badges, key) => {
                badges.update(cx, |svc, cx| {
                    svc.set_consumer(key.clone(), owner, watched_root.to_path_buf(), cx);
                });
            }
            Self::Dirty(tracker) => {
                let ctx_b = session_ctx("sess-b");
                tracker.update(cx, |t, cx| {
                    t.sync(&ctx_b, None, false, None, None, cx);
                });
            }
        }
    }

    fn deliver_resync(&self, rewatch: bool, cx: &mut TestAppContext) {
        let event = FilesEvent::Resync { rewatch };
        match self {
            Self::Changes { view, .. } => {
                view.update(cx, |v, cx| v.receive(event, cx));
            }
            Self::Files { view, .. } => {
                view.update(cx, |v, cx| v.receive(event, cx));
            }
            Self::Viewer(viewer) => {
                viewer.update(cx, |v, cx| v.on_files_event(&event, cx));
            }
            Self::Badges(_, _) | Self::Dirty(_) => {
                let client = cx.update(|cx| {
                    crate::app_store::global_app_store(cx)
                        .read(cx)
                        .client
                        .clone()
                });
                let hub = cx.update(|cx| super::hub(&client, cx));
                hub.update(cx, |_, cx| cx.emit(event));
            }
        }
    }

    fn hide(&self, cx: &mut TestAppContext) {
        match self {
            Self::Changes { view, .. } => view.update(cx, |v, cx| v.set_shown(false, cx)),
            Self::Files { view, .. } => view.update(cx, |v, cx| v.set_shown(false, cx)),
            Self::Viewer(viewer) => viewer.update(cx, |v, cx| v.set_shown(false, false, false, cx)),
            Self::Badges(badges, key) => badges.update(cx, |svc, cx| svc.remove_consumer(key, cx)),
            Self::Dirty(tracker) => tracker.update(cx, |t, cx| t.deactivate(cx)),
        }
    }

    fn watch_observer(&self, cx: &TestAppContext, root: &Path) -> Option<WatchObserver> {
        match self {
            Self::Changes { view, .. } => {
                Some(view.read_with(cx, |v, _| v.watch_registration().observer()))
            }
            Self::Files { view, .. } => {
                Some(view.read_with(cx, |v, _| v.watch_registration().observer()))
            }
            Self::Viewer(viewer) => {
                Some(viewer.read_with(cx, |v, _| v.watch_registration().observer()))
            }
            Self::Badges(badges, _) => badges.read_with(cx, |b, _| {
                b.watch_registration(root).map(|reg| reg.observer())
            }),
            Self::Dirty(tracker) => Some(tracker.read_with(cx, |t, _| t.watch.observer())),
        }
    }

    fn teardown(self, mode: TeardownMode, root: &Path, cx: &mut TestAppContext) {
        let is_badges = matches!(self, Self::Badges(_, _));
        let observer = self.watch_observer(cx, root);
        match mode {
            TeardownMode::Hide => {
                self.hide(cx);
                wait_until(cx, "hidden consumer watch registration idle", |cx| {
                    self.is_watch_idle(cx)
                });
                drop(self);
                cx.update(|_| {});
                if !is_badges {
                    wait_until(
                        cx,
                        "hidden consumer dropped registration released and idle",
                        |_| {
                            observer
                                .as_ref()
                                .is_none_or(|obs| obs.is_released() && obs.is_idle())
                        },
                    );
                } else {
                    cx.run_until_parked();
                }
            }
            TeardownMode::Drop => {
                match self {
                    Self::Badges(badges, key) => {
                        badges.update(cx, |svc, cx| svc.remove_consumer(&key, cx));
                        wait_until(cx, "badge registration idle", |cx| {
                            badges.read_with(cx, |b, _| b.all_registrations_idle())
                        });
                    }
                    Self::Dirty(tracker) => {
                        // Drop directly without calling `release(cx)` to prove `on_release`/Drop cleans up!
                        drop(tracker);
                    }
                    other => drop(other),
                }
                cx.update(|_| {});
                if !is_badges {
                    wait_until(
                        cx,
                        "dropped consumer registration released and idle",
                        |_| {
                            observer
                                .as_ref()
                                .is_none_or(|obs| obs.is_released() && obs.is_idle())
                        },
                    );
                } else {
                    cx.run_until_parked();
                }
            }
        }
    }
}

fn assert_failed_watch_b_never_drops_a(kind: ConsumerKind, teardown: TeardownMode) {
    let temp = tempfile::tempdir().unwrap();
    let repo = init_repo(&temp.path().join("repo"));
    let (mut cx, store, core, transport) = setup_store(temp.path(), &repo, None);
    let (view_a, _viewer_a, watched_root) = start_survivor_a(&mut cx, &core, &transport, &repo);
    assert_eq!(core.files.watch_subscriber_count(0, &watched_root), 1);

    transport.fail_next_watch_calls.store(1, Ordering::Release);
    let handle_b = ConsumerHandle::start(kind, &mut cx, &store, &watched_root, view_a.entity_id());
    wait_until(&mut cx, "consumer B failed watch settles", |cx| {
        transport.watch_err.load(Ordering::Acquire) == 1 && handle_b.is_watch_idle(cx)
    });
    assert!(!handle_b.is_confirmed(&cx, &watched_root));
    assert!(handle_b.has_failed(&cx, &watched_root));

    // Re-syncing same demand on same connection must not loop/retry automatically.
    let calls_before_resync = transport.watch_calls.load(Ordering::Acquire);
    handle_b.retrigger_same_demand(&mut cx, &watched_root, view_a.entity_id());
    cx.run_until_parked();
    assert_eq!(
        transport.watch_calls.load(Ordering::Acquire),
        calls_before_resync,
        "{kind:?} must not auto-retry failed watch on same connection"
    );

    handle_b.teardown(teardown, &watched_root, &mut cx);
    assert_eq!(
        transport.unwatch_calls.load(Ordering::Acquire),
        0,
        "{kind:?} ({teardown:?}) must never call files_unwatch after failed files_watch"
    );
    assert_eq!(
        core.files.watch_subscriber_count(0, &watched_root),
        1,
        "{kind:?} ({teardown:?}) must preserve survivor A's daemon count"
    );

    assert_survivor_receives_live_edit(&mut cx, &view_a, &watched_root, "live-edit.txt");

    view_a.update(&mut cx, |v, cx| v.set_shown(false, cx));
    wait_until(
        &mut cx,
        "releasing survivor A removes final watch count",
        |_| {
            core.files.watch_subscriber_count(0, &watched_root) == 0
                && core.files.watched_roots().is_empty()
        },
    );
    assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 1);
}

#[test]
fn baseline_regression_changes_view_failed_watch_preserves_survivor() {
    assert_failed_watch_b_never_drops_a(ConsumerKind::ChangesView, TeardownMode::Hide);
    assert_failed_watch_b_never_drops_a(ConsumerKind::ChangesView, TeardownMode::Drop);
}

#[test]
fn baseline_regression_files_view_failed_watch_preserves_survivor() {
    assert_failed_watch_b_never_drops_a(ConsumerKind::FilesView, TeardownMode::Hide);
    assert_failed_watch_b_never_drops_a(ConsumerKind::FilesView, TeardownMode::Drop);
}

#[test]
fn baseline_regression_unified_viewer_failed_watch_preserves_survivor() {
    assert_failed_watch_b_never_drops_a(ConsumerKind::UnifiedViewer, TeardownMode::Hide);
    assert_failed_watch_b_never_drops_a(ConsumerKind::UnifiedViewer, TeardownMode::Drop);
}

#[test]
fn baseline_regression_checkout_badges_failed_watch_preserves_survivor() {
    assert_failed_watch_b_never_drops_a(ConsumerKind::CheckoutBadges, TeardownMode::Hide);
}

#[test]
fn baseline_regression_dirty_tracker_failed_watch_preserves_survivor() {
    assert_failed_watch_b_never_drops_a(ConsumerKind::DirtyTracker, TeardownMode::Hide);
    assert_failed_watch_b_never_drops_a(ConsumerKind::DirtyTracker, TeardownMode::Drop);
}

#[test]
fn pending_hide_and_drop_mid_flight_clean_up_confirmed_and_skip_failed_outside_view() {
    for kind in [
        ConsumerKind::ChangesView,
        ConsumerKind::FilesView,
        ConsumerKind::UnifiedViewer,
        ConsumerKind::CheckoutBadges,
        ConsumerKind::DirtyTracker,
    ] {
        for (teardown, fail_watch) in [
            (TeardownMode::Hide, false),
            (TeardownMode::Drop, false),
            (TeardownMode::Hide, true),
            (TeardownMode::Drop, true),
        ] {
            if matches!(kind, ConsumerKind::CheckoutBadges)
                && matches!(teardown, TeardownMode::Drop)
            {
                // CheckoutBadgeService is a global singleton; its hide path detaches the consumer.
                continue;
            }
            let temp = tempfile::tempdir().unwrap();
            let repo = init_repo(&temp.path().join("repo"));
            let (mut cx, store, core, transport) = setup_store(temp.path(), &repo, None);
            let (view_a, _viewer_a, watched_root) =
                start_survivor_a(&mut cx, &core, &transport, &repo);
            assert_eq!(core.files.watch_subscriber_count(0, &watched_root), 1);

            let (entered, release) = if fail_watch {
                transport.fail_next_watch_calls.store(1, Ordering::Release);
                transport.stage_before_watch_gate()
            } else {
                transport.stage_after_watch_gate()
            };
            let handle_b =
                ConsumerHandle::start(kind, &mut cx, &store, &watched_root, view_a.entity_id());
            wait_gate(&mut cx, &entered, "consumer B files_watch held mid-flight");
            let observer_b = handle_b.watch_observer(&cx, &watched_root);

            if !fail_watch {
                assert_eq!(
                    core.files.watch_subscriber_count(0, &watched_root),
                    2,
                    "{kind:?} daemon count must be 2 while Ok reply is held"
                );
            }

            // Hide or drop consumer B BEFORE `files_watch` returns!
            // On Drop, GPUI weak updates for B can NEVER run; external cleanup must still execute.
            match teardown {
                TeardownMode::Hide => {
                    handle_b.hide(&mut cx);
                    cx.run_until_parked();
                }
                TeardownMode::Drop => {
                    drop(handle_b);
                    // Flush GPUI's dropped-entity queue so `on_release` / `Drop` runs before
                    // `files_watch` returns, guaranteeing no weak entity update can ever run.
                    cx.update(|_| {});
                    wait_until(
                        &mut cx,
                        "consumer B registration marked released before gate opens",
                        |_| observer_b.as_ref().is_none_or(WatchObserver::is_released),
                    );
                }
            }

            release.send(()).unwrap();
            if fail_watch {
                wait_until(&mut cx, "failed mid-flight watch settles", |_| {
                    transport.watch_err.load(Ordering::Acquire) == 1
                        && observer_b.as_ref().is_none_or(WatchObserver::is_idle)
                });
                cx.run_until_parked();
                assert_eq!(
                    transport.unwatch_calls.load(Ordering::Acquire),
                    0,
                    "{kind:?} ({teardown:?}) must not unwatch after mid-flight failure"
                );
            } else {
                wait_until(
                    &mut cx,
                    "mid-flight confirmed watch unwatches outside view",
                    |_| {
                        transport.unwatch_calls.load(Ordering::Acquire) == 1
                            && core.files.watch_subscriber_count(0, &watched_root) == 1
                            && observer_b.as_ref().is_none_or(WatchObserver::is_idle)
                    },
                );
            }
            assert_eq!(core.files.watch_subscriber_count(0, &watched_root), 1);

            // Survivor A must still receive real file edits.
            assert_survivor_receives_live_edit(
                &mut cx,
                &view_a,
                &watched_root,
                "after-midflight.txt",
            );

            // Releasing A removes final count.
            view_a.update(&mut cx, |v, cx| v.set_shown(false, cx));
            wait_until(&mut cx, "survivor A final release", |_| {
                core.files.watch_subscriber_count(0, &watched_root) == 0
                    && core.files.watched_roots().is_empty()
            });
        }
    }
}

#[test]
fn pending_root_switch_mid_flight_unwatches_old_only_when_confirmed_and_watches_new() {
    for fail_old in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let repo_a = init_repo(&temp.path().join("repo-a"));
        let repo_b = init_repo(&temp.path().join("repo-b"));
        let (mut cx, _store, core, transport) = setup_store(temp.path(), &repo_a, Some(&repo_b));
        let (view_a, _viewer_a, watched_a) = start_survivor_a(&mut cx, &core, &transport, &repo_a);
        assert_eq!(core.files.watch_subscriber_count(0, &watched_a), 1);

        let (entered, release) = if fail_old {
            transport.fail_next_watch_calls.store(1, Ordering::Release);
            transport.stage_before_watch_gate()
        } else {
            transport.stage_after_watch_gate()
        };

        let viewer_b = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
        let files_b = cx.new(|cx| FilesView::new(session_ctx("sess-b"), viewer_b.clone(), cx));
        files_b.update(&mut cx, |v, cx| v.set_shown(true, cx));
        wait_gate(&mut cx, &entered, "files_b watch on repo_a held mid-flight");

        // Switch root to repo_b while repo_a watch is STILL in flight!
        files_b.update(&mut cx, |v, cx| v.set_root(Some(repo_b.clone()), cx));
        wait_until(
            &mut cx,
            "files_b confirms watch on repo_b while repo_a is held",
            |cx| {
                core.files.watch_subscriber_count(0, &repo_b) == 1
                    && files_b
                        .read_with(cx, |v, _| v.watched().as_deref() == Some(repo_b.as_path()))
            },
        );

        release.send(()).unwrap();
        if fail_old {
            wait_until(&mut cx, "old repo_a watch fails cleanly", |cx| {
                transport.watch_err.load(Ordering::Acquire) == 1
                    && files_b.read_with(cx, |v, _| v.watch_registration().is_idle())
            });
            assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 0);
        } else {
            wait_until(&mut cx, "old repo_a confirmed watch unwatches once", |cx| {
                transport.unwatch_calls.load(Ordering::Acquire) == 1
                    && core.files.watch_subscriber_count(0, &watched_a) == 1
                    && files_b.read_with(cx, |v, _| v.watch_registration().is_idle())
            });
        }

        // Survivor on repo_a keeps receiving edits; files_b still owns repo_b.
        assert_eq!(core.files.watch_subscriber_count(0, &watched_a), 1);
        assert_eq!(core.files.watch_subscriber_count(0, &repo_b), 1);
        assert_survivor_receives_live_edit(&mut cx, &view_a, &watched_a, "switch-check.txt");

        // Releasing both drops counts to 0.
        files_b.update(&mut cx, |v, cx| v.set_shown(false, cx));
        view_a.update(&mut cx, |v, cx| v.set_shown(false, cx));
        wait_until(&mut cx, "both roots unwatched", |_| {
            core.files.watch_subscriber_count(0, &watched_a) == 0
                && core.files.watch_subscriber_count(0, &repo_b) == 0
                && core.files.watched_roots().is_empty()
        });
    }
}

#[test]
fn status_failure_after_watch_success_retains_ownership_and_releases_on_teardown() {
    for kind in [
        ConsumerKind::FilesView,
        ConsumerKind::UnifiedViewer,
        ConsumerKind::CheckoutBadges,
        ConsumerKind::DirtyTracker,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let (mut cx, store, core, transport) = setup_store(temp.path(), &repo, None);
        let (view_a, _viewer_a, watched_root) = start_survivor_a(&mut cx, &core, &transport, &repo);
        assert_eq!(core.files.watch_subscriber_count(0, &watched_root), 1);

        // `files_watch` succeeds, then `files_watched_status` fails!
        transport
            .fail_next_watched_status_calls
            .store(1, Ordering::Release);
        let handle_b =
            ConsumerHandle::start(kind, &mut cx, &store, &watched_root, view_a.entity_id());
        wait_until(
            &mut cx,
            "watch succeeds and status fails while retaining watch ownership",
            |cx| {
                transport.watched_status_err.load(Ordering::Acquire) == 1
                    && core.files.watch_subscriber_count(0, &watched_root) == 2
                    && handle_b.is_confirmed(cx, &watched_root)
            },
        );
        if let ConsumerHandle::Files {
            view: ref view_b, ..
        } = handle_b
        {
            wait_until(&mut cx, "FilesView surfaces status_error", |cx| {
                view_b.read_with(cx, |v, _| v.status_error.is_some())
            });
        }

        // Teardown MUST release B's acquired count (2 -> 1), preserving survivor A.
        handle_b.teardown(TeardownMode::Hide, &watched_root, &mut cx);
        wait_until(
            &mut cx,
            "teardown releases confirmed count after status failure",
            |_| {
                transport.unwatch_calls.load(Ordering::Acquire) == 1
                    && core.files.watch_subscriber_count(0, &watched_root) == 1
            },
        );
        assert_survivor_receives_live_edit(&mut cx, &view_a, &watched_root, "post-status-err.txt");

        view_a.update(&mut cx, |v, cx| v.set_shown(false, cx));
        wait_until(&mut cx, "survivor A final release", |_| {
            core.files.watch_subscriber_count(0, &watched_root) == 0
                && core.files.watched_roots().is_empty()
        });
        assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 2);
    }

    // ChangesView: when `files_watch` fails, opening snapshot still runs as fallback and hide emits 0 unwatches.
    let temp = tempfile::tempdir().unwrap();
    let repo = init_repo(&temp.path().join("repo"));
    std::fs::write(repo.join("dirty.txt"), "dirty\n").unwrap();
    let (mut cx, store, core, transport) = setup_store(temp.path(), &repo, None);
    let (view_a, _viewer_a, watched_root) = start_survivor_a(&mut cx, &core, &transport, &repo);
    transport.fail_next_watch_calls.store(1, Ordering::Release);
    let viewer_c = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
    let changes_c = cx.new(|cx| ChangesView::new(session_ctx("sess-b"), viewer_c.clone(), cx));
    changes_c.update(&mut cx, |v, cx| v.set_shown(true, cx));
    wait_until(
        &mut cx,
        "ChangesView fallback opening snapshot completes after failed watch",
        |cx| {
            transport.watch_err.load(Ordering::Acquire) == 1
                && changes_c.read_with(cx, |v, _| {
                    v.snapshot_launches() == 1 && v.in_flight_snapshot_seq().is_none()
                })
        },
    );
    assert!(changes_c.read_with(&cx, |v, _| v.watched().is_none()));
    changes_c.update(&mut cx, |v, cx| v.set_shown(false, cx));
    wait_until(&mut cx, "ChangesView watch idle after hide", |cx| {
        changes_c.read_with(cx, |v, _| v.watch_registration().is_idle())
    });
    assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 0);
    assert_eq!(core.files.watch_subscriber_count(0, &watched_root), 1);
    drop(store);
    view_a.update(&mut cx, |v, cx| v.set_shown(false, cx));
    wait_until(&mut cx, "survivor A released", |_| {
        core.files.watched_roots().is_empty()
    });
}

#[test]
fn timeout_after_daemon_subscribe_never_unwatches_or_retries_and_disconnect_reaps() {
    for kind in [
        ConsumerKind::ChangesView,
        ConsumerKind::FilesView,
        ConsumerKind::UnifiedViewer,
        ConsumerKind::CheckoutBadges,
        ConsumerKind::DirtyTracker,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let (mut cx, store, core, transport) = setup_store(temp.path(), &repo, None);
        let (view_a, _viewer_a, watched_root) = start_survivor_a(&mut cx, &core, &transport, &repo);
        assert_eq!(core.files.watch_subscriber_count(0, &watched_root), 1);

        // Daemon subscribes (count 1 -> 2), then caller receives a timeout error!
        transport
            .timeout_after_subscribe_calls
            .store(1, Ordering::Release);
        let handle_b =
            ConsumerHandle::start(kind, &mut cx, &store, &watched_root, view_a.entity_id());
        wait_until(&mut cx, "timeout after subscribe settles", |cx| {
            transport.watch_err.load(Ordering::Acquire) == 1 && handle_b.is_watch_idle(cx)
        });
        assert_eq!(core.files.watch_subscriber_count(0, &watched_root), 2);
        assert!(!handle_b.is_confirmed(&cx, &watched_root));
        assert!(handle_b.has_failed(&cx, &watched_root));
        assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 0);

        // Repeated syncs must NOT auto-retry `files_watch`.
        let calls_after_timeout = transport.watch_calls.load(Ordering::Acquire);
        handle_b.retrigger_same_demand(&mut cx, &watched_root, view_a.entity_id());
        cx.run_until_parked();
        assert_eq!(
            transport.watch_calls.load(Ordering::Acquire),
            calls_after_timeout,
            "{kind:?} must not auto-retry after post-subscribe timeout"
        );

        // Teardown of unconfirmed B must NOT emit a compensating unwatch.
        handle_b.teardown(TeardownMode::Hide, &watched_root, &mut cx);
        assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 0);
        assert_survivor_receives_live_edit(&mut cx, &view_a, &watched_root, "post-timeout.txt");

        // Releasing A decrements A's own confirmed count (2 -> 1); disconnect reaps B's unconfirmed count (1 -> 0).
        view_a.update(&mut cx, |v, cx| v.set_shown(false, cx));
        wait_until(&mut cx, "survivor A unwatch completes", |_| {
            transport.unwatch_calls.load(Ordering::Acquire) == 1
                && core.files.watch_subscriber_count(0, &watched_root) == 1
        });
        core.files.client_gone(0);
        assert_eq!(core.files.watch_subscriber_count(0, &watched_root), 0);
        assert!(core.files.watched_roots().is_empty());
    }
}

#[test]
fn reconnect_ordering_and_lag_vs_reconnect_preserve_balanced_counts_across_consumers() {
    for kind in [
        ConsumerKind::ChangesView,
        ConsumerKind::FilesView,
        ConsumerKind::UnifiedViewer,
        ConsumerKind::CheckoutBadges,
        ConsumerKind::DirtyTracker,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core_old = store.read_with(&cx, |s, _| s.test_core.clone());
        seed_repo_db(&core_old, &repo, None);
        let core_repl_1 = new_replacement_core(&temp.path().join("repl-1"), &repo);
        let core_repl_2 = new_replacement_core(&temp.path().join("repl-2"), &repo);
        let core_repl_3 = new_replacement_core(&temp.path().join("repl-3"), &repo);

        let conn_old = ControlledTransport::new(core_old.clone());
        let conn_repl_1 = ControlledTransport::new(core_repl_1.clone());
        let conn_repl_2 = ControlledTransport::new(core_repl_2.clone());
        let conn_repl_3 = ControlledTransport::new(core_repl_3.clone());
        let swappable = SwappableTransport::new(Arc::clone(&conn_old));

        store.update(&mut cx, |store, cx| {
            store.set_watch_connection_for_test(
                DaemonClient::new(Arc::clone(&swappable) as Arc<dyn Transport>),
                Some(Arc::clone(&swappable) as Arc<dyn runner_app::bootstrap::ConnectionPin>),
            );
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));
        let owner_entity = cx.new(|_| gpui::Empty);
        let owner_id = owner_entity.entity_id();

        // Case A: Initial watch on conn_old (gen 0) succeeds, then lag (`Resync { rewatch: false }`)
        // must NOT re-register `files_watch`, then reconnect to conn_repl_1 (gen 1) discards gen 0
        // without unwatching and registers ONCE on conn_repl_1.
        let handle = ConsumerHandle::start(kind, &mut cx, &store, &repo, owner_id);
        wait_until(&mut cx, "Case A initial watch confirmed on gen 0", |cx| {
            core_old.files.watch_subscriber_count(0, &repo) == 1
                && handle.is_confirmed(cx, &repo)
                && handle.is_watch_idle(cx)
        });
        assert_eq!(conn_old.watch_calls.load(Ordering::Acquire), 1);

        // Lag on intact connection: must NOT call files_watch again!
        handle.deliver_resync(false, &mut cx);
        cx.run_until_parked();
        wait_until(&mut cx, "Case A lag settles without rewatch", |cx| {
            handle.is_watch_idle(cx)
        });
        assert_eq!(
            conn_old.watch_calls.load(Ordering::Acquire),
            1,
            "{kind:?} lag must not re-subscribe files_watch"
        );
        assert_eq!(core_old.files.watch_subscriber_count(0, &repo), 1);

        // Swap to conn_repl_1 (gen 1) and deliver reconnect event.
        swappable.swap_to(Arc::clone(&conn_repl_1));
        handle.deliver_resync(true, &mut cx);
        wait_until(&mut cx, "Case A rewatches once on conn_repl_1", |cx| {
            core_repl_1.files.watch_subscriber_count(0, &repo) == 1
                && handle.is_confirmed(cx, &repo)
                && handle.is_watch_idle(cx)
        });
        assert_eq!(conn_repl_1.watch_calls.load(Ordering::Acquire), 1);
        assert_eq!(conn_repl_1.unwatch_calls.load(Ordering::Acquire), 0);
        assert_eq!(conn_old.unwatch_calls.load(Ordering::Acquire), 0);

        // Hide -> releases conn_repl_1 count to 0.
        handle.hide(&mut cx);
        wait_until(&mut cx, "Case A hide releases conn_repl_1", |cx| {
            core_repl_1.files.watch_subscriber_count(0, &repo) == 0 && handle.is_watch_idle(cx)
        });
        assert_eq!(conn_repl_1.unwatch_calls.load(Ordering::Acquire), 1);
        drop(handle);

        // Case B: Transport advances to conn_repl_2 (gen 2) BEFORE `Resync { rewatch: true }`
        // reaches GPUI. Consumer starts & holds `before_watch_gate` already pinned to gen 2;
        // arriving `Resync { rewatch: true }` must NOT double-register on conn_repl_2!
        let (b_entered, b_release) = conn_repl_2.stage_before_watch_gate();
        swappable.swap_to(Arc::clone(&conn_repl_2));
        let handle_b = ConsumerHandle::start(kind, &mut cx, &store, &repo, owner_id);
        wait_gate(&mut cx, &b_entered, "Case B watch held on gen 2");

        handle_b.deliver_resync(true, &mut cx);
        cx.run_until_parked();
        b_release.send(()).unwrap();
        wait_until(&mut cx, "Case B settles with single watch on gen 2", |cx| {
            core_repl_2.files.watch_subscriber_count(0, &repo) == 1
                && handle_b.is_confirmed(cx, &repo)
                && handle_b.is_watch_idle(cx)
        });
        assert_eq!(
            conn_repl_2.watch_calls.load(Ordering::Acquire),
            1,
            "{kind:?} must not double-subscribe when generation advanced before reconnect event"
        );
        assert_eq!(conn_repl_2.unwatch_calls.load(Ordering::Acquire), 0);

        // Also verify a SECOND reconnect event while already confirmed on gen 2 does NOT double-register!
        handle_b.deliver_resync(true, &mut cx);
        wait_until(
            &mut cx,
            "Case B duplicate reconnect stays single count",
            |cx| handle_b.is_watch_idle(cx),
        );
        assert_eq!(conn_repl_2.watch_calls.load(Ordering::Acquire), 1);
        assert_eq!(core_repl_2.files.watch_subscriber_count(0, &repo), 1);

        handle_b.hide(&mut cx);
        wait_until(&mut cx, "Case B hide releases conn_repl_2 to 0", |cx| {
            core_repl_2.files.watch_subscriber_count(0, &repo) == 0 && handle_b.is_watch_idle(cx)
        });
        drop(handle_b);

        // Case C: Old daemon (conn_repl_2, gen 2) accepts `files_watch` and holds `Ok` while
        // reconnect swaps to conn_repl_3 (gen 3) AND an independent subscriber registers on
        // conn_repl_3. Delivering stale gen-2 `Ok` must NEVER unwatch conn_repl_3; consumer
        // restores once on gen 3, and releasing consumer leaves independent subscriber intact!
        let (c_entered, c_release) = conn_repl_2.stage_after_watch_gate();
        let handle_c = ConsumerHandle::start(kind, &mut cx, &store, &repo, owner_id);
        wait_gate(&mut cx, &c_entered, "Case C after_watch_gate on gen 2");
        assert_eq!(core_repl_2.files.watch_subscriber_count(0, &repo), 1);

        swappable.swap_to(Arc::clone(&conn_repl_3));
        let independent_client = DaemonClient::new(Arc::clone(&conn_repl_3) as Arc<dyn Transport>);
        independent_client.files_watch(&repo).unwrap();
        assert_eq!(core_repl_3.files.watch_subscriber_count(0, &repo), 1);

        handle_c.deliver_resync(true, &mut cx);
        c_release.send(()).unwrap();
        wait_until(
            &mut cx,
            "Case C consumer confirmed on gen 3 alongside independent subscriber",
            |cx| {
                core_repl_3.files.watch_subscriber_count(0, &repo) == 2
                    && handle_c.is_confirmed(cx, &repo)
                    && handle_c.is_watch_idle(cx)
            },
        );
        assert_eq!(conn_repl_3.unwatch_calls.load(Ordering::Acquire), 0);

        handle_c.hide(&mut cx);
        wait_until(
            &mut cx,
            "Case C hide decrements only consumer's own watch on gen 3",
            |cx| {
                core_repl_3.files.watch_subscriber_count(0, &repo) == 1
                    && handle_c.is_watch_idle(cx)
            },
        );
        assert_eq!(conn_repl_3.unwatch_calls.load(Ordering::Acquire), 1);
        drop(handle_c);

        // Final release of independent subscriber drops gen 3 to 0.
        independent_client.files_unwatch(&repo).unwrap();
        assert_eq!(core_repl_3.files.watch_subscriber_count(0, &repo), 0);
        assert!(core_repl_3.files.watched_roots().is_empty());
    }
}

#[test]
fn pre_rpc_reconnect_skips_stale_watch_and_restores_once_on_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let repo = init_repo(&temp.path().join("repo"));
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core_old = store.read_with(&cx, |s, _| s.test_core.clone());
    seed_repo_db(&core_old, &repo, None);
    let core_repl = new_replacement_core(&temp.path().join("repl"), &repo);

    let conn_old = ControlledTransport::new(core_old.clone());
    let conn_repl = ControlledTransport::new(core_repl.clone());
    let swappable = SwappableTransport::new(Arc::clone(&conn_old));

    store.update(&mut cx, |store, cx| {
        store.set_watch_connection_for_test(
            DaemonClient::new(Arc::clone(&swappable) as Arc<dyn Transport>),
            Some(Arc::clone(&swappable) as Arc<dyn runner_app::bootstrap::ConnectionPin>),
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));

    let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
    let view = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer.clone(), cx));
    wait_until(&mut cx, "view resolved root while hidden", |cx| {
        view.read_with(cx, |v, _| v.root().is_some())
    });

    // Stage pre_watch_gate before showing so worker stalls before the pre-RPC generation check.
    let (pre_entered, pre_release) =
        view.read_with(&cx, |v, _| v.watch_registration().stage_pre_watch_gate());
    view.update(&mut cx, |v, cx| v.set_shown(true, cx));
    wait_gate(&mut cx, &pre_entered, "worker stalled at pre_watch_gate");

    // Advance generation BEFORE releasing gate AND BEFORE any reconnect event arrives!
    // Continuing demand must still restore once on conn_repl without touching conn_old.
    swappable.swap_to(Arc::clone(&conn_repl));
    pre_release.send(()).unwrap();
    wait_until(
        &mut cx,
        "pre-RPC generation advance restores demand once on replacement",
        |cx| {
            core_repl.files.watch_subscriber_count(0, &repo) == 1
                && view.read_with(cx, |v, _| {
                    v.watched().is_some() && v.watch_registration().is_idle()
                })
        },
    );
    assert_eq!(
        conn_old.watch_calls.load(Ordering::Acquire),
        0,
        "stale pre-RPC worker must never call files_watch on superseded conn_old"
    );
    assert_eq!(conn_repl.watch_calls.load(Ordering::Acquire), 1);

    // Late `Resync { rewatch: true }` arriving after gen-1 already confirmed must NOT double-register.
    view.update(&mut cx, |v, cx| {
        v.receive(FilesEvent::Resync { rewatch: true }, cx);
    });
    wait_until(&mut cx, "late Resync settles cleanly", |cx| {
        view.read_with(cx, |v, _| v.watch_registration().is_idle())
    });
    assert_eq!(conn_repl.watch_calls.load(Ordering::Acquire), 1);
    assert_eq!(core_repl.files.watch_subscriber_count(0, &repo), 1);

    // Hide releases replacement cleanly.
    view.update(&mut cx, |v, cx| v.set_shown(false, cx));
    wait_until(&mut cx, "replacement unwatched cleanly", |cx| {
        core_repl.files.watch_subscriber_count(0, &repo) == 0
            && view.read_with(cx, |v, _| v.watch_registration().is_idle())
    });
    assert_eq!(conn_repl.unwatch_calls.load(Ordering::Acquire), 1);
}

#[test]
fn hide_or_drop_after_generation_advance_before_reconnect_event_never_unwatches_replacement() {
    for teardown in [TeardownMode::Hide, TeardownMode::Drop] {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core_old = store.read_with(&cx, |s, _| s.test_core.clone());
        seed_repo_db(&core_old, &repo, None);
        let core_repl = new_replacement_core(&temp.path().join("repl"), &repo);

        let conn_old = ControlledTransport::new(core_old.clone());
        let conn_repl = ControlledTransport::new(core_repl.clone());
        let swappable = SwappableTransport::new(Arc::clone(&conn_old));

        store.update(&mut cx, |store, cx| {
            store.set_watch_connection_for_test(
                DaemonClient::new(Arc::clone(&swappable) as Arc<dyn Transport>),
                Some(Arc::clone(&swappable) as Arc<dyn runner_app::bootstrap::ConnectionPin>),
            );
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));

        let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
        let view = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer.clone(), cx));
        view.update(&mut cx, |v, cx| v.set_shown(true, cx));
        wait_until(&mut cx, "view confirmed on conn_old", |cx| {
            core_old.files.watch_subscriber_count(0, &repo) == 1
                && view.read_with(cx, |v, _| {
                    v.watched().is_some() && v.watch_registration().is_idle()
                })
        });

        // Transport swaps to conn_repl and an independent subscriber watches on conn_repl.
        // No `Resync` event has reached `view` yet!
        swappable.swap_to(Arc::clone(&conn_repl));
        let survivor_client = DaemonClient::new(Arc::clone(&conn_repl) as Arc<dyn Transport>);
        survivor_client.files_watch(&repo).unwrap();
        assert_eq!(core_repl.files.watch_subscriber_count(0, &repo), 1);

        // Hide or drop `view` before `Resync` arrives: must discard superseded gen-0 ownership
        // without issuing `files_unwatch` on `conn_repl` (or `conn_old`).
        let observer = view.read_with(&cx, |v, _| v.watch_registration().observer());
        match teardown {
            TeardownMode::Hide => {
                view.update(&mut cx, |v, cx| v.set_shown(false, cx));
                wait_until(&mut cx, "hidden view idle", |cx| {
                    view.read_with(cx, |v, _| v.watch_registration().is_idle())
                });
                drop(view);
            }
            TeardownMode::Drop => {
                drop(view);
            }
        }
        drop(viewer);
        cx.update(|_| {});
        wait_until(
            &mut cx,
            "view registration released and idle after hide/drop",
            |_| observer.is_released() && observer.is_idle(),
        );

        assert_eq!(conn_repl.unwatch_calls.load(Ordering::Acquire), 0);
        assert_eq!(conn_old.unwatch_calls.load(Ordering::Acquire), 0);
        assert_eq!(core_repl.files.watch_subscriber_count(0, &repo), 1);

        survivor_client.files_unwatch(&repo).unwrap();
        assert!(core_repl.files.watched_roots().is_empty());
    }
}

#[test]
fn checkout_badges_clears_stale_nonzero_count_on_failed_reconnect_and_retains_watch_on_status_error(
) {
    let temp = tempfile::tempdir().unwrap();
    let repo = init_repo(&temp.path().join("repo"));
    std::fs::write(repo.join("a.txt"), "dirty\n").unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core_old = store.read_with(&cx, |s, _| s.test_core.clone());
    seed_repo_db(&core_old, &repo, None);
    let core_repl_1 = new_replacement_core(&temp.path().join("repl-1"), &repo);
    let core_repl_2 = new_replacement_core(&temp.path().join("repl-2"), &repo);
    let core_repl_3 = new_replacement_core(&temp.path().join("repl-3"), &repo);
    let core_repl_4 = new_replacement_core(&temp.path().join("repl-4"), &repo);

    let conn_old = ControlledTransport::new(core_old.clone());
    let conn_repl_1 = ControlledTransport::new(core_repl_1.clone());
    let conn_repl_2 = ControlledTransport::new(core_repl_2.clone());
    let conn_repl_3 = ControlledTransport::new(core_repl_3.clone());
    let conn_repl_4 = ControlledTransport::new(core_repl_4.clone());
    let swappable = SwappableTransport::new(Arc::clone(&conn_old));

    store.update(&mut cx, |store, cx| {
        store.set_watch_connection_for_test(
            DaemonClient::new(Arc::clone(&swappable) as Arc<dyn Transport>),
            Some(Arc::clone(&swappable) as Arc<dyn runner_app::bootstrap::ConnectionPin>),
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));

    let owner = cx.new(|_| gpui::Empty);
    let owner_notifications = Arc::new(AtomicUsize::new(0));
    let _owner_obs = cx.update(|cx| {
        let count = Arc::clone(&owner_notifications);
        cx.observe(&owner, move |_, _| {
            count.fetch_add(1, Ordering::AcqRel);
        })
    });

    let client = store.read_with(&cx, |s, _| s.client.clone());
    let badges = cx.update(|cx| checkout_badges(&client, cx));
    let hub = cx.update(|cx| super::hub(&client, cx));
    let win = cx.add_window(|_, _| gpui::Empty);
    let key = BadgeConsumerKey::Pane {
        window_id: win.window_id(),
        tab_id: "tab-1".into(),
        pane_id: "pane-1".into(),
    };

    use runner_core::protocol::files::{FilesStatusChanged, GitStatus, FILES_STATUS_EVENT};

    let mut old_events = core_old.events.subscribe();
    badges.update(&mut cx, |svc, cx| {
        svc.set_consumer(key.clone(), owner.entity_id(), repo.clone(), cx);
    });
    wait_until(&mut cx, "initial nonzero badge established", |cx| {
        core_old.files.watch_subscriber_count(0, &repo) == 1
            && conn_old.watched_status_done.load(Ordering::Acquire) >= 1
            && badges.read_with(cx, |b, _| {
                b.review_count(&key) == Some(1) && b.all_registrations_idle()
            })
    });
    wait_until(
        &mut cx,
        "conn_old initial FILES_STATUS_EVENT drained",
        |_| {
            std::iter::from_fn(|| old_events.try_recv().ok()).any(|event| {
                event.name == FILES_STATUS_EVENT
                    && serde_json::from_value::<FilesStatusChanged>(event.payload)
                        .is_ok_and(|update| update.root == repo)
            })
        },
    );
    // Simulate the old daemon connection closing before reconnect and flush FilesHub's
    // background subscription thread with a FIFO marker event so no queued `initial: true`
    // event from `core_old` can arrive after `Resync { rewatch: true }`.
    core_old.files.client_gone(0);
    let marker_status = GitStatus {
        review_count: Some(2),
        ..Default::default()
    };
    core_old.events.emit(
        FILES_STATUS_EVENT,
        &FilesStatusChanged {
            root: repo.clone(),
            status: marker_status,
            watch_id: 0,
            flush_seq: None,
            initial: false,
        },
    );
    wait_until(
        &mut cx,
        "FilesHub drained core_old events through marker",
        |cx| badges.read_with(cx, |b, _| b.review_count(&key) == Some(2)),
    );
    cx.run_until_parked();

    // Subcase A: reconnect `files_watch` fails -> stale nonzero badge clears to `None` and notifies
    // the owner while keeping watch ownership unconfirmed (0 unwatches).
    let notifies_before = owner_notifications.load(Ordering::Acquire);
    conn_repl_1
        .fail_next_watch_calls
        .store(1, Ordering::Release);
    swappable.swap_to(Arc::clone(&conn_repl_1));
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::Resync { rewatch: true });
    });
    wait_until(
        &mut cx,
        "failed reconnect watch clears stale badge and notifies owner",
        |cx| {
            conn_repl_1.watch_err.load(Ordering::Acquire) == 1
                && owner_notifications.load(Ordering::Acquire) > notifies_before
                && badges.read_with(cx, |b, _| {
                    b.review_count(&key).is_none()
                        && b.all_registrations_idle()
                        && b.watch_registration(&repo)
                            .is_some_and(|reg| reg.has_failed() && !reg.is_confirmed())
                })
        },
    );
    assert_eq!(conn_repl_1.unwatch_calls.load(Ordering::Acquire), 0);
    assert_eq!(core_repl_1.files.watch_subscriber_count(0, &repo), 0);

    // Subcase B: recover nonzero badge on `conn_repl_2`, then reconnect to `conn_repl_3` where
    // `files_watch` succeeds and `files_watched_status` fails -> stale nonzero badge clears to
    // `None` and notifies owner while RETAINING confirmed watch ownership on `conn_repl_3`.
    swappable.swap_to(Arc::clone(&conn_repl_2));
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::Resync { rewatch: true });
    });
    wait_until(&mut cx, "badge recovers to Some(1) on conn_repl_2", |cx| {
        core_repl_2.files.watch_subscriber_count(0, &repo) == 1
            && badges.read_with(cx, |b, _| {
                b.review_count(&key) == Some(1) && b.all_registrations_idle()
            })
    });

    let notifies_before = owner_notifications.load(Ordering::Acquire);
    conn_repl_3
        .fail_next_watched_status_calls
        .store(1, Ordering::Release);
    swappable.swap_to(Arc::clone(&conn_repl_3));
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::Resync { rewatch: true });
    });
    wait_until(
        &mut cx,
        "failed watched_status on reconnect clears stale badge while keeping confirmed watch",
        |cx| {
            conn_repl_3.watched_status_err.load(Ordering::Acquire) == 1
                && owner_notifications.load(Ordering::Acquire) > notifies_before
                && core_repl_3.files.watch_subscriber_count(0, &repo) == 1
                && badges.read_with(cx, |b, _| {
                    b.review_count(&key).is_none()
                        && b.all_registrations_idle()
                        && b.watch_registration(&repo)
                            .is_some_and(|reg| reg.is_confirmed())
                })
        },
    );
    assert_eq!(conn_repl_3.unwatch_calls.load(Ordering::Acquire), 0);

    // Removing the consumer releases the confirmed watch on `conn_repl_3` once.
    badges.update(&mut cx, |svc, cx| svc.remove_consumer(&key, cx));
    wait_until(
        &mut cx,
        "detaching consumer releases confirmed watch after status failure",
        |cx| {
            conn_repl_3.unwatch_calls.load(Ordering::Acquire) == 1
                && core_repl_3.files.watch_subscriber_count(0, &repo) == 0
                && badges.read_with(cx, |b, _| b.all_registrations_idle())
        },
    );

    // Re-attaching onto `conn_repl_4` with a failed watch and detaching emits 0 unwatches.
    conn_repl_4
        .fail_next_watch_calls
        .store(1, Ordering::Release);
    swappable.swap_to(Arc::clone(&conn_repl_4));
    badges.update(&mut cx, |svc, cx| {
        svc.set_consumer(key.clone(), owner.entity_id(), repo.clone(), cx);
    });
    wait_until(&mut cx, "conn_repl_4 watch failure settles", |cx| {
        conn_repl_4.watch_err.load(Ordering::Acquire) == 1
            && badges.read_with(cx, |b, _| b.all_registrations_idle())
    });
    badges.update(&mut cx, |svc, cx| svc.remove_consumer(&key, cx));
    wait_until(&mut cx, "detaching after failed watch stays idle", |cx| {
        badges.read_with(cx, |b, _| b.all_registrations_idle())
    });
    assert_eq!(conn_repl_4.unwatch_calls.load(Ordering::Acquire), 0);
    assert_eq!(core_repl_4.files.watch_subscriber_count(0, &repo), 0);
}

#[test]
fn files_view_wsl_stopped_to_root_mode_transition_clears_dormant_watch_failure_once() {
    use super::tree::PreparedStatus;
    use runner_core::protocol::files::GitStatus;

    // Case 1: dormant `WslStopped` watch fails, then same-path `WslStopped -> Root` wake clears
    // the dormant failure once, acquires the watch, and reads initial status.
    {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let (mut cx, _store, core, transport) = setup_store(temp.path(), &repo, None);

        *transport.wsl_stopped_root.lock().unwrap() = Some(repo.clone());
        transport.fail_next_watch_calls.store(1, Ordering::Release);

        let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
        let view = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer.clone(), cx));
        view.update(&mut cx, |v, cx| v.set_shown(true, cx));
        wait_until(&mut cx, "dormant WslStopped watch failure settles", |cx| {
            transport.watch_err.load(Ordering::Acquire) == 1
                && view.read_with(cx, |v, _| v.watch_registration().is_idle())
        });
        assert!(view.read_with(&cx, |v, _| v.watch_registration().has_failed()));
        assert!(view.read_with(&cx, |v, _| v.watched().is_none()));
        assert_eq!(transport.watch_calls.load(Ordering::Acquire), 1);
        assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 0);
        assert_eq!(core.files.watch_subscriber_count(0, &repo), 0);

        // Staying in `WslStopped` on re-resolve must not auto-retry `files_watch`.
        let root_calls_before = transport.files_root_calls.load(Ordering::Acquire);
        view.update(&mut cx, |v, cx| {
            v.receive(
                FilesEvent::Status {
                    root: repo.clone(),
                    status: PreparedStatus::new(GitStatus::default()),
                    watch_id: 0,
                    flush_seq: None,
                    initial: true,
                },
                cx,
            );
        });
        wait_until(
            &mut cx,
            "WslStopped re-resolve settles without retrying files_watch",
            |cx| {
                transport.files_root_calls.load(Ordering::Acquire) > root_calls_before
                    && view.read_with(cx, |v, _| {
                        v.watch_registration().is_idle() && v.watch_registration().has_failed()
                    })
            },
        );
        assert_eq!(transport.watch_calls.load(Ordering::Acquire), 1);

        // Same-path `WslStopped -> Root` wake clears the dormant failure latch ONCE and loads status.
        *transport.wsl_stopped_root.lock().unwrap() = None;
        view.update(&mut cx, |v, cx| {
            v.receive(
                FilesEvent::Status {
                    root: repo.clone(),
                    status: PreparedStatus::new(GitStatus::default()),
                    watch_id: 0,
                    flush_seq: None,
                    initial: true,
                },
                cx,
            );
        });
        wait_until(
            &mut cx,
            "same-path WslStopped -> Root transition acquires watch and loads status",
            |cx| {
                transport.watch_ok.load(Ordering::Acquire) == 1
                    && core.files.watch_subscriber_count(0, &repo) == 1
                    && view.read_with(cx, |v, _| {
                        v.watched().as_deref() == Some(repo.as_path())
                            && v.git_status().is_some()
                            && v.status_error.is_none()
                            && v.watch_registration().is_idle()
                    })
            },
        );
        assert_eq!(transport.watch_calls.load(Ordering::Acquire), 2);
        assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 0);

        view.update(&mut cx, |v, cx| v.set_shown(false, cx));
        wait_until(&mut cx, "woken FilesView releases watch on hide", |cx| {
            transport.unwatch_calls.load(Ordering::Acquire) == 1
                && core.files.watch_subscriber_count(0, &repo) == 0
                && view.read_with(cx, |v, _| v.watch_registration().is_idle())
        });
    }

    // Case 2: both dormant `WslStopped` and post-wake `Root` watch attempts fail -> tries ONCE
    // on the mode transition, surfaces `status_error`, never auto-retries, and emits 0 unwatches.
    {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let (mut cx, _store, core, transport) = setup_store(temp.path(), &repo, None);

        *transport.wsl_stopped_root.lock().unwrap() = Some(repo.clone());
        transport.fail_next_watch_calls.store(2, Ordering::Release);

        let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
        let view = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer.clone(), cx));
        view.update(&mut cx, |v, cx| v.set_shown(true, cx));
        wait_until(
            &mut cx,
            "dormant WslStopped failure settles (case 2)",
            |cx| {
                transport.watch_err.load(Ordering::Acquire) == 1
                    && view.read_with(cx, |v, _| v.watch_registration().is_idle())
            },
        );

        *transport.wsl_stopped_root.lock().unwrap() = None;
        view.update(&mut cx, |v, cx| {
            v.receive(
                FilesEvent::Status {
                    root: repo.clone(),
                    status: PreparedStatus::new(GitStatus::default()),
                    watch_id: 0,
                    flush_seq: None,
                    initial: true,
                },
                cx,
            );
        });
        wait_until(
            &mut cx,
            "post-wake Root failure surfaces status_error without auto-retry",
            |cx| {
                transport.watch_err.load(Ordering::Acquire) == 2
                    && view.read_with(cx, |v, _| {
                        v.root().is_some()
                            && v.status_error.is_some()
                            && v.watched().is_none()
                            && v.watch_registration().has_failed()
                            && v.watch_registration().is_idle()
                    })
            },
        );
        assert_eq!(transport.watch_calls.load(Ordering::Acquire), 2);
        assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 0);

        // Further RootChanged / re-resolve at the same Root must not auto-retry `files_watch`.
        let root_calls_before = transport.files_root_calls.load(Ordering::Acquire);
        view.update(&mut cx, |v, cx| {
            v.receive(
                FilesEvent::RootChanged {
                    subject: PanelSubject::Session("sess-a".into()),
                    origin: viewer.entity_id(),
                },
                cx,
            );
        });
        wait_until(
            &mut cx,
            "Root re-resolve settles without retrying files_watch",
            |cx| {
                transport.files_root_calls.load(Ordering::Acquire) > root_calls_before
                    && view.read_with(cx, |v, _| {
                        v.watch_registration().is_idle() && v.watch_registration().has_failed()
                    })
            },
        );
        assert_eq!(transport.watch_calls.load(Ordering::Acquire), 2);

        view.update(&mut cx, |v, cx| v.set_shown(false, cx));
        wait_until(
            &mut cx,
            "hiding after failed post-wake watch stays idle",
            |cx| view.read_with(cx, |v, _| v.watch_registration().is_idle()),
        );
        assert_eq!(transport.unwatch_calls.load(Ordering::Acquire), 0);
        assert_eq!(core.files.watch_subscriber_count(0, &repo), 0);
    }
}
