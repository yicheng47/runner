use crate::surfaces::panes::{MIN_SPLIT_PANE_HEIGHT, MIN_SPLIT_PANE_WIDTH};
#[cfg(test)]
use crate::surfaces::{pane_close_behavior, PaneCloseBehavior};
use crate::*;
use gpui::Task;

// Fixed sidebar content with the computer picker measured 364.5 px at 1×.
const MIN_WINDOW_HEIGHT: f32 = 400.;

fn opening_window_minimum(settings: &AppSettings) -> gpui::Size<gpui::Pixels> {
    size(
        px((settings.sidebar_width
            + runner_app::ui::work_card::ISLAND_GAP
            + MIN_SPLIT_PANE_WIDTH
            + runner_app::ui::work_card::ISLAND_MARGIN)
            * settings.app_zoom),
        px(MIN_WINDOW_HEIGHT.max(
            runner_app::ui::work_card::ISLAND_TOP_MARGIN
                + PANE_HEADER_HEIGHT
                + MIN_SPLIT_PANE_HEIGHT
                + runner_app::ui::work_card::ISLAND_MARGIN,
        ) * settings.app_zoom),
    )
}

pub(crate) fn close_tab(this: &mut NativeRoot, window: &mut Window, cx: &mut Context<NativeRoot>) {
    if this.route == AppRoute::Settings {
        return;
    }
    if this.launcher_page_visible() {
        this.close_launcher_page(window, cx);
        return;
    }
    if this.tab_close_guarded() {
        return;
    }
    if this.remote_client.is_active() {
        this.close_remote_front_page(window, cx);
        return;
    }
    let drawer_focused = this.route == AppRoute::Chat
        && this.tabs.active().is_some_and(PaneLayout::drawer_open)
        && this.drawer_focus.contains_focused(window, cx);
    let mission_drawer_focused = matches!(this.route, AppRoute::Mission(_))
        && this.mission_workspace.read(cx).drawer_focused(window, cx);
    let leaves = (this.route == AppRoute::Chat)
        .then(|| this.tabs.active())
        .flatten()
        .map(|layout| layout.root.leaves().len())
        .unwrap_or_default();
    match close_target(&this.route, leaves, drawer_focused, mission_drawer_focused) {
        CloseTarget::ChatDrawer => this.hide_terminal_drawer(window, cx),
        CloseTarget::MissionDrawer => {
            this.mission_workspace
                .update(cx, |workspace, workspace_cx| {
                    workspace.close_focused_terminal_drawer_shell(window, workspace_cx)
                });
        }
        CloseTarget::Pane => {
            let Some((tab_id, pane_id, session_id, is_files)) = this.tabs.active().map(|layout| {
                let focused_files = layout
                    .root
                    .leaves()
                    .into_iter()
                    .find(|leaf| {
                        leaf.files_app().is_some()
                            && this
                                .peer_files
                                .contains_focus(&layout.id, &leaf.id, window, cx)
                    })
                    .map(|leaf| leaf.id.clone());
                let pane_id = focused_files.unwrap_or_else(|| layout.focused_pane_id.clone());
                let leaf = layout.leaf(&pane_id);
                let session_id = leaf.and_then(|leaf| leaf.session_id.clone());
                let is_files = leaf.is_some_and(|leaf| leaf.files_app().is_some());
                (layout.id.clone(), pane_id, session_id, is_files)
            }) else {
                return;
            };
            if is_files {
                if !this
                    .peer_files
                    .close_active_document_tab(&tab_id, &pane_id, window, cx)
                {
                    this.close_peer_files_pane(&tab_id, &pane_id, window, cx);
                }
                return;
            }
            let behavior = pane_close_behavior(
                session_id
                    .as_deref()
                    .and_then(|session_id| this.session_entry(session_id, cx))
                    .map(|entry| entry.agent_runtime.as_str()),
            );
            match (behavior, session_id) {
                (PaneCloseBehavior::CloseTerminal, Some(session_id)) => {
                    this.request_close_terminal_pane(&pane_id, &session_id, window, cx);
                }
                (PaneCloseBehavior::ArchiveChat, Some(session_id)) => {
                    this.request_close_chat_pane(&pane_id, &session_id, window, cx);
                }
                (PaneCloseBehavior::LayoutOnly, _) => this.close_pane(&pane_id, window, cx),
                (PaneCloseBehavior::CloseTerminal | PaneCloseBehavior::ArchiveChat, None) => {}
            }
        }
        CloseTarget::Tab => {
            if let Some((tab_id, pane_id)) = this.tabs.active().and_then(|layout| {
                let leaf = layout.focused_leaf()?;
                leaf.files_app()
                    .map(|_| (layout.id.clone(), leaf.id.clone()))
            }) {
                if !this
                    .peer_files
                    .close_active_document_tab(&tab_id, &pane_id, window, cx)
                {
                    this.close_peer_files_pane(&tab_id, &pane_id, window, cx);
                }
                return;
            }
            this.request_close_single_pane_tab(window, cx);
        }
        CloseTarget::None => {}
    }
}

#[cfg(not(test))]
pub(crate) fn close_window(
    this: &mut NativeRoot,
    window: &mut Window,
    cx: &mut Context<NativeRoot>,
) {
    #[cfg(any(windows, target_os = "linux"))]
    if cx.windows().len() == 1 {
        this.request_quit(window, cx);
        return;
    }
    this.prepare_window_close(window, cx);
    window.remove_window();
}

pub(crate) struct OpenedRunnerWindow {
    pub(crate) label: String,
    pub(crate) handle: gpui::WindowHandle<NativeRoot>,
}

type WindowOpenWaiter =
    futures::channel::oneshot::Sender<std::result::Result<gpui::WindowHandle<NativeRoot>, String>>;

struct PendingWindowOpen {
    origin: gpui::Point<gpui::Pixels>,
    waiters: Vec<WindowOpenWaiter>,
}

#[derive(Default)]
struct PendingWindowOpens {
    pending: HashMap<String, PendingWindowOpen>,
}

impl Global for PendingWindowOpens {}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum StartupRestorePhase {
    #[default]
    Ready,
    Restoring,
    Interrupted,
}

type DeferredStartupAction = Box<dyn FnOnce(&mut App)>;

#[derive(Default)]
struct StartupRestoreState {
    phase: StartupRestorePhase,
    deferred_actions: Vec<DeferredStartupAction>,
}

impl Global for StartupRestoreState {}

pub(crate) fn begin_startup_restore(cx: &mut App) {
    let state = cx.default_global::<StartupRestoreState>();
    state.phase = StartupRestorePhase::Restoring;
    state.deferred_actions.clear();
}

pub(crate) fn abort_startup_restore(cx: &mut App) {
    let state = cx.default_global::<StartupRestoreState>();
    state.phase = StartupRestorePhase::Interrupted;
    state.deferred_actions.clear();
}

pub(crate) fn finish_startup_restore(cx: &mut App) {
    let deferred = {
        let state = cx.default_global::<StartupRestoreState>();
        state.phase = StartupRestorePhase::Ready;
        std::mem::take(&mut state.deferred_actions)
    };
    if cx.try_global::<WindowLayoutCheckpoint>().is_some() {
        checkpoint_window_layout(cx);
    }
    for action in deferred {
        action(cx);
    }
}

#[cfg(not(test))]
pub(crate) fn startup_restore_in_progress(cx: &App) -> bool {
    cx.try_global::<StartupRestoreState>()
        .is_some_and(|state| state.phase == StartupRestorePhase::Restoring)
}

pub(crate) fn window_layout_checkpoints_suppressed(cx: &App) -> bool {
    cx.try_global::<StartupRestoreState>()
        .is_some_and(|state| state.phase != StartupRestorePhase::Ready)
}

/// Runs `action` immediately unless startup restore is in progress, in which
/// case it is queued in arrival order until restore completes (or dropped if
/// restore is interrupted by quit).
pub(crate) fn run_after_startup_restore(cx: &mut App, action: impl FnOnce(&mut App) + 'static) {
    match cx
        .try_global::<StartupRestoreState>()
        .map(|state| state.phase)
        .unwrap_or_default()
    {
        StartupRestorePhase::Ready => action(cx),
        StartupRestorePhase::Restoring => {
            cx.default_global::<StartupRestoreState>()
                .deferred_actions
                .push(Box::new(action));
        }
        StartupRestorePhase::Interrupted => {}
    }
}

pub(crate) fn request_new_window(cx: &mut App) {
    if cx.try_global::<GlobalAppStore>().is_none() {
        return;
    }
    run_after_startup_restore(cx, |cx| {
        let open = open_new_runner_window(None, cx);
        cx.spawn(async move |cx| match open.await {
            Ok(_) => {
                cx.update(|cx| cx.activate(true));
            }
            Err(error) => {
                eprintln!("Runner new window failed: {error:#}");
            }
        })
        .detach();
    });
}

pub(crate) fn request_check_for_updates(active: Option<gpui::AnyWindowHandle>, cx: &mut App) {
    if cx.try_global::<GlobalAppStore>().is_none() || cx.try_global::<GlobalUpdater>().is_none() {
        return;
    }
    run_after_startup_restore(cx, move |cx| {
        let native_window = |cx: &App| {
            cx.windows()
                .into_iter()
                .find_map(|window| window.downcast::<NativeRoot>())
        };
        let window = active
            .and_then(|window| window.downcast::<NativeRoot>())
            .filter(|window| window.read(cx).is_ok())
            .or_else(|| {
                cx.active_window()
                    .and_then(|window| window.downcast::<NativeRoot>())
            })
            .or_else(|| native_window(cx));
        let run_check = |window: gpui::WindowHandle<NativeRoot>, cx: &mut App| {
            cx.activate(true);
            let result = window.update(cx, |root, window, cx| {
                window.activate_window();
                crate::surfaces::update_ui::check_for_updates_from_menu(root, window, cx);
            });
            if let Err(error) = result {
                eprintln!("Runner check for updates failed: {error:#}");
            }
        };
        if let Some(window) = window {
            run_check(window, cx);
            return;
        }
        let reopen = reopen_main_window(cx);
        cx.spawn(async move |cx| match reopen.await {
            Ok(window) => {
                cx.update(|cx| run_check(window, cx));
            }
            Err(error) => {
                eprintln!("Runner check for updates failed: {error:#}");
            }
        })
        .detach();
    });
}

pub(crate) fn window_handle_for_label(
    cx: &App,
    label: &str,
) -> Option<gpui::WindowHandle<NativeRoot>> {
    cx.windows().into_iter().find_map(|handle| {
        let handle = handle.downcast::<NativeRoot>()?;
        handle
            .read(cx)
            .is_ok_and(|root| root.window_label == label)
            .then_some(handle)
    })
}

fn window_label_is_pending(cx: &App, label: &str) -> bool {
    cx.try_global::<PendingWindowOpens>()
        .is_some_and(|opens| opens.pending.contains_key(label))
}

fn window_label_is_open_or_pending(cx: &App, label: &str) -> bool {
    window_label_is_open(cx, label) || window_label_is_pending(cx, label)
}

fn wait_for_pending_window(
    label: String,
    rx: futures::channel::oneshot::Receiver<
        std::result::Result<gpui::WindowHandle<NativeRoot>, String>,
    >,
    cx: &App,
) -> Task<Result<OpenedRunnerWindow>> {
    cx.spawn(async move |_| match rx.await {
        Ok(Ok(handle)) => Ok(OpenedRunnerWindow { label, handle }),
        Ok(Err(error)) => Err(anyhow::anyhow!(error)),
        Err(_) => Err(anyhow::anyhow!("window open cancelled")),
    })
}

pub(crate) fn reopen_main_window(cx: &mut App) -> Task<Result<gpui::WindowHandle<NativeRoot>>> {
    if let Some(handle) = window_handle_for_label(cx, "main") {
        return Task::ready(Ok(handle));
    }
    let open = open_runner_window("main".into(), None, None, cx);
    cx.spawn(async move |_| open.await.map(|opened| opened.handle))
}

pub(crate) fn handle_reopen(cx: &mut App) {
    if cx.try_global::<GlobalAppStore>().is_none() || window_layout_checkpoints_suppressed(cx) {
        // Startup is still running (or quitting) and owns window lifecycle.
        return;
    }
    if window_label_is_open(cx, "main") {
        cx.activate(true);
        return;
    }
    let reopen = reopen_main_window(cx);
    cx.spawn(async move |cx| match reopen.await {
        Ok(_) => {
            cx.update(|cx| cx.activate(true));
        }
        Err(error) => {
            eprintln!("Runner main-window reopen failed: {error:#}");
        }
    })
    .detach();
}

pub(crate) fn open_new_runner_window(
    initial_route: Option<String>,
    cx: &mut App,
) -> Task<Result<OpenedRunnerWindow>> {
    let label = if !window_label_is_open_or_pending(cx, "main") {
        "main".into()
    } else {
        runner_core::protocol::window::allocate_label()
    };
    open_runner_window(label, initial_route, None, cx)
}

pub(crate) fn open_runner_window(
    label: String,
    initial_route: Option<String>,
    restored_window_state: Option<window_state::WindowState>,
    cx: &mut App,
) -> Task<Result<OpenedRunnerWindow>> {
    if label == "main" {
        if let Some(handle) = window_handle_for_label(cx, "main") {
            return Task::ready(Ok(OpenedRunnerWindow { label, handle }));
        }
    }
    if let Some(pending) = cx
        .default_global::<PendingWindowOpens>()
        .pending
        .get_mut(&label)
    {
        let (tx, rx) = futures::channel::oneshot::channel();
        pending.waiters.push(tx);
        return wait_for_pending_window(label, rx, cx);
    }

    let app_store = global_app_store(cx);
    let log_dir = cx.global::<GlobalNativePaths>().0.log_dir.clone();
    let core = app_store.read(cx).client.clone();
    let default_size = size(px(1440.), px(900.));
    #[cfg(not(target_os = "linux"))]
    let fallback = Bounds::centered(None, default_size, cx);
    #[cfg(target_os = "linux")]
    let fallback = platform_ui::initial_window_bounds(default_size, None, cx);
    let (bounds, initial_window_state) = if label == "main" {
        let displays = window_state::display_rects(cx);
        let default_rect = displays.first().copied().unwrap_or(window_state::Rect {
            x: f32::from(fallback.origin.x) as f64,
            y: f32::from(fallback.origin.y) as f64,
            width: f32::from(fallback.size.width) as f64,
            height: f32::from(fallback.size.height) as f64,
        });
        let restored = match window_state::load_and_migrate(
            &global_app_store(cx).read(cx).app_data_dir,
            &settings_path(&global_app_store(cx).read(cx).app_data_dir),
            default_rect,
        ) {
            Ok(state) => state,
            Err(error) => {
                eprintln!("Runner window-state restore failed: {error:#}");
                None
            }
        };
        (
            restored
                .map(|state| window_state::restored_bounds(state, &displays, fallback))
                .unwrap_or(WindowBounds::Windowed(fallback)),
            restored,
        )
    } else if let Some(state) = restored_window_state {
        let displays = window_state::display_rects(cx);
        (
            window_state::restored_bounds(state, &displays, fallback),
            Some(state),
        )
    } else {
        let origin = runner_core::protocol::window::cascade_reference(
            &core.window_snapshot().unwrap_or_default(),
            &label,
        )
        .and_then(|reference| window_origin_for_label(cx, &reference))
        .map(|origin| origin + point(px(32.), px(32.)))
        .unwrap_or(fallback.origin);
        #[cfg(target_os = "linux")]
        let bounds = platform_ui::initial_window_bounds(default_size, Some(origin), cx);
        #[cfg(not(target_os = "linux"))]
        let bounds = Bounds::new(origin, default_size);
        (WindowBounds::Windowed(bounds), None)
    };
    // The window re-registers when runnerd reconnects, so a dropped daemon
    // must not keep it from opening.
    if let Err(error) = core.window_register(&label) {
        eprintln!("Runner window {label} registration failed: {error:#}");
    }
    let open_label = label.clone();
    let open_task = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            #[cfg(target_os = "macos")]
            app_owns_titlebar_drag: true,
            window_min_size: Some(opening_window_minimum(&app_store.read(cx).settings)),
            #[cfg(target_os = "linux")]
            app_id: Some(platform_ui::DESKTOP_APP_ID.into()),
            #[cfg(target_os = "linux")]
            window_decorations: Some(gpui::WindowDecorations::Client),
            #[cfg(target_os = "linux")]
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            #[cfg(not(target_os = "linux"))]
            window_background: runner_app::appearance::effective(
                app_store.read(cx).settings.window_material,
                cx,
            )
            .background(),
            #[cfg(target_os = "macos")]
            titlebar: Some(TitlebarOptions {
                title: None,
                appears_transparent: true,
                // The zoom-aware AppKit frame path owns this position. Giving GPUI a second
                // position makes its resize callback race the frame update and visibly jump.
                traffic_light_position: None,
            }),
            #[cfg(any(windows, target_os = "linux"))]
            titlebar: Some(TitlebarOptions {
                title: Some("Runner".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            ..Default::default()
        },
        move |window, cx| {
            #[cfg(target_os = "linux")]
            window.set_background_appearance(platform_ui::window_background(
                window.window_decorations(),
            ));
            let root = cx.new(|cx| {
                NativeRoot::new(
                    open_label.clone(),
                    log_dir.clone(),
                    initial_route.clone(),
                    initial_window_state,
                    app_store.clone(),
                    window,
                    cx,
                )
            });
            let weak = root.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                #[cfg(any(windows, target_os = "linux"))]
                if cx.windows().len() == 1 {
                    let _ = weak.update(cx, |this, cx| this.request_quit(window, cx));
                    return false;
                }
                let _ = weak.update(cx, |this, cx| {
                    this.prepare_window_close(window, cx);
                });
                platform_ui::finish_window_close(window)
            });
            root
        },
    );
    let (tx, rx) = futures::channel::oneshot::channel();
    cx.default_global::<PendingWindowOpens>().pending.insert(
        label.clone(),
        PendingWindowOpen {
            origin: bounds.get_bounds().origin,
            waiters: vec![tx],
        },
    );
    let driver_label = label.clone();
    // Detach the driver so dropping a caller's Task cannot cancel GPUI's
    // pending open_window request before the OS window finishes opening.
    cx.spawn(async move |cx| {
        let result = open_task.await;
        cx.update(|cx| {
            let waiters = cx
                .default_global::<PendingWindowOpens>()
                .pending
                .remove(&driver_label)
                .map(|entry| entry.waiters)
                .unwrap_or_default();
            match result {
                Ok(handle) => {
                    if cx.try_global::<WindowLayoutCheckpoint>().is_some() {
                        checkpoint_window_layout(cx);
                    }
                    for waiter in waiters {
                        let _ = waiter.send(Ok(handle));
                    }
                }
                Err(error) => {
                    let _ = core.unregister(&driver_label);
                    let message = format!("{error:#}");
                    for waiter in waiters {
                        let _ = waiter.send(Err(message.clone()));
                    }
                }
            }
        });
    })
    .detach();
    wait_for_pending_window(label, rx, cx)
}

pub(crate) fn window_label_is_open(cx: &App, label: &str) -> bool {
    window_handle_for_label(cx, label).is_some()
}

pub(crate) fn window_origin_for_label(
    cx: &mut App,
    label: &str,
) -> Option<gpui::Point<gpui::Pixels>> {
    if let Some(origin) = cx.windows().into_iter().find_map(|handle| {
        let handle = handle.downcast::<NativeRoot>()?;
        if !handle.read(cx).is_ok_and(|root| root.window_label == label) {
            return None;
        }
        handle
            .update(cx, |_, window, _| window_state::outer_origin(window))
            .ok()
    }) {
        return Some(origin);
    }
    cx.try_global::<PendingWindowOpens>()
        .and_then(|opens| opens.pending.get(label))
        .map(|pending| pending.origin)
}

pub(crate) fn focus_other_window(label: &str, cx: &mut App) {
    let target = cx.windows().into_iter().find_map(|handle| {
        let typed = handle.downcast::<NativeRoot>()?;
        typed
            .read(cx)
            .is_ok_and(|root| root.window_label == label)
            .then_some(typed)
    });
    if let Some(target) = target {
        let _ = target.update(cx, |_, window, _| window.activate_window());
        cx.activate(true);
    }
}

#[cfg(test)]
mod open_tests {
    use super::*;
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    struct DroppableDaemon {
        core: runner_daemon::daemon::InProcessTransport,
        down: Arc<AtomicBool>,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Transport for DroppableDaemon {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            let name = format!("{request:?}");
            let name = name.split([' ', '{']).next().unwrap_or_default();
            self.log.lock().unwrap().push(name.to_owned());
            if self.down.load(Ordering::Acquire) {
                return Err(ClientError::msg("runnerd connection closed"));
            }
            self.core.call(request)
        }

        fn subscribe(&self) -> Box<dyn EventSubscription> {
            self.log.lock().unwrap().push("subscribe".into());
            self.core.subscribe()
        }
    }

    struct Fixture {
        cx: gpui::TestAppContext,
        core: runner_daemon::AppCore,
        down: Arc<AtomicBool>,
        log: Arc<Mutex<Vec<String>>>,
        _temp: tempfile::TempDir,
    }

    impl Fixture {
        fn with_runnerd_down() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = gpui::TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            cx.update(|cx| {
                cx.set_global(GlobalNativePaths(
                    runner_core::daemon_process::NativePaths::new(
                        temp.path().into(),
                        temp.path().join("logs"),
                    ),
                ))
            });
            let core = store.read_with(&cx, |store, _| store.test_core.clone());
            let down = Arc::new(AtomicBool::new(true));
            let log = Arc::new(Mutex::new(Vec::new()));
            store.update(&mut cx, |store, _| {
                store.client =
                    runner_core::protocol::DaemonClient::new(Arc::new(DroppableDaemon {
                        core: runner_daemon::daemon::InProcessTransport(core.clone()),
                        down: down.clone(),
                        log: log.clone(),
                    }));
            });
            Self {
                cx,
                core,
                down,
                log,
                _temp: temp,
            }
        }

        fn open_main(&mut self) -> String {
            let task = self
                .cx
                .update(|cx| open_runner_window("main".into(), None, None, cx));
            self.cx.run_until_parked();
            futures::executor::block_on(task)
                .expect("the window opens while runnerd is down")
                .label
        }

        fn registered(&self, label: &str) -> bool {
            self.core
                .windows
                .snapshot()
                .iter()
                .any(|entry| entry.label == label)
        }
    }

    #[test]
    fn window_opens_while_runnerd_is_down_and_registers_once_it_reconnects() {
        let mut fixture = Fixture::with_runnerd_down();
        let label = fixture.open_main();
        fixture.cx.run_until_parked();
        assert!(fixture.cx.update(|cx| window_label_is_open(cx, &label)));
        assert!(!fixture.registered(&label));

        fixture.down.store(false, Ordering::Release);
        fixture
            .core
            .events
            .emit("daemon/reconnected", &serde_json::Value::Null);
        fixture.cx.run_until_parked();
        assert!(fixture.registered(&label));
    }

    #[test]
    fn window_subscribes_before_its_first_reports_so_no_reconnect_is_lost() {
        let mut fixture = Fixture::with_runnerd_down();
        fixture.open_main();
        fixture.cx.run_until_parked();
        // A reconnect before the last subscription reaches a later report;
        // one after it reaches the listener.
        let log = fixture.log.lock().unwrap().clone();
        let subscribed = log.iter().rposition(|entry| entry == "subscribe").unwrap();
        assert!(
            log[subscribed..]
                .iter()
                .any(|entry| entry == "report_subjects"),
            "{log:?}"
        );
    }

    #[test]
    fn repeated_reopen_while_main_is_pending_opens_single_main_window() {
        let fixture = Fixture::with_runnerd_down();
        let (first, second) = fixture.cx.update(|cx| {
            handle_reopen(cx);
            let first = reopen_main_window(cx);
            handle_reopen(cx);
            let second = reopen_main_window(cx);
            assert!(window_label_is_pending(cx, "main"));
            (first, second)
        });
        fixture.cx.run_until_parked();
        let first_handle = futures::executor::block_on(first).expect("first reopen succeeds");
        let second_handle = futures::executor::block_on(second).expect("second reopen succeeds");
        assert_eq!(first_handle.window_id(), second_handle.window_id());
        fixture.cx.update(|cx| {
            assert!(!window_label_is_pending(cx, "main"));
            let native = cx
                .windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .collect::<Vec<_>>();
            assert_eq!(native.len(), 1);
            assert_eq!(native[0].read(cx).unwrap().window_label, "main");
        });
    }

    #[test]
    fn dropping_caller_task_does_not_cancel_window_open() {
        let fixture = Fixture::with_runnerd_down();
        fixture.cx.update(|cx| {
            let task = open_runner_window("main".into(), None, None, cx);
            drop(task);
            assert!(window_label_is_pending(cx, "main"));
        });
        fixture.cx.run_until_parked();
        fixture.cx.update(|cx| {
            assert!(!window_label_is_pending(cx, "main"));
            assert!(window_label_is_open(cx, "main"));
        });
    }

    #[test]
    fn rapid_new_window_opens_distinct_windows_without_duplicate_main() {
        let fixture = Fixture::with_runnerd_down();
        fixture.down.store(false, Ordering::Release);
        let (t1, t2, t3) = fixture.cx.update(|cx| {
            let t1 = open_new_runner_window(None, cx);
            let t2 = open_new_runner_window(None, cx);
            let t3 = open_new_runner_window(None, cx);
            assert!(window_label_is_pending(cx, "main"));
            (t1, t2, t3)
        });
        fixture.cx.run_until_parked();
        let o1 = futures::executor::block_on(t1).expect("first window opens");
        let o2 = futures::executor::block_on(t2).expect("second window opens");
        let o3 = futures::executor::block_on(t3).expect("third window opens");
        assert_eq!(o1.label, "main");
        assert_ne!(o2.label, "main");
        assert_ne!(o3.label, "main");
        assert_ne!(o2.label, o3.label);
        fixture.cx.update(|cx| {
            let mut labels = cx
                .windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .map(|handle| handle.read(cx).unwrap().window_label.clone())
                .collect::<Vec<_>>();
            labels.sort();
            let mut expected = vec![o1.label, o2.label, o3.label];
            expected.sort();
            assert_eq!(labels, expected);
        });
    }

    #[test]
    fn reopen_during_startup_restore_is_ignored() {
        let fixture = Fixture::with_runnerd_down();
        fixture.cx.update(|cx| {
            begin_startup_restore(cx);
            handle_reopen(cx);
            assert!(!window_label_is_pending(cx, "main"));
        });
        fixture.cx.run_until_parked();
        fixture.cx.update(|cx| {
            assert!(cx.windows().is_empty());
            finish_startup_restore(cx);
        });
    }

    #[test]
    fn saved_multi_window_layout_survives_interrupted_startup_restore() {
        let fixture = Fixture::with_runnerd_down();
        let saved_layout = window_state::WindowLayout {
            main_open: true,
            main_window: window_state::MainWindowState {
                route: Some("settings".into()),
                focused_at: 100,
            },
            secondary_windows: vec![window_state::SecondaryWindowState {
                frame: window_state::WindowState {
                    x: 160.,
                    y: 120.,
                    width: 1280.,
                    height: 840.,
                    maximized: false,
                },
                route: Some("chat".into()),
                focused_at: 200,
            }],
        };
        window_state::save_layout(fixture._temp.path(), &saved_layout).unwrap();

        let main_open = fixture.cx.update(|cx| {
            begin_startup_restore(cx);
            open_runner_window("main".into(), Some("settings".into()), None, cx)
        });
        fixture.cx.run_until_parked();
        futures::executor::block_on(main_open).expect("main window opens");

        // Trigger both ordinary and forced checkpoints while only one window is restored.
        fixture.cx.update(|cx| {
            assert_eq!(cx.windows().len(), 1);
            checkpoint_window_layout(cx);
            save_window_layout_checkpoint(cx, true);
        });
        fixture.cx.run_until_parked();
        let during_restore = window_state::read_layout(fixture._temp.path()).layout;
        assert_eq!(during_restore, saved_layout);

        // Interruption (e.g. quit before the second window restores) keeps checkpoints suppressed.
        fixture.cx.update(|cx| {
            abort_startup_restore(cx);
            checkpoint_window_layout(cx);
            save_window_layout_checkpoint(cx, true);
        });
        fixture.cx.run_until_parked();
        let after_abort = window_state::read_layout(fixture._temp.path()).layout;
        assert_eq!(after_abort, saved_layout);
    }

    #[test]
    fn completed_startup_restore_checkpoints_full_layout() {
        let fixture = Fixture::with_runnerd_down();
        fixture.down.store(false, Ordering::Release);
        let initial_layout = window_state::WindowLayout {
            main_open: true,
            main_window: window_state::MainWindowState::default(),
            secondary_windows: Vec::new(),
        };
        window_state::save_layout(fixture._temp.path(), &initial_layout).unwrap();

        let (main_open, secondary_open) = fixture.cx.update(|cx| {
            begin_startup_restore(cx);
            let main_open = open_runner_window("main".into(), None, None, cx);
            let secondary_open = open_runner_window(
                runner_core::protocol::window::allocate_label(),
                None,
                None,
                cx,
            );
            (main_open, secondary_open)
        });
        fixture.cx.run_until_parked();
        futures::executor::block_on(main_open).expect("main opens");
        futures::executor::block_on(secondary_open).expect("secondary opens");

        // Still suppressed before finish_startup_restore.
        assert_eq!(
            window_state::read_layout(fixture._temp.path()).layout,
            initial_layout
        );

        fixture.cx.update(finish_startup_restore);
        fixture.cx.run_until_parked();
        let persisted = window_state::read_layout(fixture._temp.path()).layout;
        assert!(persisted.main_open);
        assert_eq!(persisted.secondary_windows.len(), 1);
    }

    #[test]
    fn deferred_new_window_and_check_for_updates_run_after_startup_restore() {
        let fixture = Fixture::with_runnerd_down();
        fixture.down.store(false, Ordering::Release);
        let first_open = fixture.cx.update(|cx| {
            begin_startup_restore(cx);
            open_runner_window("main".into(), None, None, cx)
        });
        fixture.cx.run_until_parked();
        let main = futures::executor::block_on(first_open).expect("main opens");

        // User triggers two New Window presses, Check for Updates, and an automatic Dock reopen
        // while restore is still running (before the second saved window finishes opening).
        fixture.cx.update(|cx| {
            handle_reopen(cx);
            request_new_window(cx);
            request_new_window(cx);
            request_check_for_updates(None, cx);
        });
        fixture.cx.run_until_parked();
        fixture.cx.update(|cx| {
            assert_eq!(cx.windows().len(), 1);
            assert_ne!(main.handle.read(cx).unwrap().route, AppRoute::Settings);
        });

        let second_open = fixture.cx.update(|cx| {
            open_runner_window(
                runner_core::protocol::window::allocate_label(),
                None,
                None,
                cx,
            )
        });
        fixture.cx.run_until_parked();
        let second = futures::executor::block_on(second_open).expect("second opens");

        fixture.cx.update(|cx| {
            focus_other_window(&second.label, cx);
            finish_startup_restore(cx);
        });
        fixture.cx.run_until_parked();

        fixture.cx.update(|cx| {
            let native = cx
                .windows()
                .into_iter()
                .filter_map(|handle| handle.downcast::<NativeRoot>())
                .collect::<Vec<_>>();
            // 2 restored windows + 2 queued New Window presses.
            assert_eq!(native.len(), 4);
            let main_count = native
                .iter()
                .filter(|handle| handle.read(cx).unwrap().window_label == "main")
                .count();
            assert_eq!(main_count, 1);
            assert!(
                native
                    .iter()
                    .any(|handle| handle.read(cx).unwrap().route == AppRoute::Settings),
                "queued Check for Updates should open Settings on a restored window"
            );
        });
    }

    #[test]
    fn deferred_notification_routes_against_finished_restored_window_set() {
        use runner_core::protocol::node::{NodeRow, NodeType};
        let fixture = Fixture::with_runnerd_down();
        fixture.down.store(false, Ordering::Release);
        let row = NodeRow {
            id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
            parent_id: None,
            position: 0,
            node_type: NodeType::Tab,
            name: Some("Restored chat".into()),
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
        fixture.cx.update(|cx| {
            let store = global_app_store(cx);
            store.update(cx, |store, _| {
                crate::app_store::seed_mixed_working_sessions(store);
                store.nodes = vec![row.clone()];
            });
            cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
            crate::notifications::install(cx);
            begin_startup_restore(cx);
        });

        // First restored window opens on Settings; notification arrives before the second
        // restored window (holding `direct-agent`) finishes opening.
        let main_open = fixture
            .cx
            .update(|cx| open_runner_window("main".into(), Some("settings".into()), None, cx));
        fixture.cx.run_until_parked();
        let main = futures::executor::block_on(main_open).expect("main opens");

        fixture.cx.update(|cx| {
            crate::notifications::open("direct-agent", cx);
        });
        fixture.cx.run_until_parked();
        // Notification did not mutate main or open a stray extra window during restore.
        fixture.cx.update(|cx| {
            assert_eq!(cx.windows().len(), 1);
            assert_eq!(main.handle.read(cx).unwrap().route, AppRoute::Settings);
        });

        let secondary_open = fixture.cx.update(|cx| {
            open_runner_window(
                runner_core::protocol::window::allocate_label(),
                None,
                None,
                cx,
            )
        });
        fixture.cx.run_until_parked();
        let secondary = futures::executor::block_on(secondary_open).expect("secondary opens");
        fixture.cx.update(|cx| {
            let _ = secondary.handle.update(cx, |root, _, _| {
                root.tabs = TabSet::from_rows(std::slice::from_ref(&row));
                root.route = AppRoute::Chat;
            });
            // Startup focuses main last, then finishes restore so the queued notification click
            // resolves against both windows and focuses the secondary window holding the chat.
            focus_other_window(&main.label, cx);
            finish_startup_restore(cx);
        });
        fixture.cx.run_until_parked();

        fixture.cx.update(|cx| {
            assert_eq!(cx.windows().len(), 2);
            assert_eq!(main.handle.read(cx).unwrap().route, AppRoute::Settings);
            assert_eq!(
                cx.active_window().map(|handle| handle.window_id()),
                Some(secondary.handle.window_id())
            );
        });
    }

    #[test]
    fn aborted_startup_restore_drops_queued_actions() {
        let fixture = Fixture::with_runnerd_down();
        fixture.cx.update(|cx| {
            begin_startup_restore(cx);
            request_new_window(cx);
            abort_startup_restore(cx);
        });
        fixture.cx.run_until_parked();
        fixture.cx.update(|cx| {
            assert!(cx.windows().is_empty());
        });
    }
}

#[cfg(test)]
mod minimum_tests {
    use super::*;

    #[test]
    fn opening_floor_uses_saved_sidebar_width_and_zoom() {
        let mut settings = AppSettings {
            sidebar_width: 240.,
            app_zoom: 1.,
            ..Default::default()
        };
        assert_eq!(opening_window_minimum(&settings), size(px(491.), px(400.)));
        settings.sidebar_width = 320.;
        settings.app_zoom = 1.5;
        assert_eq!(opening_window_minimum(&settings), size(px(856.5), px(600.)));
    }
}
