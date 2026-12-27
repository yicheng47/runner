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
    files_root_wake_calls: AtomicUsize,
    changes_snapshot_calls: AtomicUsize,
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
            files_root_wake_calls: AtomicUsize::new(0),
            changes_snapshot_calls: AtomicUsize::new(0),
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
            Request::files_watch { root } => {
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
                if !should_fail
                    && self
                        .wsl_stopped_root
                        .lock()
                        .unwrap()
                        .as_deref()
                        .is_some_and(|wsl| {
                            wsl == root.as_path()
                                && runner_core::app_paths::is_wsl_unc_lexical(
                                    &wsl.to_string_lossy(),
                                )
                        })
                {
                    self.watch_ok.fetch_add(1, Ordering::AcqRel);
                    return Ok(Response::files_watch(Ok(())));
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
            Request::files_root_path { .. } => {
                self.files_root_calls.fetch_add(1, Ordering::AcqRel);
                if let Some(path) = self.wsl_stopped_root.lock().unwrap().clone() {
                    return Ok(Response::files_root_path(Ok(
                        runner_core::protocol::files::FilesRootOutcome::WslStopped {
                            path,
                            distro: "Ubuntu".into(),
                        },
                    )));
                }
                runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request)
            }
            Request::files_root_wake { .. } | Request::files_root_wake_path { .. } => {
                self.files_root_wake_calls.fetch_add(1, Ordering::AcqRel);
                *self.wsl_stopped_root.lock().unwrap() = None;
                runner_daemon::daemon::InProcessTransport(self.core.clone()).call(request)
            }
            Request::changes_snapshot { .. } => {
                self.changes_snapshot_calls.fetch_add(1, Ordering::AcqRel);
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
        let event = FilesEvent::local_resync(rewatch);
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
        v.receive(FilesEvent::local_resync(true), cx);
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
        cx.emit(FilesEvent::local_resync(true));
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
        cx.emit(FilesEvent::local_resync(true));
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
        cx.emit(FilesEvent::local_resync(true));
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
                FilesEvent::local_status(
                    repo.clone(),
                    PreparedStatus::new(GitStatus::default()),
                    0,
                    None,
                    true,
                ),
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
                FilesEvent::local_status(
                    repo.clone(),
                    PreparedStatus::new(GitStatus::default()),
                    0,
                    None,
                    true,
                ),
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
                FilesEvent::local_status(
                    repo.clone(),
                    PreparedStatus::new(GitStatus::default()),
                    0,
                    None,
                    true,
                ),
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
                    target: super::FilesTarget::Local,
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

#[test]
fn phase5_combined_two_windows_tree_viewer_changes_badges_dirty_and_worktrees() {
    use runner_core::protocol::files::FileStatus;

    let temp = tempfile::tempdir().unwrap();
    let repo_a_main = init_repo(&temp.path().join("repo-a"));
    let repo_b = init_repo(&temp.path().join("repo-b"));

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core_0 = store.read_with(&cx, |s, _| s.test_core.clone());
    // Use a linked worktree as the shared checkout so AppStore's worktree watcher ALSO
    // shares the exact same physical daemon RootWatch with FilesView, UnifiedViewer,
    // ChangesView, CheckoutBadgeService (2 windows + symlink), and DirtyTracker.
    let wt_a = core_0
        .files
        .worktree_create(&repo_a_main, "feat/shared", None)
        .unwrap();
    let repo_a = runner_core::app_paths::normalize_checkout_path(&wt_a.path);

    #[cfg(unix)]
    let repo_a_badge_path = {
        let link = temp.path().join("repo-a-symlink");
        std::os::unix::fs::symlink(&repo_a, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let repo_a_badge_path = repo_a.clone();

    seed_repo_db(&core_0, &repo_a, Some(&repo_b));
    let core_1 = new_replacement_core(&temp.path().join("repl-1"), &repo_a);
    {
        let conn = core_1.db.get().unwrap();
        let repo_b_sql = sql(&repo_b);
        conn.execute_batch(&format!(
            "INSERT INTO projects (id, name, cwd, position, created_at)
             VALUES ('proj-b', 'proj-b', '{repo_b_sql}', 1, '2026-12-26T00:00:00Z');
             INSERT INTO sessions (id, status, agent_runtime, agent_command, cwd, project_id)
             VALUES ('sess-c', 'stopped', 'shell', 'shell', '{repo_b_sql}', 'proj-b');"
        ))
        .unwrap();
    }

    let conn_0 = ControlledTransport::new(core_0.clone());
    let conn_1 = ControlledTransport::new(core_1.clone());
    let swappable = SwappableTransport::new(Arc::clone(&conn_0));

    store.update(&mut cx, |store, cx| {
        store.set_watch_connection_for_test(
            DaemonClient::new(Arc::clone(&swappable) as Arc<dyn Transport>),
            Some(Arc::clone(&swappable) as Arc<dyn runner_app::bootstrap::ConnectionPin>),
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));

    let client = store.read_with(&cx, |s, _| s.client.clone());
    let hub = cx.update(|cx| super::hub(&client, cx));
    let badges = cx.update(|cx| checkout_badges(&client, cx));
    let win_a = cx.add_window(|_, _| gpui::Empty);
    let win_b = cx.add_window(|_, _| gpui::Empty);
    let owner_a = cx.new(|_| gpui::Empty);
    let owner_b = cx.new(|_| gpui::Empty);
    let badge_key_a = BadgeConsumerKey::Pane {
        window_id: win_a.window_id(),
        tab_id: "tab-a".into(),
        pane_id: "pane-a".into(),
    };
    let badge_key_b = BadgeConsumerKey::Pane {
        window_id: win_b.window_id(),
        tab_id: "tab-b".into(),
        pane_id: "pane-b".into(),
    };

    // Window A: FilesView (tree) + CheckoutBadgeService (canonical path) + DirtyTracker.
    let viewer_a = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
    let files_a = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer_a.clone(), cx));
    files_a.update(&mut cx, |v, cx| v.set_shown(true, cx));

    let dirty_a = cx.new(DirtyTracker::new);
    dirty_a.update(&mut cx, |t, cx| {
        t.sync(&session_ctx("sess-a"), None, false, None, None, cx);
    });

    // Window B: standalone UnifiedViewer (`rail_watches = false`) + ChangesView +
    // CheckoutBadgeService (via symlink alias on Unix).
    let viewer_b = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
    wait_until(&mut cx, "viewer_b root resolved", |cx| {
        viewer_b.read_with(cx, |v, _| v.root_path().is_some())
    });
    viewer_b.update(&mut cx, |v, cx| {
        v.open_pinned_file("a.txt".into(), None, cx);
        v.set_shown(true, false, false, cx);
    });
    let changes_viewer_b = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
    wait_until(&mut cx, "changes_viewer_b root resolved", |cx| {
        changes_viewer_b.read_with(cx, |v, _| v.root_path().is_some())
    });
    changes_viewer_b.update(&mut cx, |v, cx| {
        v.open_pinned_file("a.txt".into(), None, cx);
        v.set_shown(true, true, true, cx);
    });
    let changes_b =
        cx.new(|cx| ChangesView::new(session_ctx("sess-b"), changes_viewer_b.clone(), cx));
    changes_b.update(&mut cx, |v, cx| v.set_shown(true, cx));

    badges.update(&mut cx, |svc, cx| {
        svc.set_consumer(badge_key_a.clone(), owner_a.entity_id(), repo_a.clone(), cx);
        svc.set_consumer(
            badge_key_b.clone(),
            owner_b.entity_id(),
            repo_a_badge_path.clone(),
            cx,
        );
    });

    // AppStore worktree watch consumer on the same checkout.
    store.update(&mut cx, |store, cx| {
        store.add_worktree_watch_consumer(cx);
    });

    // 1. All 6 watch owners share ONE daemon RootWatch on `repo_a` (even with symlink alias).
    wait_until(&mut cx, "all 6 consumers share one watch on repo_a", |cx| {
        core_0.files.watched_roots() == vec![repo_a.clone()]
            && core_0.files.watch_subscriber_count(0, &repo_a) == 6
            && files_a.read_with(cx, |v, _| {
                v.git_status().is_some() && v.watch_registration().is_idle()
            })
            && viewer_b.read_with(cx, |v, _| {
                v.git_status().is_some() && v.watch_registration().is_idle()
            })
            && changes_b.read_with(cx, |v, _| {
                v.uncommitted_count() == Some(0) && v.watch_registration().is_idle()
            })
            && changes_viewer_b.read_with(cx, |v, _| v.git_status().is_some() && !v.status_stale())
            && badges.read_with(cx, |b, _| {
                b.review_count(&badge_key_a) == Some(0)
                    && b.review_count(&badge_key_b) == Some(0)
                    && b.all_registrations_idle()
            })
            && dirty_a.read_with(cx, |t, _| {
                t.is_git == Some(true) && !t.dirty && t.watch.is_idle()
            })
            && core_0
                .files
                .watch_status_runs(&repo_a)
                .is_some_and(|n| n >= 1)
    });

    // Real file edit propagates to EVERY consumer across both windows via ONE shared RootWatch
    // with zero extra `files_status` RPCs and no duplicate daemon RootWatch.
    let status_calls_before = conn_0.status_calls.load(Ordering::Acquire);
    let runs_before = core_0.files.watch_status_runs(&repo_a).unwrap();
    let mut events_sub = core_0.events.subscribe();
    std::fs::write(repo_a.join("a.txt"), "initial\nedit-1\n").unwrap();
    wait_until(&mut cx, "all consumers receive real edit 1", |cx| {
        files_a.read_with(cx, |v, _| {
            v.git_status().is_some_and(|s| {
                s.entries
                    .iter()
                    .any(|e| e.path == "a.txt" && e.status == FileStatus::Modified)
            })
        }) && viewer_b.read_with(cx, |v, _| {
            v.git_status().is_some_and(|s| {
                s.entries
                    .iter()
                    .any(|e| e.path == "a.txt" && e.status == FileStatus::Modified)
            })
        }) && changes_b.read_with(cx, |v, _| v.uncommitted_count() == Some(1))
            && changes_viewer_b.read_with(cx, |v, _| {
                v.git_status().is_some_and(|s| {
                    s.entries
                        .iter()
                        .any(|e| e.path == "a.txt" && e.status == FileStatus::Modified)
                })
            })
            && badges.read_with(cx, |b, _| {
                b.review_count(&badge_key_a) == Some(1) && b.review_count(&badge_key_b) == Some(1)
            })
            && dirty_a.read_with(cx, |t, _| t.dirty)
    });
    assert_eq!(
        core_0.files.watched_roots(),
        vec![repo_a.clone()],
        "all consumers including symlinked badge must share one physical RootWatch"
    );
    assert_eq!(
        conn_0.status_calls.load(Ordering::Acquire),
        status_calls_before,
        "watcher flush must not trigger redundant files_status RPCs"
    );
    let mut watch_ids = std::collections::BTreeSet::new();
    while let Ok(ev) = events_sub.try_recv() {
        if ev.name == runner_core::protocol::files::FILES_STATUS_EVENT
            && let Ok(update) = serde_json::from_value::<
                runner_core::protocol::files::FilesStatusChanged,
            >(ev.payload)
            && update.root == repo_a
        {
            watch_ids.insert(update.watch_id);
        }
    }
    let runs_after = core_0.files.watch_status_runs(&repo_a).unwrap();
    assert!(
        runs_after > runs_before && watch_ids.len() == 1,
        "all 6 consumers must receive the edit from one shared RootWatch (runs {runs_before}->{runs_after}, watch_ids={watch_ids:?})"
    );

    // 2. Failure recovery: a new consumer fails `files_watch` on `repo_a`, then drops;
    //    no compensating unwatch runs and survivors stay live.
    let unwatch_before_fail = conn_0.unwatch_calls.load(Ordering::Acquire);
    conn_0.fail_next_watch_calls.store(1, Ordering::Release);
    let failing_viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
    let failing_view =
        cx.new(|cx| FilesView::new(session_ctx("sess-a"), failing_viewer.clone(), cx));
    failing_view.update(&mut cx, |v, cx| v.set_shown(true, cx));
    wait_until(&mut cx, "failing view settles failed", |cx| {
        conn_0.watch_err.load(Ordering::Acquire) == 1
            && failing_view.read_with(cx, |v, _| {
                v.watch_registration().has_failed() && v.watch_registration().is_idle()
            })
    });
    let failing_obs = failing_view.read_with(&cx, |v, _| v.watch_registration().observer());
    drop(failing_view);
    drop(failing_viewer);
    cx.update(|_| {});
    wait_until(&mut cx, "failed view dropped cleanly", |_| {
        failing_obs.is_released() && failing_obs.is_idle()
    });
    assert_eq!(
        conn_0.unwatch_calls.load(Ordering::Acquire),
        unwatch_before_fail
    );
    assert_eq!(core_0.files.watch_subscriber_count(0, &repo_a), 6);
    assert_survivor_receives_live_edit(&mut cx, &files_a, &repo_a, "after_fail.txt");

    // 3. Hidden view: hiding Window A's FilesView drops its registration while survivors stay current.
    files_a.update(&mut cx, |v, cx| v.set_shown(false, cx));
    wait_until(&mut cx, "hidden FilesView releases its watch", |cx| {
        core_0.files.watch_subscriber_count(0, &repo_a) == 5
            && files_a.read_with(cx, |v, _| {
                v.watched().is_none() && v.watch_registration().is_idle()
            })
    });
    std::fs::write(repo_a.join("while_hidden.txt"), "hidden\n").unwrap();
    wait_until(&mut cx, "survivors see edit while FilesView hidden", |cx| {
        viewer_b.read_with(cx, |v, _| {
            v.git_status()
                .is_some_and(|s| s.entries.iter().any(|e| e.path == "while_hidden.txt"))
        }) && badges.read_with(cx, |b, _| b.review_count(&badge_key_a) == Some(3))
    });
    // Re-showing Window A's FilesView catches up.
    files_a.update(&mut cx, |v, cx| v.set_shown(true, cx));
    wait_until(&mut cx, "re-shown FilesView catches up", |cx| {
        core_0.files.watch_subscriber_count(0, &repo_a) == 6
            && files_a.read_with(cx, |v, _| {
                v.git_status()
                    .is_some_and(|s| s.entries.iter().any(|e| e.path == "while_hidden.txt"))
                    && v.watch_registration().is_idle()
            })
    });

    // 4. Root replacement: Window A's FilesView switches `sess-a` from `repo_a` to `repo_b`.
    //    `FilesEvent::RootChanged` syncs Window A's DirtyTracker (`sess-a`) to `repo_b` too,
    //    so `repo_a` drops from 6 to 4, `repo_b` rises to 2, and survivors on `repo_a` stay live.
    files_a.update(&mut cx, |v, cx| v.set_root(Some(repo_b.clone()), cx));
    wait_until(
        &mut cx,
        "FilesView switches watch from repo_a to repo_b",
        |cx| {
            core_0.files.watch_subscriber_count(0, &repo_a) == 4
                && core_0.files.watch_subscriber_count(0, &repo_b) == 2
                && files_a.read_with(cx, |v, _| {
                    v.watched().as_deref() == Some(repo_b.as_path())
                        && v.watch_registration().is_idle()
                })
                && dirty_a.read_with(cx, |t, _| {
                    t.watch.confirmed_root().as_deref() == Some(repo_b.as_path())
                        && t.watch.is_idle()
                })
        },
    );
    std::fs::write(repo_a.join("after_replace.txt"), "replace\n").unwrap();
    wait_until(
        &mut cx,
        "repo_a survivors receive edit after root replace",
        |cx| {
            viewer_b.read_with(cx, |v, _| {
                v.git_status()
                    .is_some_and(|s| s.entries.iter().any(|e| e.path == "after_replace.txt"))
            }) && changes_b.read_with(cx, |v, _| v.uncommitted_count() == Some(4))
                && badges.read_with(cx, |b, _| b.review_count(&badge_key_b) == Some(4))
        },
    );

    // 5. Lag (`Resync { rewatch: false }`): refreshes state WITHOUT registering again.
    let watches_before_lag = conn_0.watch_calls.load(Ordering::Acquire);
    let unwatches_before_lag = conn_0.unwatch_calls.load(Ordering::Acquire);
    let status_before_lag = conn_0.status_calls.load(Ordering::Acquire);
    let snaps_before_lag = conn_0.changes_snapshot_calls.load(Ordering::Acquire);
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_resync(false));
    });
    wait_until(&mut cx, "lag refreshes status without rewatching", |cx| {
        conn_0.status_calls.load(Ordering::Acquire) > status_before_lag
            && conn_0.changes_snapshot_calls.load(Ordering::Acquire) > snaps_before_lag
            && files_a.read_with(cx, |v, _| v.watch_registration().is_idle())
            && viewer_b.read_with(cx, |v, _| v.watch_registration().is_idle())
            && changes_b.read_with(cx, |v, _| v.watch_registration().is_idle())
            && badges.read_with(cx, |b, _| b.all_registrations_idle())
            && dirty_a.read_with(cx, |t, _| t.watch.is_idle())
    });
    assert_eq!(
        conn_0.watch_calls.load(Ordering::Acquire),
        watches_before_lag,
        "lag must never call files_watch again"
    );
    assert_eq!(
        conn_0.unwatch_calls.load(Ordering::Acquire),
        unwatches_before_lag,
        "lag must never call files_unwatch"
    );

    // 6. Reconnect (`Resync { rewatch: true }`): restores every surviving demand ONCE on `conn_1`.
    //    Write a file while disconnected (no subsequent edit after reconnect) and verify the
    //    Changes-owned visible viewer refreshes its git status without any post-reconnect edit.
    let conn_0_unwatches_before = conn_0.unwatch_calls.load(Ordering::Acquire);
    core_0.files.client_gone(0);
    std::fs::write(repo_a.join("during_disconnect.txt"), "offline-edit\n").unwrap();
    swappable.swap_to(Arc::clone(&conn_1));
    // Replicate `sess-a`'s saved root (`repo_b`) in replacement daemon DB before reconnect.
    DaemonClient::new(Arc::new(runner_daemon::daemon::InProcessTransport(
        core_1.clone(),
    )))
    .files_set_root(
        &runner_core::protocol::files::FilesSubject::Session("sess-a".into()),
        Some(&repo_b),
    )
    .unwrap();
    store.update(&mut cx, |store, cx| {
        store.rewatch_worktrees_after_reconnect(cx);
    });
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_resync(true));
    });
    wait_until(
        &mut cx,
        "reconnect re-registers every survivor once on conn_1",
        |cx| {
            core_1.files.watch_subscriber_count(0, &repo_a) == 4
                && core_1.files.watch_subscriber_count(0, &repo_b) == 2
                && files_a.read_with(cx, |v, _| {
                    v.watched().as_deref() == Some(repo_b.as_path())
                        && v.watch_registration().is_idle()
                })
                && viewer_b.read_with(cx, |v, _| {
                    v.watched().as_deref() == Some(repo_a.as_path())
                        && v.git_status().is_some_and(|s| {
                            s.entries.iter().any(|e| e.path == "during_disconnect.txt")
                        })
                        && v.watch_registration().is_idle()
                })
                && changes_b.read_with(cx, |v, _| {
                    v.watched().as_deref() == Some(repo_a.as_path())
                        && v.uncommitted_count() == Some(5)
                        && v.watch_registration().is_idle()
                })
                && changes_viewer_b.read_with(cx, |v, _| {
                    !v.status_stale()
                        && v.git_status().is_some_and(|s| {
                            s.entries.iter().any(|e| e.path == "during_disconnect.txt")
                        })
                })
                && badges.read_with(cx, |b, _| {
                    b.review_count(&badge_key_a) == Some(5)
                        && b.review_count(&badge_key_b) == Some(5)
                        && b.all_registrations_idle()
                })
                && dirty_a.read_with(cx, |t, _| {
                    t.watch.confirmed_root().as_deref() == Some(repo_b.as_path())
                        && t.watch.is_idle()
                })
        },
    );
    // `sess-a` has saved root `repo_b` so FilesView + DirtyTracker watch `repo_b` (2),
    // while UnifiedViewer + ChangesView + CheckoutBadgeService + AppStore watch `repo_a` (4).
    assert_eq!(
        conn_1.watch_calls.load(Ordering::Acquire),
        6,
        "reconnect must register exactly once per surviving demand"
    );
    assert_eq!(
        conn_0.unwatch_calls.load(Ordering::Acquire),
        conn_0_unwatches_before,
        "reconnect must not unwatch superseded conn_0"
    );
    assert_eq!(conn_1.unwatch_calls.load(Ordering::Acquire), 0);

    // 7. Balanced final release: releasing every consumer drops all watches to zero on `conn_1`.
    files_a.update(&mut cx, |v, cx| v.set_shown(false, cx));
    viewer_b.update(&mut cx, |v, cx| v.set_shown(false, false, false, cx));
    changes_viewer_b.update(&mut cx, |v, cx| v.set_shown(false, false, false, cx));
    changes_b.update(&mut cx, |v, cx| v.set_shown(false, cx));
    badges.update(&mut cx, |svc, cx| {
        svc.remove_consumer(&badge_key_a, cx);
        svc.remove_consumer(&badge_key_b, cx);
    });
    dirty_a.update(&mut cx, |t, cx| t.deactivate(cx));
    store.update(&mut cx, |store, cx| {
        store.remove_worktree_watch_consumer(cx);
    });
    wait_until(&mut cx, "balanced final release on conn_1", |cx| {
        core_1.files.watched_roots().is_empty()
            && core_1.files.watch_subscriber_count(0, &repo_a) == 0
            && core_1.files.watch_subscriber_count(0, &repo_b) == 0
            && conn_1.unwatch_calls.load(Ordering::Acquire) == 6
            && files_a.read_with(cx, |v, _| v.watch_registration().is_idle())
            && viewer_b.read_with(cx, |v, _| v.watch_registration().is_idle())
            && changes_b.read_with(cx, |v, _| v.watch_registration().is_idle())
            && badges.read_with(cx, |b, _| b.all_registrations_idle())
            && dirty_a.read_with(cx, |t, _| t.watch.is_idle())
    });
}

#[test]
fn phase5_fake_second_target_same_path_isolates_registrations_and_events() {
    use super::identity::{FilesTarget, LogicalRootKey, WatchTargetRoot};
    use super::tree::PreparedStatus;
    use super::watch::{WatchConnection, WatchRegistration};
    use runner_core::protocol::changes::ChangesViewed;
    use runner_core::protocol::files::{FileStatus, FilesChanged, GitStatus, StatusEntry};

    let temp = tempfile::tempdir().unwrap();
    let repo = init_repo(&temp.path().join("repo"));
    std::fs::write(repo.join("a.txt"), "initial\nlocal-dirty\n").unwrap();

    let (mut cx, store, core_local, transport_local) = setup_store(temp.path(), &repo, None);
    let core_remote = new_replacement_core(&temp.path().join("fake-peer-b"), &repo);
    let core_remote_repl = new_replacement_core(&temp.path().join("fake-peer-b-repl"), &repo);
    let transport_remote = ControlledTransport::new(core_remote.clone());
    let transport_remote_repl = ControlledTransport::new(core_remote_repl.clone());
    let remote_swappable = SwappableTransport::new(Arc::clone(&transport_remote));
    let remote_client = DaemonClient::new(Arc::clone(&remote_swappable) as Arc<dyn Transport>);
    let remote_target = FilesTarget::remote("peer-b");
    let repo_str = repo.to_string_lossy().into_owned();
    let local_key = LogicalRootKey::local_normalized(&repo);
    let remote_key = LogicalRootKey::opaque(remote_target.clone(), repo_str.clone());
    assert_ne!(local_key, remote_key);

    // 1. Direct WatchRegistration isolation for identical path strings on distinct targets.
    let reg_local = cx.update(|cx| {
        WatchRegistration::new(
            WatchConnection::new(store.read(cx).client.clone(), None),
            cx.background_executor().clone(),
        )
    });
    let reg_remote = cx.update(|cx| {
        WatchRegistration::new(
            WatchConnection::new(remote_client.clone(), None),
            cx.background_executor().clone(),
        )
    });
    let _ = reg_local.set_desired(Some(WatchTargetRoot::local(&repo, Some(&repo))));
    let _ = reg_remote.set_desired(Some(WatchTargetRoot::opaque(
        remote_target.clone(),
        repo_str.clone(),
    )));
    wait_until(&mut cx, "both target registrations confirm", |_| {
        reg_local.is_confirmed()
            && reg_remote.is_confirmed()
            && reg_local.is_idle()
            && reg_remote.is_idle()
    });
    assert_eq!(reg_local.confirmed_key(), Some(local_key.clone()));
    assert_eq!(reg_remote.confirmed_key(), Some(remote_key.clone()));
    assert!(!reg_local.desired_matches_key(Some(&remote_key)));
    assert!(!reg_remote.desired_matches_key(Some(&local_key)));
    assert_eq!(core_local.files.watch_subscriber_count(0, &repo), 1);
    assert_eq!(core_remote.files.watch_subscriber_count(0, &repo), 1);

    // Ending the remote registration must leave the local registration untouched.
    let _ = reg_remote.set_desired(None);
    wait_until(
        &mut cx,
        "remote registration releases independently",
        |_| core_remote.files.watch_subscriber_count(0, &repo) == 0 && reg_remote.is_idle(),
    );
    assert_eq!(core_local.files.watch_subscriber_count(0, &repo), 1);
    assert_eq!(transport_local.unwatch_calls.load(Ordering::Acquire), 0);
    let _ = reg_local.set_desired(None);
    wait_until(&mut cx, "local direct registration releases", |_| {
        core_local.files.watch_subscriber_count(0, &repo) == 0 && reg_local.is_idle()
    });

    // 2. CheckoutBadgeService holds independent target-qualified watches for the SAME path string.
    let client = store.read_with(&cx, |s, _| s.client.clone());
    let hub = cx.update(|cx| super::hub(&client, cx));
    let badges = cx.update(|cx| checkout_badges(&client, cx));
    let win = cx.add_window(|_, _| gpui::Empty);
    let owner = cx.new(|_| gpui::Empty);
    let local_badge_key = BadgeConsumerKey::Pane {
        window_id: win.window_id(),
        tab_id: "tab-local".into(),
        pane_id: "pane-local".into(),
    };
    let remote_badge_key = BadgeConsumerKey::Pane {
        window_id: win.window_id(),
        tab_id: "tab-remote".into(),
        pane_id: "pane-remote".into(),
    };
    badges.update(&mut cx, |svc, cx| {
        svc.register_target_connection(
            remote_target.clone(),
            remote_client.clone(),
            Some(Arc::clone(&remote_swappable) as Arc<dyn runner_app::bootstrap::ConnectionPin>),
        );
        svc.set_consumer(local_badge_key.clone(), owner.entity_id(), repo.clone(), cx);
        svc.set_consumer_for_target(
            remote_badge_key.clone(),
            owner.entity_id(),
            remote_target.clone(),
            repo.clone(),
            cx,
        );
    });
    wait_until(
        &mut cx,
        "badges holds both target watches for same path",
        |cx| {
            core_local.files.watch_subscriber_count(0, &repo) == 1
                && core_remote.files.watch_subscriber_count(0, &repo) == 1
                && badges.read_with(cx, |b, _| {
                    let keys = b.watched_keys();
                    keys.contains(&local_key)
                        && keys.contains(&remote_key)
                        && b.watch_registration_for_key(&local_key)
                            .is_some_and(|reg| reg.is_confirmed())
                        && b.watch_registration_for_key(&remote_key)
                            .is_some_and(|reg| reg.is_confirmed())
                        && b.review_count(&local_badge_key) == Some(1)
                        && b.review_count(&remote_badge_key) == Some(1)
                        && b.all_registrations_idle()
                })
        },
    );

    // Start local FilesView, standalone UnifiedViewer, ChangesView, and DirtyTracker on `repo`.
    let viewer_a = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
    let files_a = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer_a.clone(), cx));
    files_a.update(&mut cx, |v, cx| v.set_shown(true, cx));

    let viewer_b = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
    wait_until(&mut cx, "viewer_b root resolved", |cx| {
        viewer_b.read_with(cx, |v, _| v.root_path().is_some())
    });
    viewer_b.update(&mut cx, |v, cx| {
        v.open_pinned_file("a.txt".into(), None, cx);
        v.set_shown(true, false, false, cx);
    });
    let changes_viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
    let changes_b =
        cx.new(|cx| ChangesView::new(session_ctx("sess-b"), changes_viewer.clone(), cx));
    changes_b.update(&mut cx, |v, cx| v.set_shown(true, cx));

    let dirty_a = cx.new(DirtyTracker::new);
    dirty_a.update(&mut cx, |t, cx| {
        t.sync(&session_ctx("sess-a"), None, false, None, None, cx);
    });

    wait_until(&mut cx, "all local views settled on repo", |cx| {
        core_local.files.watch_subscriber_count(0, &repo) == 5
            && files_a.read_with(cx, |v, _| {
                v.git_status().is_some() && v.watch_registration().is_idle()
            })
            && viewer_b.read_with(cx, |v, _| {
                v.git_status().is_some() && v.watch_registration().is_idle()
            })
            && changes_b.read_with(cx, |v, _| {
                v.uncommitted_count() == Some(1)
                    && v.file_viewed_state("a.txt") == Some((false, false))
                    && v.watch_registration().is_idle()
            })
            && dirty_a.read_with(cx, |t, _| t.dirty && t.watch.is_idle())
    });

    // 3. Deliver every FilesEvent variant for `remote_target` with the IDENTICAL path string:
    //    local views must ignore all of them, while remote badge receives its own status update.
    let local_watches_before = transport_local.watch_calls.load(Ordering::Acquire);
    let local_unwatches_before = transport_local.unwatch_calls.load(Ordering::Acquire);
    let local_roots_before = transport_local.files_root_calls.load(Ordering::Acquire);
    let local_snaps_before = transport_local
        .changes_snapshot_calls
        .load(Ordering::Acquire);
    let remote_marker = GitStatus {
        review_count: Some(99),
        ..GitStatus::new(
            vec![StatusEntry {
                path: "remote_only.txt".into(),
                status: FileStatus::Untracked,
            }],
            Vec::new(),
        )
    };
    let remote_non_resync_events = [
        FilesEvent::opaque_changed(
            remote_target.clone(),
            FilesChanged {
                root: repo.clone(),
                folders: vec![String::new()],
                paths: vec!["a.txt".into()],
                root_missing: true,
                watch_id: 700,
                flush_seq: Some(1),
            },
        ),
        FilesEvent::opaque_status(
            remote_target.clone(),
            repo.clone(),
            PreparedStatus::new(remote_marker),
            700,
            Some(1),
            false,
        ),
        FilesEvent::opaque_viewed(
            remote_target.clone(),
            ChangesViewed {
                checkout_top: repo.clone(),
                path: "a.txt".into(),
                old_blob_id: None,
                new_blob_id: None,
                viewed: true,
            },
        ),
        FilesEvent::RootChanged {
            target: remote_target.clone(),
            subject: PanelSubject::Session("sess-a".into()),
            origin: owner.entity_id(),
        },
    ];
    for event in remote_non_resync_events {
        hub.update(&mut cx, |_, cx| cx.emit(event));
    }
    cx.run_until_parked();

    // Assert remote badge actually received 99 BEFORE Resync (proving remote Status routing works),
    // while ALL local consumers stayed untouched!
    assert_eq!(
        badges.read_with(&cx, |b, _| b.review_count(&remote_badge_key)),
        Some(99),
        "remote target Status must reach the remote badge consumer"
    );
    assert_eq!(
        badges.read_with(&cx, |b, _| b.review_count(&local_badge_key)),
        Some(1),
        "remote target status with same path must never overwrite local badge count"
    );

    // Simulate genuine remote target daemon replacement before its Resync.
    remote_swappable.swap_to(Arc::clone(&transport_remote_repl));
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::Resync {
            target: remote_target.clone(),
            rewatch: true,
        });
    });
    wait_until(
        &mut cx,
        "remote badge reconnects onto replacement remote daemon",
        |cx| {
            core_remote_repl.files.watch_subscriber_count(0, &repo) == 1
                && badges.read_with(cx, |b, _| {
                    b.review_count(&remote_badge_key) == Some(1) && b.all_registrations_idle()
                })
        },
    );
    assert_eq!(
        badges.read_with(&cx, |b, _| b.review_count(&local_badge_key)),
        Some(1),
        "remote target Resync must never perturb local badge count"
    );
    assert!(
        files_a.read_with(&cx, |v, _| {
            v.git_status()
                .is_some_and(|s| s.entries.iter().all(|e| e.path != "remote_only.txt"))
        }),
        "remote target status with same path must never overwrite local FilesView"
    );
    assert!(
        viewer_b.read_with(&cx, |v, _| {
            v.git_status()
                .is_some_and(|s| s.entries.iter().all(|e| e.path != "remote_only.txt"))
        }),
        "remote target status with same path must never overwrite local UnifiedViewer"
    );
    assert_eq!(
        changes_b.read_with(&cx, |v, _| v.file_viewed_state("a.txt")),
        Some((false, false)),
        "remote target Viewed with same path must never flip local ChangesView"
    );
    assert_eq!(
        transport_local.watch_calls.load(Ordering::Acquire),
        local_watches_before,
        "remote target Resync must never trigger local files_watch"
    );
    assert_eq!(
        transport_local.unwatch_calls.load(Ordering::Acquire),
        local_unwatches_before
    );
    assert_eq!(
        transport_local.files_root_calls.load(Ordering::Acquire),
        local_roots_before,
        "remote target RootChanged/root_missing must never re-resolve local views"
    );
    assert_eq!(
        transport_local
            .changes_snapshot_calls
            .load(Ordering::Acquire),
        local_snaps_before,
        "remote target events must never trigger local changes_snapshot"
    );

    // 4. Removing the remote badge consumer releases ONLY the remote watch; local keeps receiving edits.
    badges.update(&mut cx, |svc, cx| {
        svc.remove_consumer(&remote_badge_key, cx);
    });
    wait_until(&mut cx, "remote badge watch releases independently", |cx| {
        core_remote_repl.files.watch_subscriber_count(0, &repo) == 0
            && badges.read_with(cx, |b, _| b.all_registrations_idle())
    });
    assert_eq!(core_local.files.watch_subscriber_count(0, &repo), 5);
    assert_survivor_receives_live_edit(&mut cx, &files_a, &repo, "local_still_live.txt");

    // Clean up local consumers.
    files_a.update(&mut cx, |v, cx| v.set_shown(false, cx));
    viewer_b.update(&mut cx, |v, cx| v.set_shown(false, false, false, cx));
    changes_b.update(&mut cx, |v, cx| v.set_shown(false, cx));
    badges.update(&mut cx, |svc, cx| svc.remove_consumer(&local_badge_key, cx));
    dirty_a.update(&mut cx, |t, cx| t.deactivate(cx));
    wait_until(&mut cx, "all watches released", |cx| {
        core_local.files.watched_roots().is_empty()
            && core_remote_repl.files.watched_roots().is_empty()
            && badges.read_with(cx, |b, _| b.all_registrations_idle())
    });
}

#[test]
fn phase5_stale_events_and_late_initial_status_never_override_newer_snapshots() {
    use super::tree::PreparedStatus;
    use runner_core::protocol::files::{FileStatus, FilesChanged, GitStatus, StatusEntry};

    let temp = tempfile::tempdir().unwrap();
    let repo = init_repo(&temp.path().join("repo"));
    let (mut cx, store, core, transport) = setup_store(temp.path(), &repo, None);
    let client = store.read_with(&cx, |s, _| s.client.clone());
    let hub = cx.update(|cx| super::hub(&client, cx));
    let badges = cx.update(|cx| checkout_badges(&client, cx));
    let win = cx.add_window(|_, _| gpui::Empty);
    let owner = cx.new(|_| gpui::Empty);
    let badge_key = BadgeConsumerKey::Pane {
        window_id: win.window_id(),
        tab_id: "tab-1".into(),
        pane_id: "pane-1".into(),
    };

    let viewer_a = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
    let files_a = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer_a.clone(), cx));
    files_a.update(&mut cx, |v, cx| v.set_shown(true, cx));

    let viewer_b = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
    wait_until(&mut cx, "viewer_b root resolved", |cx| {
        viewer_b.read_with(cx, |v, _| v.root_path().is_some())
    });
    viewer_b.update(&mut cx, |v, cx| {
        v.open_pinned_file("a.txt".into(), None, cx);
        v.set_shown(true, false, false, cx);
    });

    let changes_viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
    let changes_b =
        cx.new(|cx| ChangesView::new(session_ctx("sess-b"), changes_viewer.clone(), cx));
    changes_b.update(&mut cx, |v, cx| v.set_shown(true, cx));

    badges.update(&mut cx, |svc, cx| {
        svc.set_consumer(badge_key.clone(), owner.entity_id(), repo.clone(), cx);
    });
    let dirty_a = cx.new(DirtyTracker::new);
    dirty_a.update(&mut cx, |t, cx| {
        t.sync(&session_ctx("sess-a"), None, false, None, None, cx);
    });

    wait_until(&mut cx, "all 5 consumers settled before stale test", |cx| {
        core.files.watch_subscriber_count(0, &repo) == 5
            && files_a.read_with(cx, |v, _| {
                v.git_status().is_some() && v.watch_registration().is_idle()
            })
            && viewer_b.read_with(cx, |v, _| {
                v.git_status().is_some() && v.watch_registration().is_idle()
            })
            && changes_b.read_with(cx, |v, _| {
                v.in_flight_snapshot_seq().is_none() && v.watch_registration().is_idle()
            })
            && badges.read_with(cx, |b, _| {
                b.review_count(&badge_key) == Some(0) && b.all_registrations_idle()
            })
            && dirty_a.read_with(cx, |t, _| t.is_git == Some(true) && t.watch.is_idle())
    });
    // Stop real OS watches so only our deterministic synthetic sequence reaches the consumers.
    core.files.client_gone(0);
    cx.run_until_parked();

    let newer = GitStatus {
        review_count: Some(3),
        ..GitStatus::new(
            vec![StatusEntry {
                path: "newer.txt".into(),
                status: FileStatus::Untracked,
            }],
            Vec::new(),
        )
    };
    let stale_empty = GitStatus {
        review_count: Some(0),
        ..GitStatus::default()
    };
    let even_newer = GitStatus {
        review_count: Some(5),
        ..GitStatus::new(
            vec![StatusEntry {
                path: "even_newer.txt".into(),
                status: FileStatus::Untracked,
            }],
            Vec::new(),
        )
    };
    let next_gen = GitStatus {
        review_count: Some(7),
        ..GitStatus::new(
            vec![StatusEntry {
                path: "next_gen.txt".into(),
                status: FileStatus::Untracked,
            }],
            Vec::new(),
        )
    };

    // Establish live snapshot at (watch_id = 10, flush_seq = Some(5)).
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(newer.clone()),
            10,
            Some(5),
            false,
        ));
    });
    wait_until(&mut cx, "newer (10, 5) applied to all consumers", |cx| {
        files_a.read_with(cx, |v, _| v.git_status().as_ref() == Some(&newer))
            && viewer_b.read_with(cx, |v, _| v.git_status().as_ref() == Some(&newer))
            && badges.read_with(cx, |b, _| b.review_count(&badge_key) == Some(3))
            && dirty_a.read_with(cx, |t, _| t.dirty)
            && changes_b.read_with(cx, |v, _| v.in_flight_snapshot_seq().is_none())
    });

    // Inject late initial: true (same watch_id and older watch_id), out-of-order flush_seq (4)
    // on BOTH Status and Changed, stale watch_id (9), and wrong-target initial: ALL REJECTED!
    let snaps_before = transport.changes_snapshot_calls.load(Ordering::Acquire);
    for stale_event in [
        FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(stale_empty.clone()),
            10,
            None,
            true,
        ),
        FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(stale_empty.clone()),
            9,
            None,
            true,
        ),
        FilesEvent::opaque_status(
            super::identity::FilesTarget::remote("wrong-target"),
            repo.clone(),
            PreparedStatus::new(stale_empty.clone()),
            999,
            None,
            true,
        ),
        FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(stale_empty.clone()),
            10,
            Some(4),
            false,
        ),
        FilesEvent::local_changed(FilesChanged {
            root: repo.clone(),
            folders: vec![String::new()],
            paths: vec!["a.txt".into()],
            root_missing: false,
            watch_id: 10,
            flush_seq: Some(4),
        }),
        FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(stale_empty.clone()),
            9,
            Some(99),
            false,
        ),
        FilesEvent::local_changed(FilesChanged {
            root: repo.clone(),
            folders: vec![String::new()],
            paths: vec!["a.txt".into()],
            root_missing: false,
            watch_id: 9,
            flush_seq: Some(99),
        }),
    ] {
        hub.update(&mut cx, |_, cx| cx.emit(stale_event));
    }
    cx.run_until_parked();

    assert_eq!(
        files_a.read_with(&cx, |v, _| v.git_status()),
        Some(newer.clone())
    );
    assert_eq!(
        viewer_b.read_with(&cx, |v, _| v.git_status()),
        Some(newer.clone())
    );
    assert_eq!(
        badges.read_with(&cx, |b, _| b.review_count(&badge_key)),
        Some(3)
    );
    assert!(dirty_a.read_with(&cx, |t, _| t.dirty));
    assert_eq!(
        transport.changes_snapshot_calls.load(Ordering::Acquire),
        snaps_before,
        "stale watch_id/flush_seq (Changed or Status), wrong-target, and late initial status must not trigger Changes snapshot"
    );

    // Reverse order check: Changed(10, 6) advances cursor so older Status(10, 5) is REJECTED,
    // while equal-token Status(10, 6) IS accepted.
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_changed(FilesChanged {
            root: repo.clone(),
            folders: vec![String::new()],
            paths: vec!["a.txt".into()],
            root_missing: false,
            watch_id: 10,
            flush_seq: Some(6),
        }));
    });
    wait_until(&mut cx, "Changed(10, 6) settles in ChangesView", |cx| {
        transport.changes_snapshot_calls.load(Ordering::Acquire) > snaps_before
            && changes_b.read_with(cx, |v, _| v.in_flight_snapshot_seq().is_none())
    });
    let snaps_after_6 = transport.changes_snapshot_calls.load(Ordering::Acquire);
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(stale_empty.clone()),
            10,
            Some(5),
            false,
        ));
    });
    cx.run_until_parked();
    assert_eq!(
        files_a.read_with(&cx, |v, _| v.git_status()),
        Some(newer.clone())
    );
    assert_eq!(viewer_b.read_with(&cx, |v, _| v.git_status()), Some(newer));
    assert_eq!(
        transport.changes_snapshot_calls.load(Ordering::Acquire),
        snaps_after_6,
        "older Status(10, 5) after Changed(10, 6) must be rejected"
    );

    // Equal-token Status(10, 6) IS accepted (and coalesces Changes snapshot for (10, 6)).
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(even_newer.clone()),
            10,
            Some(6),
            false,
        ));
    });
    wait_until(&mut cx, "equal-token Status(10, 6) accepted", |cx| {
        files_a.read_with(cx, |v, _| v.git_status().as_ref() == Some(&even_newer))
            && viewer_b.read_with(cx, |v, _| v.git_status().as_ref() == Some(&even_newer))
            && badges.read_with(cx, |b, _| b.review_count(&badge_key) == Some(5))
    });
    assert_eq!(
        transport.changes_snapshot_calls.load(Ordering::Acquire),
        snaps_after_6,
        "equal-token paired Status(10, 6) after Changed(10, 6) must coalesce Changes snapshot"
    );

    // Newer watch_id (11, 1) IS accepted.
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(next_gen.clone()),
            11,
            Some(1),
            false,
        ));
    });
    wait_until(&mut cx, "newer watch_id (11, 1) accepted", |cx| {
        files_a.read_with(cx, |v, _| v.git_status().as_ref() == Some(&next_gen))
            && viewer_b.read_with(cx, |v, _| v.git_status().as_ref() == Some(&next_gen))
            && badges.read_with(cx, |b, _| b.review_count(&badge_key) == Some(7))
    });

    // After Resync { rewatch: true } resets cursors and completes its post-reconnect baseline
    // (clean checkout: empty entries, review_count 0, dirty false), a rejected late `initial: true`
    // with a distinguishable stale payload and high old `watch_id = 50` must neither overwrite
    // the post-reconnect baseline nor poison the reset cursor for replacement `watch_id = 1`.
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_resync(true));
    });
    wait_until(
        &mut cx,
        "post-reconnect baseline completes on all 5 consumers",
        |cx| {
            core.files.watch_subscriber_count(0, &repo) == 5
                && files_a.read_with(cx, |v, _| {
                    v.watch_registration().is_idle()
                        && v.git_status()
                            .as_ref()
                            .is_some_and(|s| s.entries.is_empty() && s.review_count == Some(0))
                })
                && viewer_b.read_with(cx, |v, _| {
                    v.watch_registration().is_idle()
                        && v.git_status()
                            .as_ref()
                            .is_some_and(|s| s.entries.is_empty() && s.review_count == Some(0))
                })
                && changes_b.read_with(cx, |v, _| {
                    v.in_flight_snapshot_seq().is_none() && v.watch_registration().is_idle()
                })
                && badges.read_with(cx, |b, _| {
                    b.review_count(&badge_key) == Some(0) && b.all_registrations_idle()
                })
                && dirty_a.read_with(cx, |t, _| !t.dirty && t.watch.is_idle())
        },
    );
    core.files.client_gone(0);
    cx.run_until_parked();
    let snaps_after_resync = transport.changes_snapshot_calls.load(Ordering::Acquire);
    let stale_late_initial = GitStatus {
        review_count: Some(99),
        ..GitStatus::new(
            vec![StatusEntry {
                path: "stale_old_watch_50.txt".into(),
                status: FileStatus::Untracked,
            }],
            Vec::new(),
        )
    };
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(stale_late_initial),
            50,
            None,
            true,
        ));
    });
    cx.run_until_parked();
    assert!(
        files_a.read_with(&cx, |v, _| {
            v.git_status()
                .as_ref()
                .is_some_and(|s| s.entries.is_empty() && s.review_count == Some(0))
        }),
        "post-reconnect baseline in FilesView must survive late initial watch_id 50"
    );
    assert!(
        viewer_b.read_with(&cx, |v, _| {
            v.git_status()
                .as_ref()
                .is_some_and(|s| s.entries.is_empty() && s.review_count == Some(0))
        }),
        "post-reconnect baseline in UnifiedViewer must survive late initial watch_id 50"
    );
    assert_eq!(
        badges.read_with(&cx, |b, _| b.review_count(&badge_key)),
        Some(0),
        "post-reconnect baseline in CheckoutBadgeService must survive late initial watch_id 50"
    );
    assert!(
        !dirty_a.read_with(&cx, |t, _| t.dirty),
        "post-reconnect baseline in DirtyTracker must survive late initial watch_id 50"
    );
    assert_eq!(
        transport.changes_snapshot_calls.load(Ordering::Acquire),
        snaps_after_resync,
        "late initial watch_id 50 must not trigger a Changes snapshot"
    );
    let replacement_status = GitStatus {
        review_count: Some(4),
        ..GitStatus::new(
            vec![StatusEntry {
                path: "replacement_watch_1.txt".into(),
                status: FileStatus::Untracked,
            }],
            Vec::new(),
        )
    };
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(replacement_status.clone()),
            1,
            Some(1),
            false,
        ));
    });
    wait_until(
        &mut cx,
        "replacement watch_id 1 accepted after rejected late initial watch_id 50",
        |cx| {
            files_a.read_with(cx, |v, _| {
                v.git_status().as_ref() == Some(&replacement_status)
            }) && viewer_b.read_with(cx, |v, _| {
                v.git_status().as_ref() == Some(&replacement_status)
            }) && badges.read_with(cx, |b, _| b.review_count(&badge_key) == Some(4))
                && dirty_a.read_with(cx, |t, _| t.dirty)
        },
    );
}

#[test]
fn phase5_subfolder_checkout_top_distinct_zero_foreground_fs_and_dormant_wsl() {
    use super::identity::LogicalRootKey;
    use super::tree::PreparedStatus;
    use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;
    use runner_core::protocol::changes::ChangesViewed;
    use runner_core::protocol::files::{FilesSubject, GitStatus};

    // Part A: Subfolder saved root keeps requested subfolder, watched dir, and Git checkout top
    // distinct, never aliases subfolder status onto whole-checkout badges, and performs zero
    // foreground FS syscalls during ChangesView/CheckoutBadgeService event handling & lookups.
    {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let sub = repo.join("sub").join("dir");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("inside.rs"), "fn v1() {}\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "add sub/dir/inside.rs"]);
        std::fs::write(sub.join("inside.rs"), "fn v2() {}\n").unwrap();
        let norm_sub = runner_core::app_paths::normalize_checkout_path(&sub);

        let (mut cx, store, core, _transport) = setup_store(temp.path(), &repo, None);
        let client = store.read_with(&cx, |s, _| s.client.clone());
        client
            .files_set_root(&FilesSubject::Session("sess-a".into()), Some(&norm_sub))
            .unwrap();
        let hub = cx.update(|cx| super::hub(&client, cx));
        let badges = cx.update(|cx| checkout_badges(&client, cx));
        let win = cx.add_window(|_, _| gpui::Empty);
        let owner = cx.new(|_| gpui::Empty);
        let badge_key = BadgeConsumerKey::Pane {
            window_id: win.window_id(),
            tab_id: "tab-sub".into(),
            pane_id: "pane-sub".into(),
        };

        let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
        let files_view = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer.clone(), cx));
        files_view.update(&mut cx, |v, cx| v.set_shown(true, cx));

        let changes_viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
        let changes_view =
            cx.new(|cx| ChangesView::new(session_ctx("sess-a"), changes_viewer.clone(), cx));
        changes_view.update(&mut cx, |v, cx| v.set_shown(true, cx));

        badges.update(&mut cx, |svc, cx| {
            svc.set_consumer(badge_key.clone(), owner.entity_id(), norm_sub.clone(), cx);
        });

        wait_until(&mut cx, "subfolder views and badge settle", |cx| {
            files_view.read_with(cx, |v, _| {
                v.root_identity().is_some() && v.watch_registration().is_idle()
            }) && changes_view.read_with(cx, |v, _| {
                v.root_identity().is_some()
                    && v.uncommitted_count() == Some(1)
                    && v.file_viewed_state("inside.rs") == Some((false, false))
                    && v.watch_registration().is_idle()
            }) && badges.read_with(cx, |b, _| {
                b.checkout_top(&badge_key) == Some(repo.as_path())
                    && b.review_count(&badge_key) == Some(1)
                    && b.all_registrations_idle()
            })
        });

        // Requested subfolder, watched dir, and Git checkout top stay distinct in identity.
        let id = files_view.read_with(&cx, |v, _| v.root_identity().cloned().unwrap());
        assert_eq!(id.watch_key, LogicalRootKey::local_normalized(&norm_sub));
        assert_eq!(
            id.checkout_top_key,
            Some(LogicalRootKey::local_normalized(&repo))
        );
        assert_ne!(Some(&id.watch_key), id.checkout_top_key.as_ref());
        assert_eq!(id.requested_subfolder.as_deref(), Some("sub/dir"));

        // Badge service watches `&git.top` (`repo`), NOT `norm_sub`, and MUST NOT alias
        // `norm_sub` status events onto the whole-checkout badge count.
        assert_eq!(
            badges.read_with(&cx, |b, _| b.watched_roots()),
            vec![repo.clone()]
        );

        let (old_blob_id, new_blob_id) = changes_view
            .read_with(&cx, |v, _| v.file_blobs("inside.rs"))
            .expect("inside.rs blob ids");

        // Zero foreground FS syscalls during event routing, badge lookups, and Changes recovery!
        assert_no_fs_syscalls(|| {
            hub.update(&mut cx, |_, cx| {
                cx.emit(FilesEvent::local_status(
                    norm_sub.clone(),
                    PreparedStatus::new(GitStatus {
                        review_count: Some(77),
                        ..Default::default()
                    }),
                    88,
                    Some(1),
                    false,
                ));
                cx.emit(FilesEvent::local_viewed(ChangesViewed {
                    checkout_top: repo.clone(),
                    path: "sub/dir/inside.rs".into(),
                    old_blob_id,
                    new_blob_id,
                    viewed: true,
                }));
            });
            assert_eq!(
                badges.read_with(&cx, |b, _| b.review_count(&badge_key)),
                Some(1),
                "subfolder Status event must never pollute whole-checkout badge count"
            );
            assert_eq!(
                badges.read_with(&cx, |b, _| b.review_count_for_checkout(&repo)),
                Some(1)
            );
            assert_eq!(
                badges.read_with(&cx, |b, _| b.is_git(&badge_key)),
                Some(true)
            );
            let saved = changes_view.read_with(&cx, |v, _| v.saved_state()).unwrap();
            changes_view.update(&mut cx, |v, cx| {
                v.restore_saved_state(saved, cx);
                v.trigger_recover_from_root_error(false, cx);
            });
        });
        assert_eq!(
            changes_view.read_with(&cx, |v, _| v.file_viewed_state("inside.rs")),
            Some((true, false)),
            "checkout-top Viewed event must reach subfolder-rooted ChangesView"
        );

        files_view.update(&mut cx, |v, cx| v.set_shown(false, cx));
        changes_view.update(&mut cx, |v, cx| v.set_shown(false, cx));
        badges.update(&mut cx, |svc, cx| svc.remove_consumer(&badge_key, cx));
        wait_until(&mut cx, "part A watches released", |cx| {
            core.files.watched_roots().is_empty()
                && badges.read_with(cx, |b, _| b.all_registrations_idle())
        });
    }

    // Part B: Dormant WSL UNC root never performs local FS probes on foreground OR background
    // paths and never wakes the distro in background work. Explicit wake is exercised here via
    // a mocked transport wake (real stopped-distro non-waking & wake require Windows with WSL).
    {
        use runner_core::app_paths::test_hooks::record_fs_syscalls;
        use runner_core::protocol::files::FilesRootOutcome;

        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let wsl_path = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\user\repo");
        let missing_local = temp.path().join("missing-non-wsl-dir");

        // Negative control: background probe helper DOES invoke local FS syscalls on non-WSL
        // missing local paths, while performing ZERO FS syscalls on WSL UNC and non-local paths.
        let (local_missing, local_fs_log) = record_fs_syscalls(|| {
            crate::surfaces::changes::probe_local_dir_missing_off_thread(
                &super::identity::FilesTarget::Local,
                &missing_local,
            )
        });
        assert!(local_missing);
        assert!(
            !local_fs_log.is_empty(),
            "negative control must confirm FS hook records real non-WSL local probes"
        );
        assert_no_fs_syscalls(|| {
            assert!(
                !crate::surfaces::changes::probe_local_dir_missing_off_thread(
                    &super::identity::FilesTarget::Local,
                    &wsl_path,
                )
            );
            assert!(
                !crate::surfaces::changes::probe_local_dir_missing_off_thread(
                    &super::identity::FilesTarget::remote("peer-b"),
                    &missing_local,
                )
            );
            let res = super::badges::resolve_root_outcome_off_thread(
                &super::identity::FilesTarget::Local,
                &wsl_path,
                FilesRootOutcome::WslStopped {
                    path: wsl_path.clone(),
                    distro: "Ubuntu".into(),
                },
            );
            assert_eq!(res, super::badges::PathResolution::WslStopped);
            let _ = super::identity::ResolvedRootIdentity::from_outcome_off_thread(
                super::identity::FilesTarget::Local,
                &FilesRootOutcome::WslStopped {
                    path: wsl_path.clone(),
                    distro: "Ubuntu".into(),
                },
            );
        });

        let (mut cx, store, core, transport) = setup_store(temp.path(), &repo, None);
        *transport.wsl_stopped_root.lock().unwrap() = Some(wsl_path.clone());

        let client = store.read_with(&cx, |s, _| s.client.clone());
        let badges = cx.update(|cx| checkout_badges(&client, cx));
        let win = cx.add_window(|_, _| gpui::Empty);
        let owner = cx.new(|_| gpui::Empty);
        let badge_key = BadgeConsumerKey::Pane {
            window_id: win.window_id(),
            tab_id: "tab-wsl".into(),
            pane_id: "pane-wsl".into(),
        };

        let changes_viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
        let changes_view =
            cx.new(|cx| ChangesView::new(session_ctx("sess-a"), changes_viewer.clone(), cx));
        changes_view.update(&mut cx, |v, cx| v.set_shown(true, cx));

        badges.update(&mut cx, |svc, cx| {
            svc.set_consumer(badge_key.clone(), owner.entity_id(), wsl_path.clone(), cx);
        });

        wait_until(
            &mut cx,
            "dormant WSL root confirms dormant watch in ChangesView and stays unwatched in badges",
            |cx| {
                changes_view.read_with(cx, |v, _| {
                    v.is_wsl_stopped()
                        && v.watch_registration().is_confirmed()
                        && v.watched().as_deref() == Some(wsl_path.as_path())
                        && v.watch_registration().is_idle()
                }) && badges.read_with(cx, |b, _| {
                    b.is_git(&badge_key) == Some(true)
                        && b.review_count(&badge_key).is_none()
                        && b.watched_roots().is_empty()
                        && b.all_registrations_idle()
                })
            },
        );
        assert_eq!(
            transport.files_root_wake_calls.load(Ordering::Acquire),
            0,
            "background resolution must never wake a dormant WSL distribution"
        );

        // Foreground event & lookup handling on dormant WSL path does zero local FS syscalls.
        assert_no_fs_syscalls(|| {
            let _ = badges.read_with(&cx, |b, _| b.review_count_for_checkout(&wsl_path));
            changes_view.update(&mut cx, |v, cx| {
                v.trigger_recover_from_root_error(false, cx);
            });
        });
        assert_eq!(transport.files_root_wake_calls.load(Ordering::Acquire), 0);

        // Mocked transport explicit wake invokes `files_root_wake` and transitions dormant watch
        // from `WslStopped` to active `Root` on `repo`.
        changes_view.update(&mut cx, |v, cx| v.trigger_wake_wsl_root(cx));
        wait_until(
            &mut cx,
            "mocked explicit wake transitions ChangesView to Root",
            |cx| {
                transport.files_root_wake_calls.load(Ordering::Acquire) == 1
                    && changes_view.read_with(cx, |v, _| {
                        !v.is_wsl_stopped()
                            && v.watched().as_deref() == Some(repo.as_path())
                            && v.uncommitted_count().is_some()
                            && v.watch_registration().is_idle()
                    })
            },
        );

        changes_view.update(&mut cx, |v, cx| v.set_shown(false, cx));
        badges.update(&mut cx, |svc, cx| svc.remove_consumer(&badge_key, cx));
        wait_until(&mut cx, "part B watches released", |cx| {
            core.files.watched_roots().is_empty()
                && badges.read_with(cx, |b, _| b.all_registrations_idle())
        });
    }
}

#[test]
fn phase5_changes_owned_viewer_refreshes_on_lag_and_reconnect_and_not_in_git_unwatches() {
    use runner_core::protocol::files::FileStatus;

    // Part A: Changes-owned visible UnifiedViewer with a fresh pre-resync status refreshes on
    // BOTH lag (`Resync { rewatch: false }`) and reconnect (`Resync { rewatch: true }`) when
    // the checkout changed offline with NO subsequent edit after reconnect.
    {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core_0 = store.read_with(&cx, |s, _| s.test_core.clone());
        seed_repo_db(&core_0, &repo, None);
        let core_1 = new_replacement_core(&temp.path().join("repl-1"), &repo);

        let conn_0 = ControlledTransport::new(core_0.clone());
        let conn_1 = ControlledTransport::new(core_1.clone());
        let swappable = SwappableTransport::new(Arc::clone(&conn_0));
        store.update(&mut cx, |store, cx| {
            store.set_watch_connection_for_test(
                DaemonClient::new(Arc::clone(&swappable) as Arc<dyn Transport>),
                Some(Arc::clone(&swappable) as Arc<dyn runner_app::bootstrap::ConnectionPin>),
            );
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        cx.update(|cx| cx.set_global(crate::app_store::GlobalAppStore(store.clone())));

        let client = store.read_with(&cx, |s, _| s.client.clone());
        let hub = cx.update(|cx| super::hub(&client, cx));

        let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
        wait_until(&mut cx, "viewer root resolved", |cx| {
            viewer.read_with(cx, |v, _| v.root_path().is_some())
        });
        viewer.update(&mut cx, |v, cx| {
            v.open_pinned_file("a.txt".into(), None, cx);
            v.set_shown(true, true, true, cx);
        });
        let changes = cx.new(|cx| ChangesView::new(session_ctx("sess-a"), viewer.clone(), cx));
        changes.update(&mut cx, |v, cx| v.set_shown(true, cx));

        wait_until(
            &mut cx,
            "Changes-owned viewer has fresh clean status",
            |cx| {
                core_0.files.watch_subscriber_count(0, &repo) == 1
                    && changes.read_with(cx, |v, _| {
                        v.uncommitted_count() == Some(0) && v.watch_registration().is_idle()
                    })
                    && viewer.read_with(cx, |v, _| {
                        v.watched().is_none()
                            && !v.status_stale()
                            && v.git_status().is_some_and(|s| s.entries.is_empty())
                    })
            },
        );

        // 1. Lag (`Resync { rewatch: false }`): stop real watch to simulate missed events during
        //    lag, edit disk, emit lag -> Changes-owned viewer refreshes WITHOUT re-registering.
        core_0.files.client_gone(0);
        let watches_before_lag = conn_0.watch_calls.load(Ordering::Acquire);
        std::fs::write(repo.join("a.txt"), "initial\nlagged-change\n").unwrap();
        hub.update(&mut cx, |_, cx| {
            cx.emit(FilesEvent::local_resync(false));
        });
        wait_until(
            &mut cx,
            "Changes-owned viewer refreshes status on lag without re-registering",
            |cx| {
                !viewer.read_with(cx, |v, _| v.status_stale())
                    && viewer.read_with(cx, |v, _| {
                        v.git_status().is_some_and(|s| {
                            s.entries
                                .iter()
                                .any(|e| e.path == "a.txt" && e.status == FileStatus::Modified)
                        })
                    })
            },
        );
        assert_eq!(
            conn_0.watch_calls.load(Ordering::Acquire),
            watches_before_lag
        );

        // 2. Reconnect (`Resync { rewatch: true }`): checkout changes while disconnected with NO
        //    subsequent edit after reconnect -> viewer refreshes to see `offline.txt`.
        std::fs::write(repo.join("offline.txt"), "changed while disconnected\n").unwrap();
        swappable.swap_to(Arc::clone(&conn_1));
        hub.update(&mut cx, |_, cx| {
            cx.emit(FilesEvent::local_resync(true));
        });
        wait_until(
            &mut cx,
            "Changes-owned viewer refreshes offline change on reconnect with no subsequent edit",
            |cx| {
                core_1.files.watch_subscriber_count(0, &repo) == 1
                    && changes.read_with(cx, |v, _| {
                        v.uncommitted_count() == Some(2) && v.watch_registration().is_idle()
                    })
                    && viewer.read_with(cx, |v, _| {
                        v.watched().is_none()
                            && !v.status_stale()
                            && v.git_status()
                                .is_some_and(|s| s.entries.iter().any(|e| e.path == "offline.txt"))
                    })
            },
        );
        assert_eq!(conn_1.watch_calls.load(Ordering::Acquire), 1);

        changes.update(&mut cx, |v, cx| v.set_shown(false, cx));
        viewer.update(&mut cx, |v, cx| v.set_shown(false, false, false, cx));
        wait_until(&mut cx, "Part A watch released", |cx| {
            core_1.files.watched_roots().is_empty()
                && changes.read_with(cx, |v, _| v.watch_registration().is_idle())
        });
    }

    // Part B: ChangesView never registers a watch for NotInGit (no duplicate viewer watch) and
    // releases its watch cleanly when entering Choose or recovering to NotInGit.
    {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let non_git = temp.path().join("plain-folder");
        std::fs::create_dir_all(&non_git).unwrap();
        std::fs::write(non_git.join("note.txt"), "plain\n").unwrap();
        let norm_non_git = runner_core::app_paths::normalize_checkout_path(&non_git);

        let (mut cx, store, core, transport) = setup_store(temp.path(), &repo, None);
        let client = store.read_with(&cx, |s, _| s.client.clone());
        client
            .files_set_root(
                &runner_core::protocol::files::FilesSubject::Session("sess-a".into()),
                Some(&norm_non_git),
            )
            .unwrap();

        let viewer = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
        let changes = cx.new(|cx| ChangesView::new(session_ctx("sess-a"), viewer.clone(), cx));
        changes.update(&mut cx, |v, cx| v.set_shown(true, cx));
        wait_until(
            &mut cx,
            "ChangesView resolves plain folder as NotInGit",
            |cx| {
                changes.read_with(cx, |v, _| {
                    v.is_not_in_git() && v.watch_registration().is_idle()
                })
            },
        );
        assert_eq!(
            transport.watch_calls.load(Ordering::Acquire),
            0,
            "Body::NotInGit must never call files_watch"
        );
        assert!(core.files.watched_roots().is_empty());

        // Switching to a real Git repo acquires one watch; entering Choose releases it cleanly.
        changes.update(&mut cx, |v, cx| v.set_root(Some(repo.clone()), cx));
        wait_until(&mut cx, "ChangesView watches Git repo", |cx| {
            core.files.watch_subscriber_count(0, &repo) == 1
                && changes.read_with(cx, |v, _| {
                    v.watched().as_deref() == Some(repo.as_path())
                        && v.watch_registration().is_idle()
                })
        });
        changes.update(&mut cx, |v, cx| v.trigger_show_choose_screen(cx));
        wait_until(
            &mut cx,
            "entering Choose releases ChangesView watch",
            |cx| {
                core.files.watched_roots().is_empty()
                    && changes.read_with(cx, |v, _| {
                        v.is_choose() && v.watched().is_none() && v.watch_registration().is_idle()
                    })
            },
        );

        // Re-opening Git repo and recovering to NotInGit also releases its watch cleanly.
        changes.update(&mut cx, |v, cx| v.set_root(Some(repo.clone()), cx));
        wait_until(&mut cx, "ChangesView re-watches Git repo", |cx| {
            core.files.watch_subscriber_count(0, &repo) == 1
                && changes.read_with(cx, |v, _| v.watch_registration().is_idle())
        });
        changes.update(&mut cx, |v, cx| v.trigger_recover_not_in_git(cx));
        wait_until(
            &mut cx,
            "recovering to NotInGit releases ChangesView watch",
            |cx| {
                core.files.watched_roots().is_empty()
                    && changes.read_with(cx, |v, _| {
                        v.is_not_in_git()
                            && v.watched().is_none()
                            && v.watch_registration().is_idle()
                    })
            },
        );
    }
}

#[test]
fn phase5_delayed_lag_and_manual_files_status_never_overwrite_newer_live_status() {
    use super::tree::PreparedStatus;
    use runner_core::protocol::files::{FileStatus, GitStatus, StatusEntry};

    let temp = tempfile::tempdir().unwrap();
    let repo = init_repo(&temp.path().join("repo"));
    let (mut cx, store, core, _transport) = setup_store(temp.path(), &repo, None);
    let client = store.read_with(&cx, |s, _| s.client.clone());
    let hub = cx.update(|cx| super::hub(&client, cx));

    let viewer_a = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-a"), cx));
    let files_a = cx.new(|cx| FilesView::new(session_ctx("sess-a"), viewer_a.clone(), cx));
    files_a.update(&mut cx, |v, cx| v.set_shown(true, cx));

    let viewer_b = cx.new(|cx| UnifiedViewer::new(session_ctx("sess-b"), cx));
    wait_until(&mut cx, "viewer_b root resolved", |cx| {
        viewer_b.read_with(cx, |v, _| v.root_path().is_some())
    });
    viewer_b.update(&mut cx, |v, cx| {
        v.open_pinned_file("a.txt".into(), None, cx);
        v.set_shown(true, false, false, cx);
    });

    let dirty_a = cx.new(DirtyTracker::new);
    dirty_a.update(&mut cx, |t, cx| {
        t.sync(&session_ctx("sess-a"), None, false, None, None, cx);
    });

    wait_until(&mut cx, "all 3 consumers settled clean", |cx| {
        core.files.watch_subscriber_count(0, &repo) == 3
            && files_a.read_with(cx, |v, _| {
                v.git_status().is_some() && v.watch_registration().is_idle()
            })
            && viewer_b.read_with(cx, |v, _| {
                v.git_status().is_some() && v.watch_registration().is_idle()
            })
            && dirty_a.read_with(cx, |t, _| {
                t.is_git == Some(true) && !t.dirty && t.watch.is_idle()
            })
    });
    core.files.client_gone(0);
    cx.run_until_parked();

    // 1. Hold real lag `files_status` replies on FilesView, UnifiedViewer, and DirtyTracker
    //    (disk is clean!), deliver a newer live Status event, then release the held stale replies
    //    and prove each delayed callback actually ran without overwriting the newer live status.
    files_a.update(&mut cx, |v, _| v.set_hold_fresh_status(true));
    viewer_b.update(&mut cx, |v, _| v.set_hold_fresh_status(true));
    dirty_a.update(&mut cx, |t, _| t.set_hold_fresh_status(true));

    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_resync(false));
    });
    wait_until(
        &mut cx,
        "all 3 lag files_status replies ready and held",
        |cx| {
            files_a.read_with(cx, |v, _| v.held_fresh_status_ready_len() == 1)
                && viewer_b.read_with(cx, |v, _| v.held_fresh_status_ready_len() == 1)
                && dirty_a.read_with(cx, |t, _| t.held_fresh_status_ready_len() == 1)
        },
    );

    let newer_live = GitStatus {
        changed: 2,
        review_count: Some(2),
        ..GitStatus::new(
            vec![StatusEntry {
                path: "live_newer_than_lag.txt".into(),
                status: FileStatus::Untracked,
            }],
            Vec::new(),
        )
    };
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(newer_live.clone()),
            20,
            Some(1),
            false,
        ));
    });
    wait_until(
        &mut cx,
        "newer live status applied to all 3 consumers",
        |cx| {
            files_a.read_with(cx, |v, _| v.git_status().as_ref() == Some(&newer_live))
                && viewer_b.read_with(cx, |v, _| v.git_status().as_ref() == Some(&newer_live))
                && dirty_a.read_with(cx, |t, _| t.dirty)
        },
    );

    files_a.update(&mut cx, |v, _| {
        v.set_hold_fresh_status(false);
        assert_eq!(v.release_held_fresh_status(), 1);
    });
    viewer_b.update(&mut cx, |v, _| {
        v.set_hold_fresh_status(false);
        assert_eq!(v.release_held_fresh_status(), 1);
    });
    dirty_a.update(&mut cx, |t, _| {
        t.set_hold_fresh_status(false);
        assert_eq!(t.release_held_fresh_status(), 1);
    });
    wait_until(&mut cx, "all 3 delayed lag status callbacks ran", |cx| {
        files_a.read_with(cx, |v, _| v.delivered_fresh_status.is_some())
            && viewer_b.read_with(cx, |v, _| v.delivered_fresh_status.is_some())
            && dirty_a.read_with(cx, |t, _| t.delivered_fresh_status == Some(false))
    });
    assert!(
        files_a.read_with(&cx, |v, _| v
            .delivered_fresh_status
            .as_ref()
            .unwrap()
            .status
            .entries
            .is_empty()),
        "held FilesView lag reply must carry stale clean payload"
    );
    assert!(
        viewer_b.read_with(&cx, |v, _| v
            .delivered_fresh_status
            .as_ref()
            .unwrap()
            .status
            .entries
            .is_empty()),
        "held UnifiedViewer lag reply must carry stale clean payload"
    );
    assert_eq!(
        files_a.read_with(&cx, |v, _| v.git_status()),
        Some(newer_live.clone()),
        "stale lag files_status must never overwrite newer FilesView live Status"
    );
    assert_eq!(
        viewer_b.read_with(&cx, |v, _| v.git_status()),
        Some(newer_live),
        "stale lag files_status must never overwrite newer UnifiedViewer live Status"
    );
    assert!(
        dirty_a.read_with(&cx, |t, _| t.dirty),
        "stale lag files_status must never overwrite newer DirtyTracker live Status"
    );

    // 2. Manual `refresh_tree` on FilesView held while a newer live Status arrives.
    files_a.update(&mut cx, |v, cx| {
        v.delivered_fresh_status = None;
        v.set_hold_fresh_status(true);
        v.refresh_tree(cx);
    });
    wait_until(&mut cx, "manual refresh_tree reply held", |cx| {
        files_a.read_with(cx, |v, _| v.held_fresh_status_ready_len() == 1)
    });
    let newer_manual_guard = GitStatus::new(
        vec![StatusEntry {
            path: "live_newer_than_manual.txt".into(),
            status: FileStatus::Untracked,
        }],
        Vec::new(),
    );
    hub.update(&mut cx, |_, cx| {
        cx.emit(FilesEvent::local_status(
            repo.clone(),
            PreparedStatus::new(newer_manual_guard.clone()),
            20,
            Some(2),
            false,
        ));
    });
    assert_eq!(
        files_a.read_with(&cx, |v, _| v.git_status()),
        Some(newer_manual_guard.clone())
    );
    files_a.update(&mut cx, |v, _| {
        v.set_hold_fresh_status(false);
        assert_eq!(v.release_held_fresh_status(), 1);
    });
    wait_until(&mut cx, "delayed manual refresh_tree callback ran", |cx| {
        files_a.read_with(cx, |v, _| v.delivered_fresh_status.is_some())
    });
    assert_eq!(
        files_a.read_with(&cx, |v, _| v.git_status()),
        Some(newer_manual_guard),
        "stale manual refresh_tree files_status must never overwrite newer live Status"
    );
}

#[test]
fn phase5_badges_resolve_token_pre_resolved_alias_and_opaque_non_local_keys() {
    use super::identity::FilesTarget;
    use runner_core::protocol::files::{
        FilesRoot, FilesRootOutcome, FilesRootSource, GitCheckout, GitStatus,
    };

    // Part A: Removing and re-adding a badge consumer with the SAME key and raw path while its
    // first resolution is still in flight allocates a fresh unique resolve token, so the obsolete
    // completion can never rebind the consumer or leak a second watch.
    {
        struct RetargetingTransport {
            repo_a: PathBuf,
            repo_b: PathBuf,
            calls: AtomicUsize,
            watched: Mutex<Vec<PathBuf>>,
            unwatched: Mutex<Vec<PathBuf>>,
        }

        impl Transport for RetargetingTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                match request {
                    Request::files_root_path { .. } => {
                        let call = self.calls.fetch_add(1, Ordering::AcqRel);
                        let top = if call == 0 {
                            self.repo_a.clone()
                        } else {
                            self.repo_b.clone()
                        };
                        Ok(Response::files_root_path(Ok(FilesRootOutcome::Root(
                            FilesRoot {
                                path: top.clone(),
                                name: "repo".into(),
                                cwd: None,
                                git: Some(GitCheckout {
                                    top,
                                    worktree: runner_core::protocol::files::WorktreeKind::Main,
                                    branch: Some("main".into()),
                                    commit: Some("abc1234".into()),
                                    worktrees: Vec::new(),
                                }),
                                source: FilesRootSource::Own,
                                own_checkout_top: None,
                                removed_checkout: None,
                            },
                        ))))
                    }
                    Request::files_watch { root } => {
                        self.watched.lock().unwrap().push(root);
                        Ok(Response::files_watch(Ok(())))
                    }
                    Request::files_unwatch { root } => {
                        self.unwatched.lock().unwrap().push(root);
                        Ok(Response::files_unwatch(Ok(())))
                    }
                    Request::files_watched_status { root } => {
                        let count = if root == self.repo_a { 11 } else { 22 };
                        Ok(Response::files_watched_status(Ok(GitStatus {
                            review_count: Some(count),
                            ..Default::default()
                        })))
                    }
                    _ => Err(ClientError::msg("unexpected request")),
                }
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                unreachable!("not used")
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let repo_a = init_repo(&temp.path().join("repo-a"));
        let repo_b = init_repo(&temp.path().join("repo-b"));
        let (mut cx, store, _core, _transport) = setup_store(temp.path(), &repo_a, None);
        let client = store.read_with(&cx, |s, _| s.client.clone());
        let badges = cx.update(|cx| checkout_badges(&client, cx));

        let retarget = Arc::new(RetargetingTransport {
            repo_a: repo_a.clone(),
            repo_b: repo_b.clone(),
            calls: AtomicUsize::new(0),
            watched: Mutex::new(Vec::new()),
            unwatched: Mutex::new(Vec::new()),
        });
        let retarget_client = DaemonClient::new(Arc::clone(&retarget) as Arc<dyn Transport>);
        let win = cx.add_window(|_, _| gpui::Empty);
        let owner = cx.new(|_| gpui::Empty);
        let key = BadgeConsumerKey::Pane {
            window_id: win.window_id(),
            tab_id: "tab-retarget".into(),
            pane_id: "pane-retarget".into(),
        };
        let same_raw = temp.path().join("retargeted-checkout-link");

        let (first_ready, release_tx) = badges.update(&mut cx, |svc, cx| {
            svc.register_target_connection(FilesTarget::Local, retarget_client, None);
            let gate = svc.stage_hold_next_resolve();
            svc.set_consumer(key.clone(), owner.entity_id(), same_raw.clone(), cx);
            gate
        });
        wait_until(&mut cx, "first resolve held after files_root_path", |_| {
            first_ready.load(Ordering::Acquire)
        });

        // Remove and re-add the SAME consumer key + raw path while resolve #1 is still in flight.
        badges.update(&mut cx, |svc, cx| {
            svc.remove_consumer(&key, cx);
            svc.set_consumer(key.clone(), owner.entity_id(), same_raw, cx);
        });
        wait_until(&mut cx, "re-added consumer binds to repo_b", |cx| {
            badges.read_with(cx, |b, _| {
                b.checkout_top(&key) == Some(repo_b.as_path())
                    && b.review_count(&key) == Some(22)
                    && b.completed_resolves() == 1
                    && b.all_registrations_idle()
            })
        });

        // Release obsolete resolve #1 (which returns repo_a); its completion must be ignored
        // without rebinding the consumer or subscribing a second watch on repo_a.
        release_tx.send(()).unwrap();
        wait_until(&mut cx, "obsolete resolve callback completed", |cx| {
            badges.read_with(cx, |b, _| b.completed_resolves() == 2)
        });
        cx.run_until_parked();
        assert_eq!(
            badges.read_with(&cx, |b, _| b.checkout_top(&key).map(Path::to_path_buf)),
            Some(repo_b.clone()),
            "obsolete resolve must not rebind consumer to repo_a"
        );
        assert_eq!(
            badges.read_with(&cx, |b, _| b.review_count(&key)),
            Some(22),
            "obsolete resolve must preserve repo_b count"
        );
        assert_eq!(
            retarget.watched.lock().unwrap().as_slice(),
            std::slice::from_ref(&repo_b),
            "obsolete resolve must never subscribe a leaked watch on repo_a"
        );

        badges.update(&mut cx, |svc, cx| svc.remove_consumer(&key, cx));
        wait_until(&mut cx, "retarget test watch released cleanly", |cx| {
            badges.read_with(cx, |b, _| {
                b.watched_roots().is_empty() && b.all_registrations_idle()
            }) && retarget.unwatched.lock().unwrap().as_slice() == std::slice::from_ref(&repo_b)
        });
    }

    // Part B: Pre-resolved local symlink alias routes status events and checkout lookups with
    // zero FS syscalls, while unknown unrelated paths never trigger foreground or background probes.
    #[cfg(unix)]
    {
        use super::tree::PreparedStatus;
        use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;

        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        std::fs::write(repo.join("a.txt"), "initial\ndirty\n").unwrap();
        let registered_alias = temp.path().join("registered-alias");
        let unknown_alias = temp.path().join("unknown-alias");
        std::os::unix::fs::symlink(&repo, &registered_alias).unwrap();
        std::os::unix::fs::symlink(&repo, &unknown_alias).unwrap();

        let (mut cx, store, core, _transport) = setup_store(temp.path(), &repo, None);
        let client = store.read_with(&cx, |s, _| s.client.clone());
        let hub = cx.update(|cx| super::hub(&client, cx));
        let badges = cx.update(|cx| checkout_badges(&client, cx));
        let win = cx.add_window(|_, _| gpui::Empty);
        let owner = cx.new(|_| gpui::Empty);
        let key = BadgeConsumerKey::Pane {
            window_id: win.window_id(),
            tab_id: "tab-alias".into(),
            pane_id: "pane-alias".into(),
        };
        badges.update(&mut cx, |svc, cx| {
            svc.set_consumer(key.clone(), owner.entity_id(), registered_alias.clone(), cx);
        });
        wait_until(&mut cx, "badge settled on pre-resolved alias", |cx| {
            badges.read_with(cx, |b, _| {
                b.review_count(&key) == Some(1) && b.all_registrations_idle()
            })
        });
        core.files.client_gone(0);
        cx.run_until_parked();

        assert_no_fs_syscalls(|| {
            assert_eq!(
                badges.read_with(&cx, |b, _| b.review_count_for_checkout(&registered_alias)),
                Some(1)
            );
            hub.update(&mut cx, |_, cx| {
                cx.emit(FilesEvent::local_status(
                    registered_alias.clone(),
                    PreparedStatus::new(GitStatus {
                        review_count: Some(7),
                        ..Default::default()
                    }),
                    30,
                    Some(1),
                    false,
                ));
                // Unknown unrelated alias must neither probe disk nor affect registered count.
                cx.emit(FilesEvent::local_status(
                    unknown_alias.clone(),
                    PreparedStatus::new(GitStatus {
                        review_count: Some(99),
                        ..Default::default()
                    }),
                    30,
                    Some(2),
                    false,
                ));
            });
            cx.run_until_parked();
        });
        assert_eq!(
            badges.read_with(&cx, |b, _| b.review_count(&key)),
            Some(7),
            "pre-resolved alias event must update badge count while unknown alias is ignored"
        );
        badges.update(&mut cx, |svc, cx| svc.remove_consumer(&key, cx));
        wait_until(&mut cx, "alias test watch released", |cx| {
            core.files.watched_roots().is_empty()
                && badges.read_with(cx, |b, _| b.all_registrations_idle())
        });
    }

    // Part C: Non-local target raw keys preserve exact opaque strings (`/a/./b` != `/a/b`),
    // never collapsing under Rust `PathBuf` component equality.
    {
        struct OpaqueTransport;
        impl Transport for OpaqueTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                match request {
                    Request::files_root_path { path, .. } => {
                        let raw = path.to_string_lossy();
                        if raw == "/a/./b" {
                            Ok(Response::files_root_path(Ok(FilesRootOutcome::Root(
                                FilesRoot {
                                    path: PathBuf::from("/a/./b"),
                                    name: "b".into(),
                                    cwd: None,
                                    git: Some(GitCheckout {
                                        top: PathBuf::from("/a/./b"),
                                        worktree: runner_core::protocol::files::WorktreeKind::Main,
                                        branch: Some("main".into()),
                                        commit: Some("abc1234".into()),
                                        worktrees: Vec::new(),
                                    }),
                                    source: FilesRootSource::Own,
                                    own_checkout_top: None,
                                    removed_checkout: None,
                                },
                            ))))
                        } else {
                            Ok(Response::files_root_path(Ok(FilesRootOutcome::Root(
                                FilesRoot {
                                    path,
                                    name: "b".into(),
                                    cwd: None,
                                    git: None,
                                    source: FilesRootSource::Own,
                                    own_checkout_top: None,
                                    removed_checkout: None,
                                },
                            ))))
                        }
                    }
                    Request::files_watch { .. } => Ok(Response::files_watch(Ok(()))),
                    Request::files_unwatch { .. } => Ok(Response::files_unwatch(Ok(()))),
                    Request::files_watched_status { .. } => {
                        Ok(Response::files_watched_status(Ok(GitStatus {
                            review_count: Some(5),
                            ..Default::default()
                        })))
                    }
                    _ => Err(ClientError::msg("unexpected request")),
                }
            }

            fn subscribe(&self) -> Box<dyn EventSubscription> {
                unreachable!("not used")
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(&temp.path().join("repo"));
        let (mut cx, store, _core, _transport) = setup_store(temp.path(), &repo, None);
        let client = store.read_with(&cx, |s, _| s.client.clone());
        let badges = cx.update(|cx| checkout_badges(&client, cx));
        let remote = FilesTarget::remote("opaque-peer");
        let opaque_client = DaemonClient::new(Arc::new(OpaqueTransport));
        let win = cx.add_window(|_, _| gpui::Empty);
        let owner = cx.new(|_| gpui::Empty);
        let key_dotted = BadgeConsumerKey::Pane {
            window_id: win.window_id(),
            tab_id: "tab-op".into(),
            pane_id: "pane-dotted".into(),
        };
        let key_plain = BadgeConsumerKey::Pane {
            window_id: win.window_id(),
            tab_id: "tab-op".into(),
            pane_id: "pane-plain".into(),
        };
        badges.update(&mut cx, |svc, cx| {
            svc.register_target_connection(remote.clone(), opaque_client, None);
            svc.set_consumer_for_target(
                key_dotted.clone(),
                owner.entity_id(),
                remote.clone(),
                PathBuf::from("/a/./b"),
                cx,
            );
            svc.set_consumer_for_target(
                key_plain.clone(),
                owner.entity_id(),
                remote,
                PathBuf::from("/a/b"),
                cx,
            );
        });
        wait_until(
            &mut cx,
            "distinct opaque keys resolve independently",
            |cx| {
                badges.read_with(cx, |b, _| {
                    b.is_git(&key_dotted) == Some(true)
                        && b.review_count(&key_dotted) == Some(5)
                        && b.is_git(&key_plain) == Some(false)
                        && b.all_registrations_idle()
                })
            },
        );
        badges.update(&mut cx, |svc, cx| {
            svc.remove_consumer(&key_dotted, cx);
            svc.remove_consumer(&key_plain, cx);
        });
        wait_until(&mut cx, "opaque consumers cleaned up", |cx| {
            badges.read_with(cx, |b, _| b.all_registrations_idle())
        });
    }
}

#[test]
fn phase5_delayed_async_root_acceptance_rejects_stale_root_change_and_navigator_switch() {
    use std::rc::Rc;
    use std::sync::atomic::AtomicBool;

    use super::identity::FilesTarget;
    use super::panel_view::{PeerRootCommit, PeerRootRequest, PeerRootSelectCallback};
    use crate::surfaces::panes::PathResolutionBatch;
    use crate::surfaces::side_panel::PeerRootSpec;

    let temp = tempfile::tempdir().unwrap();
    let repo_a = init_repo(&temp.path().join("repo-a"));
    let repo_b = init_repo(&temp.path().join("repo-b"));
    let repo_c = init_repo(&temp.path().join("repo-c"));

    let (mut cx, store, core, _transport) = setup_store(temp.path(), &repo_a, Some(&repo_b));
    let client = store.read_with(&cx, |s, _| s.client.clone());
    let hub = cx.update(|cx| super::hub(&client, cx));

    let root_changed_events: Arc<Mutex<Vec<(FilesTarget, gpui::EntityId)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&root_changed_events);
    let _hub_observer = cx.new(|cx| {
        cx.subscribe(&hub, move |_, _, event: &FilesEvent, _| {
            if let FilesEvent::RootChanged { target, origin, .. } = event {
                events_sink.lock().unwrap().push((target.clone(), *origin));
            }
        })
        .detach();
        gpui::Empty
    });

    let peer_ctx = |root: &Path| PanelContext {
        subject: PanelSubject::PeerPane {
            tab_id: "tab-peer".into(),
            pane_id: "pane-peer".into(),
        },
        surface: PanelSurface::Chat,
        cwd: None,
        project: None,
        remote: false,
        following: None,
        peer_root: Some(PeerRootSpec {
            root: root.to_path_buf(),
            tree_filter: None,
            normalized_root: Some(root.to_path_buf()),
        }),
    };

    struct HeldRootCallback {
        cb: PeerRootSelectCallback,
        first_entered: Arc<AtomicBool>,
        first_done: Arc<AtomicBool>,
        release_tx: Arc<Mutex<Option<futures::channel::oneshot::Sender<()>>>>,
    }

    // Helper building a PeerRootSelectCallback whose first commit holds on an async Task
    // until released, while subsequent commits resolve immediately to `subsequent_accept`.
    let make_callback =
        |scope: u64, first_accept: bool, subsequent_accept: bool| -> HeldRootCallback {
            let next_seq = Arc::new(AtomicUsize::new(0));
            let first_entered = Arc::new(AtomicBool::new(false));
            let first_done = Arc::new(AtomicBool::new(false));
            let (tx, rx) = futures::channel::oneshot::channel();
            let release_tx = Arc::new(Mutex::new(Some(tx)));
            let release_rx = Arc::new(Mutex::new(Some(rx)));

            let seq_for_begin = Arc::clone(&next_seq);
            let begin = Rc::new(move |_cx: &mut gpui::App| {
                let seq = seq_for_begin.fetch_add(1, Ordering::AcqRel) as u64 + 1;
                Some(PeerRootRequest {
                    token: (scope, seq),
                    batch: PathResolutionBatch::default(),
                })
            });
            let entered_for_commit = Arc::clone(&first_entered);
            let done_for_commit = Arc::clone(&first_done);
            let rx_for_commit = Arc::clone(&release_rx);
            let commit = Rc::new(move |commit: &PeerRootCommit, cx: &mut gpui::App| {
                if commit.token == (scope, 1) {
                    let entered = Arc::clone(&entered_for_commit);
                    let done = Arc::clone(&done_for_commit);
                    let rx = rx_for_commit.lock().unwrap().take();
                    cx.spawn(async move |_| {
                        entered.store(true, Ordering::Release);
                        if let Some(rx) = rx {
                            let _ = rx.await;
                        }
                        done.store(true, Ordering::Release);
                        first_accept
                    })
                } else {
                    gpui::Task::ready(subsequent_accept)
                }
            });
            HeldRootCallback {
                cb: PeerRootSelectCallback { begin, commit },
                first_entered,
                first_done,
                release_tx,
            }
        };

    // Part A: FilesView delayed async PeerRootSelectCallback::accept superseded by a newer
    // set_root(repo_c) + navigator switch to ChangesView.
    {
        let viewer = cx.new(|cx| UnifiedViewer::new(peer_ctx(&repo_a), cx));
        let files_view = cx.new(|cx| FilesView::new(peer_ctx(&repo_a), viewer.clone(), cx));
        let changes_view = cx.new(|cx| ChangesView::new(peer_ctx(&repo_a), viewer.clone(), cx));
        let HeldRootCallback {
            cb,
            first_entered,
            first_done,
            release_tx,
        } = make_callback(1, true, true);
        files_view.update(&mut cx, |v, cx| {
            v.set_peer_callbacks(Some(cb), None, None);
            v.set_shown(true, cx);
        });
        wait_until(&mut cx, "FilesView settled on repo_a", |cx| {
            core.files.watched_roots() == vec![repo_a.clone()]
                && files_view.read_with(cx, |v, _| {
                    v.watched().as_deref() == Some(repo_a.as_path())
                        && v.watch_registration().is_idle()
                })
        });

        // Start slow root switch to repo_b (held inside async PeerRootSelectCallback::accept).
        files_view.update(&mut cx, |v, cx| v.set_root(Some(repo_b.clone()), cx));
        wait_until(&mut cx, "FilesView async accept held for repo_b", |_| {
            first_entered.load(Ordering::Acquire)
        });
        assert_eq!(
            core.files.watched_roots(),
            vec![repo_a.clone()],
            "unaccepted repo_b switch must not switch watch before acceptance"
        );

        // Supersede with repo_c, then switch navigators from FilesView to ChangesView.
        files_view.update(&mut cx, |v, cx| v.set_root(Some(repo_c.clone()), cx));
        wait_until(&mut cx, "FilesView commits superseding repo_c", |cx| {
            files_view.read_with(cx, |v, _| {
                v.root_identity().is_some_and(|id| id.watch_path == repo_c)
                    && v.watched().as_deref() == Some(repo_c.as_path())
                    && v.watch_registration().is_idle()
            }) && core.files.watched_roots() == vec![repo_c.clone()]
        });
        let events_after_c = root_changed_events.lock().unwrap().len();
        assert_eq!(events_after_c, 1);
        assert_eq!(
            root_changed_events.lock().unwrap()[0],
            (FilesTarget::Local, files_view.entity_id())
        );

        files_view.update(&mut cx, |v, cx| v.set_shown(false, cx));
        changes_view.update(&mut cx, |v, cx| {
            v.set_context(peer_ctx(&repo_c), cx);
            v.set_shown(true, cx);
        });
        wait_until(
            &mut cx,
            "navigator handoff leaves only ChangesView watching repo_c",
            |cx| {
                files_view.read_with(cx, |v, _| {
                    v.watched().is_none() && v.watch_registration().is_idle()
                }) && changes_view.read_with(cx, |v, _| {
                    v.watched().as_deref() == Some(repo_c.as_path())
                        && v.in_flight_snapshot_seq().is_none()
                        && v.watch_registration().is_idle()
                }) && core.files.watched_roots() == vec![repo_c.clone()]
                    && core.files.watch_subscriber_count(0, &repo_c) == 1
            },
        );

        // Release delayed repo_b acceptance (returns true); stale root_change check must drop it.
        release_tx.lock().unwrap().take().unwrap().send(()).unwrap();
        wait_until(
            &mut cx,
            "FilesView delayed repo_b accept task finished",
            |_| first_done.load(Ordering::Acquire),
        );
        cx.run_until_parked();
        assert_eq!(
            files_view.read_with(&cx, |v, _| {
                v.root_identity().map(|id| id.watch_path.clone())
            }),
            Some(repo_c.clone()),
            "delayed stale FilesView acceptance must not overwrite repo_c identity"
        );
        assert_eq!(
            files_view.read_with(&cx, |v, _| v.watched()),
            None,
            "hidden FilesView must not re-subscribe on delayed stale acceptance"
        );
        assert_eq!(
            core.files.watched_roots(),
            vec![repo_c.clone()],
            "stale FilesView acceptance must never subscribe repo_b"
        );
        assert_eq!(
            root_changed_events.lock().unwrap().len(),
            events_after_c,
            "stale FilesView acceptance must not emit FilesEvent::RootChanged"
        );

        // Live edit in repo_c still reaches surviving ChangesView.
        std::fs::write(repo_c.join("part_a_live.txt"), "live\n").unwrap();
        wait_until(&mut cx, "ChangesView receives live edit in repo_c", |cx| {
            changes_view.read_with(cx, |v, _| {
                v.uncommitted_count().is_some_and(|n| n >= 1)
                    && v.in_flight_snapshot_seq().is_none()
            })
        });

        changes_view.update(&mut cx, |v, cx| v.set_shown(false, cx));
        wait_until(&mut cx, "Part A watches released cleanly", |cx| {
            core.files.watched_roots().is_empty()
                && files_view.read_with(cx, |v, _| v.watch_registration().is_idle())
                && changes_view.read_with(cx, |v, _| v.watch_registration().is_idle())
        });
    }

    // Part B: ChangesView delayed async PeerRootSelectCallback::accept superseded by a newer
    // set_root(repo_c) + navigator switch to FilesView, plus rejected (false) delayed acceptance.
    {
        root_changed_events.lock().unwrap().clear();
        let viewer = cx.new(|cx| UnifiedViewer::new(peer_ctx(&repo_a), cx));
        let files_view = cx.new(|cx| FilesView::new(peer_ctx(&repo_a), viewer.clone(), cx));
        let changes_view = cx.new(|cx| ChangesView::new(peer_ctx(&repo_a), viewer.clone(), cx));
        let HeldRootCallback {
            cb,
            first_entered,
            first_done,
            release_tx,
        } = make_callback(2, true, true);
        changes_view.update(&mut cx, |v, cx| {
            v.set_peer_callbacks(Some(cb), None);
            v.set_shown(true, cx);
        });
        wait_until(&mut cx, "ChangesView settled on repo_a", |cx| {
            core.files.watched_roots() == vec![repo_a.clone()]
                && changes_view.read_with(cx, |v, _| {
                    v.watched().as_deref() == Some(repo_a.as_path())
                        && v.in_flight_snapshot_seq().is_none()
                        && v.watch_registration().is_idle()
                })
        });

        // Start slow root switch to repo_b (held inside async PeerRootSelectCallback::accept).
        changes_view.update(&mut cx, |v, cx| v.set_root(Some(repo_b.clone()), cx));
        wait_until(&mut cx, "ChangesView async accept held for repo_b", |_| {
            first_entered.load(Ordering::Acquire)
        });

        // Supersede with repo_c, then switch navigators from ChangesView to FilesView.
        changes_view.update(&mut cx, |v, cx| v.set_root(Some(repo_c.clone()), cx));
        wait_until(&mut cx, "ChangesView commits superseding repo_c", |cx| {
            changes_view.read_with(cx, |v, _| {
                v.root_identity().is_some_and(|id| id.watch_path == repo_c)
                    && v.watched().as_deref() == Some(repo_c.as_path())
                    && v.in_flight_snapshot_seq().is_none()
                    && v.watch_registration().is_idle()
            }) && core.files.watched_roots() == vec![repo_c.clone()]
        });
        let events_after_c = root_changed_events.lock().unwrap().len();
        assert_eq!(events_after_c, 1);
        assert_eq!(
            root_changed_events.lock().unwrap()[0],
            (FilesTarget::Local, changes_view.entity_id())
        );

        changes_view.update(&mut cx, |v, cx| v.set_shown(false, cx));
        files_view.update(&mut cx, |v, cx| {
            v.set_context(peer_ctx(&repo_c), cx);
            v.set_shown(true, cx);
        });
        wait_until(
            &mut cx,
            "navigator handoff leaves only FilesView watching repo_c",
            |cx| {
                changes_view.read_with(cx, |v, _| {
                    v.watched().is_none() && v.watch_registration().is_idle()
                }) && files_view.read_with(cx, |v, _| {
                    v.watched().as_deref() == Some(repo_c.as_path())
                        && v.git_status().is_some()
                        && v.watch_registration().is_idle()
                }) && core.files.watched_roots() == vec![repo_c.clone()]
                    && core.files.watch_subscriber_count(0, &repo_c) == 1
            },
        );

        // Release delayed repo_b acceptance (returns true); stale root_change check must drop it.
        release_tx.lock().unwrap().take().unwrap().send(()).unwrap();
        wait_until(
            &mut cx,
            "ChangesView delayed repo_b accept task finished",
            |_| first_done.load(Ordering::Acquire),
        );
        cx.run_until_parked();
        assert_eq!(
            changes_view.read_with(&cx, |v, _| {
                v.root_identity().map(|id| id.watch_path.clone())
            }),
            Some(repo_c.clone()),
            "delayed stale ChangesView acceptance must not overwrite repo_c identity"
        );
        assert_eq!(
            changes_view.read_with(&cx, |v, _| v.watched()),
            None,
            "hidden ChangesView must not re-subscribe on delayed stale acceptance"
        );
        assert_eq!(
            core.files.watched_roots(),
            vec![repo_c.clone()],
            "stale ChangesView acceptance must never subscribe repo_b"
        );
        assert_eq!(
            root_changed_events.lock().unwrap().len(),
            events_after_c,
            "stale ChangesView acceptance must not emit FilesEvent::RootChanged"
        );

        // Live edit in repo_c still reaches surviving FilesView.
        assert_survivor_receives_live_edit(&mut cx, &files_view, &repo_c, "part_b_live.txt");

        // Rejected delayed acceptance (`false`) on active FilesView preserves repo_c watch & emits no RootChanged.
        let HeldRootCallback {
            cb: reject_cb,
            first_entered: rej_entered,
            first_done: rej_done,
            release_tx: rej_release,
        } = make_callback(3, false, false);
        files_view.update(&mut cx, |v, cx| {
            v.set_peer_callbacks(Some(reject_cb), None, None);
            v.set_root(Some(repo_b.clone()), cx);
        });
        wait_until(&mut cx, "rejected FilesView accept held", |_| {
            rej_entered.load(Ordering::Acquire)
        });
        rej_release
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .send(())
            .unwrap();
        wait_until(&mut cx, "rejected FilesView accept completed", |_| {
            rej_done.load(Ordering::Acquire)
        });
        cx.run_until_parked();
        assert_eq!(
            files_view.read_with(&cx, |v, _| v.watched()),
            Some(repo_c.clone()),
            "rejected async root acceptance must preserve current watch on repo_c"
        );
        assert_eq!(core.files.watched_roots(), vec![repo_c.clone()]);
        assert_eq!(
            root_changed_events.lock().unwrap().len(),
            events_after_c,
            "rejected async root acceptance must not emit FilesEvent::RootChanged"
        );

        files_view.update(&mut cx, |v, cx| v.set_shown(false, cx));
        wait_until(&mut cx, "Part B watches released cleanly", |cx| {
            core.files.watched_roots().is_empty()
                && files_view.read_with(cx, |v, _| v.watch_registration().is_idle())
                && changes_view.read_with(cx, |v, _| v.watch_registration().is_idle())
        });
    }
}
