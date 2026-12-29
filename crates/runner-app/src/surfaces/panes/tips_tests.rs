//! Automated verification for #1843 one-time Split → Files discovery tip.

use super::*;
use crate::app_settings::AppSettings;
use crate::first_time_tips::{
    FirstTimeTipCoordinator, TipId, TipPhase, QUIET_OPPORTUNITY_DELAY, VISIBLE_TIP_DURATION,
};
use crate::i18n::Locale;
use crate::test_support::StagedReplyGate;
use crate::theme::{DarkTheme, LightTheme, ThemeIntent};
use gpui::{point, px, size, Fill, Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use runner_core::pane_layout::{
    FilesPaneNavigator, FilesPaneState, PaneApp, PaneLayout, SplitOrientation,
};
use runner_core::protocol::terminal::{
    TerminalAttachment, TerminalController, TerminalFrame, TerminalMetadata, TerminalSnapshot,
    TerminalSubscription,
};
use runner_core::protocol::{
    ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
};
use runner_terminal::{Column, GridPoint, Line, SelectionKind, Side};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn wait_until(
    visual: &mut VisualTestContext,
    what: &str,
    mut pred: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        visual.run_until_parked();
        if pred(visual) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        visual.update(|window, _| window.refresh());
        std::thread::yield_now();
    }
}

fn wait_for_tip_visible(
    visual: &mut VisualTestContext,
    window: &WindowHandle<NativeRoot>,
    what: &str,
) {
    wait_until(visual, what, |v| {
        v.debug_bounds("FIRST_TIME_TIP_CARD").is_some()
            && window
                .read_with(v, |root, _| {
                    root.first_time_tips
                        .visible()
                        .is_some_and(|visible| visible.painted.get() && visible.recorded_seen)
                })
                .unwrap()
    });
}

fn wait_for_settings_on_disk(
    visual: &mut VisualTestContext,
    settings_path: &Path,
    expected_seen: bool,
) {
    wait_until(
        visual,
        if expected_seen {
            "split-files persisted in ui-settings.json"
        } else {
            "split-files absent in ui-settings.json"
        },
        |_| {
            AppSettings::load(settings_path)
                .ok()
                .is_some_and(|s| s.is_tip_seen(TipId::SplitFiles.id()) == expected_seen)
        },
    );
}

fn seed_running_session_tab_inner(
    store: &Entity<AppStore>,
    cx: &mut TestAppContext,
    session_id: &str,
    runtime: &str,
    cwd: Option<&Path>,
    project_id: Option<&str>,
    attach_bridge: bool,
) -> String {
    store.update(cx, |store, cx| {
        let core = store.test_core.clone();
        let conn = core.db.get().unwrap();
        let cwd_str = cwd.map(|p| p.to_string_lossy().into_owned());
        let command = if runtime == "shell" { "/bin/sh" } else { runtime };
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root, project_id)
             VALUES (?1, ?1, 'running', ?2, ?3, ?4, ?4, ?5)",
            (session_id, runtime, command, cwd_str.as_deref(), project_id),
        )
        .unwrap();
        let layout = PaneLayout::single(Some(session_id), &[session_id.to_owned()]);
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            project_id,
            session_id,
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        drop(conn);
        if attach_bridge {
            let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
                Arc::new(core.session_events());
            core.sessions
                .prepare_unlisted_terminal(session_id, (80, 24), &core.db, &events)
                .unwrap();
            store.bridge.attach(session_id).unwrap();
        }
        store.replace_nodes(
            runner_daemon::repo::node::list(&core.db.get().unwrap()).unwrap(),
            cx,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    })
}

fn seed_running_session_tab(
    store: &Entity<AppStore>,
    cx: &mut TestAppContext,
    session_id: &str,
    runtime: &str,
    cwd: Option<&Path>,
    project_id: Option<&str>,
) -> String {
    seed_running_session_tab_inner(store, cx, session_id, runtime, cwd, project_id, true)
}

fn open_window_on_tab(
    cx: &mut TestAppContext,
    store: &Entity<AppStore>,
    logs_dir: PathBuf,
    label: &str,
    tab_id: &str,
) -> (WindowHandle<NativeRoot>, VisualTestContext) {
    let tab_id = tab_id.to_owned();
    let label = label.to_owned();
    let store = store.clone();
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(label, logs_dir, None, None, store, window, cx);
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root.ensure_active_tab_attached(window, cx).unwrap();
        root.focus_active_terminal(window, cx);
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    (window, visual)
}

fn advance_quiet_delay(visual: &mut VisualTestContext) {
    visual
        .executor()
        .advance_clock(QUIET_OPPORTUNITY_DELAY + Duration::from_millis(50));
    visual.run_until_parked();
}

struct RecordingTerminalHost {
    cols: u16,
    rows: u16,
    cell_width: u16,
    cell_height: u16,
    inputs: Mutex<Vec<Vec<u8>>>,
    resizes: Mutex<Vec<(u16, u16)>>,
}

impl RecordingTerminalHost {
    fn with_size(cols: u16, rows: u16, cell_width: u16, cell_height: u16) -> Self {
        Self {
            cols,
            rows,
            cell_width,
            cell_height,
            inputs: Mutex::default(),
            resizes: Mutex::default(),
        }
    }
}

struct ClosedFrames;
impl TerminalSubscription for ClosedFrames {
    fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
        Err(ClientError::msg("closed"))
    }
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(|| {})
    }
}

impl Transport for RecordingTerminalHost {
    fn call(&self, request: Request) -> Result<Response, ClientError> {
        match request {
            Request::terminal_metadata { .. } => {
                Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
            }
            Request::terminal_observe_input { .. } => Ok(Response::terminal_observe_input(Ok(()))),
            _ => Err(ClientError::msg("unexpected request")),
        }
    }

    fn resize(&self, _: &str, _: u64, cols: u16, rows: u16, _: u16, _: u16) {
        self.resizes.lock().unwrap().push((cols, rows));
    }

    fn subscribe(&self) -> Box<dyn EventSubscription> {
        unreachable!()
    }

    fn attach(&self, _: &str) -> Result<TerminalAttachment, ClientError> {
        Ok(TerminalAttachment {
            subscriber_id: 1,
            snapshot: TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: false,
                seq: 0,
                activity: None,
                format: Default::default(),
                unavailable: false,
                cols: self.cols,
                rows: self.rows,
                cell_width: self.cell_width,
                cell_height: self.cell_height,
                title_stack: Vec::new(),
                controller: TerminalController::Desktop,
                bytes: b"ready\r\n".to_vec(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
            },
            frames: Box::new(ClosedFrames),
        })
    }

    fn input(&self, _: &str, bytes: &[u8]) -> Result<(), ClientError> {
        self.inputs.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
}

fn test_store_settings_path(root: &Path) -> PathBuf {
    root.join("settings.json")
}

fn relaunch_test_store(cx: &mut TestAppContext, root: &Path) -> Entity<AppStore> {
    use gpui::AppContext as _;
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;

    let env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&root.join("runner.db")).unwrap()),
        root.to_owned(),
        session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );
    let settings_path = test_store_settings_path(root);
    let settings = AppSettings::load(&settings_path).unwrap_or_default();
    let store = cx.new(|cx| {
        crate::app_store::AppStore::new(core, None, None, settings_path, settings, None, cx)
    });
    cx.update(|cx| {
        cx.set_global(crate::app_store::GlobalAppStore(store.clone()));
    });
    store
}

fn attach_recording_terminal_with_metrics(
    window: &WindowHandle<NativeRoot>,
    visual: &mut VisualTestContext,
    session_id: &str,
    cols: u16,
    rows: u16,
    cell_width: u16,
    cell_height: u16,
) -> Arc<RecordingTerminalHost> {
    let host = Arc::new(RecordingTerminalHost::with_size(
        cols,
        rows,
        cell_width,
        cell_height,
    ));
    let terminal = TerminalMirror::attach(
        DaemonClient::new(host.clone()),
        session_id.into(),
        Arc::new(|| {}),
    )
    .unwrap();
    window
        .update(visual, |root, window, cx| {
            let settings = root.settings(cx).clone();
            let style = crate::surfaces::app_shell::terminal_style_for(&settings, cx);
            let attached = AttachedChat::new(
                terminal,
                &style,
                &settings,
                cx,
                |this, result, cx| match result {
                    Ok(()) => this.note_first_time_tip_user_typing(cx),
                    Err(error) => this.show_chat_error(error, cx),
                },
            );
            let focus = attached.terminal_focus.clone();
            root.attached.insert(session_id.to_owned(), attached);
            focus.focus(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    host
}

fn attach_recording_terminal(
    window: &WindowHandle<NativeRoot>,
    visual: &mut VisualTestContext,
    session_id: &str,
) -> Arc<RecordingTerminalHost> {
    let initial = attach_recording_terminal_with_metrics(window, visual, session_id, 80, 24, 0, 0);
    let measured = window
        .read_with(visual, |root, cx| {
            root.attached[session_id]
                .terminal_interaction
                .read(cx)
                .pane_size
        })
        .unwrap();
    let Some(grid) = measured else {
        return initial;
    };
    attach_recording_terminal_with_metrics(
        window,
        visual,
        session_id,
        grid.cols,
        grid.rows,
        grid.cell_width,
        grid.cell_height,
    )
}

// ---------------------------------------------------------------------------
// 1. Eligible local chat and shell, persistence once, zero reflow & focus intact
// ---------------------------------------------------------------------------

#[test]
fn split_files_tip_shows_on_local_chat_and_shell_persists_once_and_preserves_grid_and_focus() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    for runtime in ["codex", "shell"] {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let other_project_dir = temp.path().join("other-project");
        std::fs::create_dir_all(&other_project_dir).unwrap();

        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let settings_path = test_store_settings_path(temp.path());
        let tab_a =
            seed_running_session_tab(&store, &mut cx, "live-a", runtime, Some(&workspace), None);
        let tab_b = seed_running_session_tab(
            &store,
            &mut cx,
            "live-b",
            runtime,
            Some(&other_project_dir),
            None,
        );
        cx.run_until_parked();

        let (window, mut visual) = open_window_on_tab(
            &mut cx,
            &store,
            temp.path().join("logs"),
            "eligible-win",
            &tab_a,
        );

        let before_pane_size = window
            .read_with(&visual, |root, cx| {
                root.attached["live-a"]
                    .terminal_interaction
                    .read(cx)
                    .pane_size
            })
            .unwrap();
        let before_split_bounds = window
            .read_with(&visual, |root, cx| {
                root.panes.split_menus[&SplitMenuKey {
                    surface: SplitMenuSurface::Pane,
                    tab_id: tab_a.clone(),
                    pane_id: "p1".into(),
                }]
                    .read(cx)
                    .anchor_bounds()
                    .unwrap()
            })
            .unwrap();

        // Not shown before quiet delay and not consumed yet.
        assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
        assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

        advance_quiet_delay(&mut visual);
        wait_for_tip_visible(&mut visual, &window, "split-files tip appears on live pane");

        // Highlighted Split button keeps exact same geometry; caret aligns with Split center.
        let (after_split_bounds, highlighted, visible_now, after_pane_size) = window
            .read_with(&visual, |root, cx| {
                let menu = root.panes.split_menus[&SplitMenuKey {
                    surface: SplitMenuSurface::Pane,
                    tab_id: tab_a.clone(),
                    pane_id: "p1".into(),
                }]
                    .read(cx);
                (
                    menu.anchor_bounds().unwrap(),
                    menu.is_trigger_highlighted(),
                    root.first_time_tips.visible().is_some(),
                    root.attached["live-a"]
                        .terminal_interaction
                        .read(cx)
                        .pane_size,
                )
            })
            .unwrap();
        assert_eq!(after_split_bounds, before_split_bounds);
        assert!(
            highlighted,
            "Split trigger must be highlighted while tip shows"
        );
        assert!(visible_now);
        assert_eq!(
            after_pane_size, before_pane_size,
            "tip must not trigger terminal grid reflow ({runtime})"
        );
        window
            .update(&mut visual, |root, window, _| {
                assert!(
                    root.attached["live-a"].terminal_focus.is_focused(window),
                    "tip must not grab focus from terminal ({runtime})"
                );
            })
            .unwrap();

        let caret = visual.debug_bounds("FIRST_TIME_TIP_CARET").unwrap();
        let card = visual.debug_bounds("FIRST_TIME_TIP_CARD").unwrap();
        assert!(
            (f32::from(caret.center().x) - f32::from(after_split_bounds.center().x)).abs() <= 1.5,
            "caret center must aim at Split button center: caret={caret:?} split={after_split_bounds:?}"
        );
        assert!(
            card.top() >= after_split_bounds.bottom(),
            "card must sit below Split button: card={card:?} split={after_split_bounds:?}"
        );

        // Seen state persisted to ui-settings.json on first visible display.
        wait_for_settings_on_disk(&mut visual, &settings_path, true);

        // Switching to another project/tab never repeats the tip.
        window
            .update(&mut visual, |root, window, cx| {
                root.tabs.activate(&tab_b);
                root.sync_active_chat_detail(cx);
                root.ensure_active_tab_attached(window, cx).unwrap();
                root.focus_active_terminal(window, cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        advance_quiet_delay(&mut visual);
        assert!(
            visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
            "tip must never repeat in another project ({runtime})"
        );

        // Clean close + simulated relaunch against same profile never repeats the tip.
        window
            .update(&mut visual, |root, window, cx| {
                root.prepare_window_close(window, cx);
            })
            .unwrap();
        drop(visual);
        let _ = window;
        drop(store);

        let store2 = relaunch_test_store(&mut cx, temp.path());
        assert!(
            store2.read_with(&cx, |s, _| s.settings.is_tip_seen("split-files")),
            "relaunch must load seenTips from disk ({runtime})"
        );
        let tab_c =
            seed_running_session_tab(&store2, &mut cx, "live-c", runtime, Some(&workspace), None);
        cx.run_until_parked();
        let (_window2, mut visual2) = open_window_on_tab(
            &mut cx,
            &store2,
            temp.path().join("logs-2"),
            "relaunch-win",
            &tab_c,
        );
        advance_quiet_delay(&mut visual2);
        assert!(
            visual2.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
            "tip must never repeat after relaunch ({runtime})"
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Exclusions (launcher, mission, archived, passive, disabled/changes-only,
//    no folder, missing folder without probe spin, narrow then widened, setup)
// ---------------------------------------------------------------------------

#[test]
fn split_files_tip_excludes_non_eligible_surfaces_settings_missing_and_narrow_without_consuming() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let valid_dir = temp.path().join("valid");
    std::fs::create_dir_all(&valid_dir).unwrap();
    let missing_dir = temp.path().join("does-not-exist");

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_valid = seed_running_session_tab(
        &store,
        &mut cx,
        "valid-chat",
        "codex",
        Some(&valid_dir),
        None,
    );
    let tab_no_folder =
        seed_running_session_tab(&store, &mut cx, "no-folder-chat", "codex", None, None);
    let tab_missing = seed_running_session_tab(
        &store,
        &mut cx,
        "missing-chat",
        "codex",
        Some(&missing_dir),
        None,
    );
    cx.run_until_parked();

    let (window, mut visual) = open_window_on_tab(
        &mut cx,
        &store,
        temp.path().join("logs"),
        "exclusions-win",
        &tab_no_folder,
    );

    // 2a. Session with no folder: never probes, never shows, never consumes.
    advance_quiet_delay(&mut visual);
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    assert_eq!(
        window
            .read_with(&visual, |root, _| root.first_time_tips.probe_count)
            .unwrap(),
        0
    );
    assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

    // 2b. Missing folder: probes ONCE, caches unavailable, does not spin or consume.
    window
        .update(&mut visual, |root, window, cx| {
            root.tabs.activate(&tab_missing);
            root.sync_active_chat_detail(cx);
            root.ensure_active_tab_attached(window, cx).unwrap();
            root.focus_active_terminal(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    wait_until(&mut visual, "missing-folder probe settles", |v| {
        window
            .read_with(v, |root, _| {
                root.first_time_tips.probe_count == 1
                    && root.first_time_tips.last_unavailable_target.is_some()
            })
            .unwrap()
    });
    // Additional renders & clock advances must not re-probe the same missing folder.
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    assert_eq!(
        window
            .read_with(&visual, |root, _| root.first_time_tips.probe_count)
            .unwrap(),
        1
    );
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

    // 2c. Switch to valid folder with disabled Files / File tree / Changes-only / routes / setup.
    window
        .update(&mut visual, |root, window, cx| {
            root.tabs.activate(&tab_valid);
            root.sync_active_chat_detail(cx);
            root.ensure_active_tab_attached(window, cx).unwrap();
            root.focus_active_terminal(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();

    // Disable Enable Files (both false) and Changes-only (files_view=false, changes_view=true).
    for (files_view, changes_view) in [(false, false), (false, true)] {
        store.update(&mut visual, |s, cx| {
            s.update_settings(
                |settings| {
                    settings.files_view = files_view;
                    settings.changes_view = changes_view;
                    true
                },
                false,
                cx,
            );
        });
        visual.run_until_parked();
        advance_quiet_delay(&mut visual);
        assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
        assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));
    }

    // Re-enable Files, test non-Chat routes (Launcher, ArchivedChat, Mission) and setup overlay.
    store.update(&mut visual, |s, cx| {
        s.update_settings(
            |settings| {
                settings.files_view = true;
                settings.changes_view = true;
                true
            },
            false,
            cx,
        );
    });
    for route in [
        AppRoute::Launcher,
        AppRoute::ArchivedChat,
        AppRoute::Mission("m1".into()),
    ] {
        window
            .update(&mut visual, |root, _, cx| {
                root.route = route.clone();
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        advance_quiet_delay(&mut visual);
        assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    }
    window
        .update(&mut visual, |root, window, cx| {
            root.route = AppRoute::Chat;
            root.setup.open = true;
            root.focus_active_terminal(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    window
        .update(&mut visual, |root, _, cx| {
            root.setup.open = false;
            cx.notify();
        })
        .unwrap();

    // 2d. Narrow window (pane width < 480px): stays deferred and unconsumed.
    visual.simulate_resize(size(px(640.), px(900.)));
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

    // 2e. Split launcher focused pane: excluded and unconsumed.
    visual.simulate_resize(size(px(1600.), px(900.)));
    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

    // Close the empty split pane, settle its close transition, then wait quiet delay -> appears!
    window
        .update(&mut visual, |root, window, cx| {
            let empty_id = root
                .tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.is_empty())
                .unwrap()
                .id
                .clone();
            root.close_pane(&empty_id, window, cx);
            root.focus_active_terminal(window, cx);
        })
        .unwrap();
    visual.executor().advance_clock(Duration::from_millis(400));
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    wait_for_tip_visible(
        &mut visual,
        &window,
        "tip appears once widened back on eligible pane",
    );
}

#[test]
fn split_files_tip_skips_passive_local_mirror_window() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_id = seed_running_session_tab(
        &store,
        &mut cx,
        "mirrored-chat",
        "codex",
        Some(&workspace),
        None,
    );
    cx.run_until_parked();

    // Window 1 owns the tab (mark window 1 inactive so it doesn't show the tip itself,
    // isolating Window 2 as an active passive mirror!).
    let (owner_win, mut owner_vis) = open_window_on_tab(
        &mut cx,
        &store,
        temp.path().join("logs-1"),
        "owner-win",
        &tab_id,
    );
    owner_vis.deactivate_window();
    owner_vis.run_until_parked();

    let (passive_win, mut passive_vis) = open_window_on_tab(
        &mut cx,
        &store,
        temp.path().join("logs-2"),
        "passive-win",
        &tab_id,
    );
    wait_until(
        &mut passive_vis,
        "window 2 recognized as passive mirror",
        |v| {
            passive_win
                .read_with(v, |root, cx| {
                    root.tabs
                        .active()
                        .is_some_and(|layout| root.is_passive_local_tab(layout, cx))
                })
                .unwrap()
        },
    );
    advance_quiet_delay(&mut passive_vis);
    assert!(
        passive_vis.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
        "passive local mirror must not display the Split -> Files tip"
    );
    assert!(!store.read_with(&passive_vis, |s, _| s.settings.is_tip_seen("split-files")));
    let _ = owner_win;
}

// ---------------------------------------------------------------------------
// 3. Deferral (typing, IME, selection, open menus/palette) & gated probe revalidation
// ---------------------------------------------------------------------------

#[test]
fn split_files_tip_defers_during_input_selection_menus_and_revalidates_gated_probes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let other_dir = temp.path().join("other");
    std::fs::create_dir_all(&other_dir).unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_a = seed_running_session_tab_inner(
        &store,
        &mut cx,
        "defer-a",
        "codex",
        Some(&workspace),
        None,
        false,
    );
    let tab_b =
        seed_running_session_tab(&store, &mut cx, "defer-b", "codex", Some(&other_dir), None);
    cx.run_until_parked();

    let (window, mut visual) = open_window_on_tab(
        &mut cx,
        &store,
        temp.path().join("logs"),
        "defer-win",
        &tab_a,
    );
    let _host = attach_recording_terminal(&window, &mut visual, "defer-a");

    // 3a. Typing mid-wait resets the quiet delay without consuming.
    visual.executor().advance_clock(Duration::from_millis(600));
    visual.run_until_parked();
    visual.simulate_keystrokes("x");
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(600));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
        "typing 600ms ago must keep the 1000ms quiet timer deferred"
    );
    assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

    // 3b. Active IME composition and text selection both defer without consuming.
    window
        .update(&mut visual, |root, _, cx| {
            root.attached["defer-a"]
                .terminal_input
                .update(cx, |input, cx| {
                    input.replace_and_mark_text(None, "ni", Some(2..2));
                    cx.notify();
                });
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    assert!(
        visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
        "IME composition must defer the tip"
    );
    window
        .update(&mut visual, |root, _, cx| {
            root.attached["defer-a"]
                .terminal_input
                .update(cx, |input, cx| {
                    input.cancel_composition();
                    cx.notify();
                });
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();

    // Make a real multi-column visible selection, confirm tip defers while selected,
    // then clear with a plain left click inside the terminal (leaving SelectionKind::Simple
    // anchor intact) and confirm is_selecting() clears so the tip is not permanently blocked!
    window
        .update(&mut visual, |root, _, cx| {
            let chat = &root.attached["defer-a"];
            let sel_id = chat.terminal_interaction.read(cx).active_selection_id();
            chat.terminal.start_selection_for(
                sel_id,
                SelectionKind::Simple,
                GridPoint::new(Line(0), Column(0)),
                Side::Left,
            );
            chat.terminal.update_selection_for(
                sel_id,
                GridPoint::new(Line(0), Column(4)),
                Side::Right,
            );
            cx.notify();
        })
        .unwrap();
    wait_until(&mut visual, "terminal selection snapshot publishes", |v| {
        window
            .read_with(v, |root, cx| {
                root.attached["defer-a"]
                    .terminal_interaction
                    .read(cx)
                    .is_selecting()
            })
            .unwrap()
    });
    advance_quiet_delay(&mut visual);
    assert!(
        visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
        "visible terminal selection must defer the tip"
    );
    let pane_bounds = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    visual.simulate_click(pane_bounds.center(), Modifiers::default());
    wait_until(
        &mut visual,
        "single click clears selection without leaving is_selecting stuck",
        |v| {
            window
                .read_with(v, |root, cx| {
                    !root.attached["defer-a"]
                        .terminal_interaction
                        .read(cx)
                        .is_selecting()
                })
                .unwrap()
        },
    );
    // Verify a quiet pane that received a plain single click is still eligible to schedule.
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(
        window
            .read_with(&visual, |root, _| {
                matches!(root.first_time_tips.phase, TipPhase::Scheduled { .. })
            })
            .unwrap(),
        "plain left click clearing selection must allow tip to schedule after quiet delay"
    );

    // 3c. Open Split menu defers without consuming.
    window
        .update(&mut visual, |root, window, cx| {
            let menu = root.panes.split_menus[&SplitMenuKey {
                surface: SplitMenuSurface::Pane,
                tab_id: tab_a.clone(),
                pane_id: "p1".into(),
            }]
                .clone();
            menu.update(cx, |m, cx| m.toggle_open(window, cx));
        })
        .unwrap();
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    window
        .update(&mut visual, |root, window, cx| {
            let menu = root.panes.split_menus[&SplitMenuKey {
                surface: SplitMenuSurface::Pane,
                tab_id: tab_a.clone(),
                pane_id: "p1".into(),
            }]
                .clone();
            menu.update(cx, |m, cx| m.toggle_open(window, cx));
            root.focus_active_terminal(window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // 3d. Command palette open defers without consuming.
    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_search(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    window
        .update(&mut visual, |root, window, cx| {
            root.command_palette
                .update(cx, |palette, cx| palette.dismiss(window, cx));
            root.focus_active_terminal(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();

    // 3e. Gated folder probe: switching tabs mid-probe cancels stale callback cleanly.
    let (gate, handle) = StagedReplyGate::pair();
    window
        .update(&mut visual, |root, _, _| {
            root.first_time_tips.probe_gates.push_back(gate);
        })
        .unwrap();
    advance_quiet_delay(&mut visual);
    wait_until(&mut visual, "probe reaches gate", |_| handle.is_entered());

    // Switch to tab_b while tab_a's probe is paused -> task cancels immediately on tab switch!
    window
        .update(&mut visual, |root, window, cx| {
            root.tabs.activate(&tab_b);
            root.sync_active_chat_detail(cx);
            root.ensure_active_tab_attached(window, cx).unwrap();
            root.focus_active_terminal(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    let ack = handle.release();
    visual.run_until_parked();
    assert!(
        !ack.is_applied(),
        "switching tabs mid-probe must cancel the stale probe task"
    );
    assert!(
        visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
        "stale probe from tab_a must not present on tab_b"
    );
    assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

    // 3f. Gated folder probe: pane narrowing BEFORE the next frame finishes cancels or
    //     fails post-probe delayed revalidation without presenting or consuming seen_tips.
    //     First verify post-probe revalidation deterministically (bounds narrow while probe
    //     is already paused at the gate, without a re-render cancelling it first).
    let (gate2, handle2) = StagedReplyGate::pair();
    window
        .update(&mut visual, |root, _, _| {
            root.first_time_tips.probe_gates.push_back(gate2);
        })
        .unwrap();
    advance_quiet_delay(&mut visual);
    wait_until(&mut visual, "second probe reaches gate", |_| {
        handle2.is_entered()
    });
    window
        .update(&mut visual, |root, _, _| {
            root.front_page_pane_bounds_mut()
                .insert(PaneKey::new(&tab_b, "p1"), size(px(360.), px(800.)));
        })
        .unwrap();
    let ack2 = handle2.release();
    wait_until(&mut visual, "narrowed probe completes", |_| {
        ack2.is_applied()
    });
    assert!(
        visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
        "delayed revalidation must reject presentation after pane narrowed mid-probe"
    );
    assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

    // Now verify resizing to narrow and refreshing cancels an in-flight probe deterministically.
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    let (gate3, handle3) = StagedReplyGate::pair();
    window
        .update(&mut visual, |root, _, _| {
            root.first_time_tips.probe_gates.push_back(gate3);
        })
        .unwrap();
    advance_quiet_delay(&mut visual);
    wait_until(&mut visual, "third probe reaches gate", |_| {
        handle3.is_entered()
    });
    visual.simulate_resize(size(px(620.), px(900.)));
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    let ack3 = handle3.release();
    visual.run_until_parked();
    assert!(
        !ack3.is_applied(),
        "narrowing window and repainting must cancel the in-flight probe"
    );
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

    // Widening back now delivers the deferred tip!
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    advance_quiet_delay(&mut visual);
    wait_for_tip_visible(&mut visual, &window, "deferred tip appears after widening");
}

// ---------------------------------------------------------------------------
// 4. Single-window ownership across two windows & release before paint
// ---------------------------------------------------------------------------

#[test]
fn split_files_tip_single_window_ownership_and_release_before_paint() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let dir_a = temp.path().join("dir-a");
    let dir_b = temp.path().join("dir-b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_a = seed_running_session_tab(&store, &mut cx, "win-a", "codex", Some(&dir_a), None);
    let tab_b = seed_running_session_tab(&store, &mut cx, "win-b", "codex", Some(&dir_b), None);
    cx.run_until_parked();

    let (w1, mut vis1) =
        open_window_on_tab(&mut cx, &store, temp.path().join("logs-1"), "w1", &tab_a);
    let (w2, mut vis2) =
        open_window_on_tab(&mut cx, &store, temp.path().join("logs-2"), "w2", &tab_b);

    // Hold coordinator lease for w1 (pre-paint, no render dismissal on w1) while w2 is active:
    // w2 MUST stay blocked and must not consume seen_tips!
    let w1_id = w1.window_id();
    vis2.update(|window, cx| {
        window.activate_window();
        assert!(FirstTimeTipCoordinator::try_claim(
            w1_id,
            TipId::SplitFiles,
            cx
        ));
    });
    vis2.run_until_parked();
    advance_quiet_delay(&mut vis2);
    assert!(
        vis2.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
        "w2 must not present while w1 holds single-window coordinator ownership"
    );
    assert!(!store.read_with(&vis2, |s, _| s.settings.is_tip_seen("split-files")));

    // Closing w1 before its tip ever painted must release the lease WITHOUT consuming seen_tips.
    w1.update(&mut vis1, |root, window, cx| {
        root.first_time_tips.phase = TipPhase::Visible(crate::first_time_tips::VisibleTipState {
            tip: TipId::SplitFiles,
            instance_id: root.first_time_tips.next_instance_id(),
            target: crate::first_time_tips::TipTarget {
                tab_id: tab_a.clone(),
                pane_id: "p1".into(),
                session_id: "win-a".into(),
                folder: dir_a.clone(),
            },
            painted: std::rc::Rc::new(std::cell::Cell::new(false)),
            recorded_seen: false,
            card_bounds: std::rc::Rc::new(std::cell::Cell::new(None)),
            caret_bounds: std::rc::Rc::new(std::cell::Cell::new(None)),
            timer: crate::first_time_tips::VisibleTipTimer::new(VISIBLE_TIP_DURATION),
            timer_started: false,
        });
        root.prepare_window_close(window, cx);
    })
    .unwrap();
    vis2.update(|window, _| window.refresh());
    vis2.run_until_parked();
    assert!(!store.read_with(&vis2, |s, _| s.settings.is_tip_seen("split-files")));
    assert_eq!(
        vis2.update(|_, cx| FirstTimeTipCoordinator::active_owner(cx)),
        None
    );

    // Now w2 is unblocked and presents the tip cleanly!
    advance_quiet_delay(&mut vis2);
    wait_for_tip_visible(
        &mut vis2,
        &w2,
        "w2 presents tip after w1 releases pre-paint",
    );
    assert_eq!(
        vis2.update(|_, cx| FirstTimeTipCoordinator::active_owner(cx)),
        Some((w2.window_id(), TipId::SplitFiles))
    );
}

// ---------------------------------------------------------------------------
// 5. Prior opening & restored review retire tip; failed/external/old-sidebar do not
// ---------------------------------------------------------------------------

#[test]
fn split_files_tip_prior_open_and_restored_files_retire_while_failed_external_and_sidebar_do_not() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    // 5a. Prior successful open via shortcut (⇧⌘E / ShowFiles) retires and persists across relaunch.
    {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let settings_path = test_store_settings_path(temp.path());
        let tab_id = seed_running_session_tab(
            &store,
            &mut cx,
            "shortcut-chat",
            "codex",
            Some(&workspace),
            None,
        );
        cx.run_until_parked();
        let (window, mut visual) = open_window_on_tab(
            &mut cx,
            &store,
            temp.path().join("logs"),
            "prior-open",
            &tab_id,
        );

        // Open peer Files via ShowFiles BEFORE the 1000ms tip timer fires.
        window
            .update(&mut visual, |root, window, cx| {
                root.open_peer_files(
                    PeerFilesOrigin::TabPane {
                        tab_id: tab_id.clone(),
                        source_pane_id: "p1".into(),
                        from_click: false,
                        from_split_menu: false,
                    },
                    PeerFilesIntent::ShowFiles,
                    window,
                    cx,
                );
            })
            .unwrap();
        wait_until(&mut visual, "peer Files pane opens via shortcut", |v| {
            window
                .read_with(v, |root, _| {
                    root.tabs
                        .active()
                        .is_some_and(|t| t.root.leaves().iter().any(|l| l.files_app().is_some()))
                })
                .unwrap()
        });
        wait_for_settings_on_disk(&mut visual, &settings_path, true);
        assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());

        // Close the Files pane and wait -> must stay retired!
        window
            .update(&mut visual, |root, window, cx| {
                let files_id = root
                    .tabs
                    .active()
                    .unwrap()
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some())
                    .unwrap()
                    .id
                    .clone();
                root.close_pane(&files_id, window, cx);
                root.focus_active_terminal(window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        advance_quiet_delay(&mut visual);
        assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
    }

    // 5b. Restored peer Files pane in saved tabs retires tip immediately on store startup.
    {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut cx = TestAppContext::single();
        {
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let files_layout = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
                root: workspace.clone(),
                tree_filter: None,
                navigator: FilesPaneNavigator::Files,
            }));
            store.update(&mut cx, |store, _| {
                let conn = store.test_core.db.get().unwrap();
                runner_daemon::repo::node::create_tab(
                    &conn,
                    None,
                    "Restored Files",
                    0,
                    &files_layout.serialize().unwrap(),
                )
                .unwrap();
            });
            drop(store);
        }
        // Fresh store load simulates relaunch with an existing restored Files pane.
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        assert!(
            store.read_with(&cx, |s, _| s.settings.is_tip_seen("split-files")),
            "existing restored peer Files pane must retire split-files tip"
        );
    }

    // 5c. Cancelled folder chooser (failed peer Files open) and old archived right sidebar
    //     do NOT retire the tip!
    {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let tab_no_folder =
            seed_running_session_tab(&store, &mut cx, "no-dir", "codex", None, None);
        let tab_valid = seed_running_session_tab(
            &store,
            &mut cx,
            "valid-after",
            "codex",
            Some(&workspace),
            None,
        );
        cx.run_until_parked();

        let (window, mut visual) = open_window_on_tab(
            &mut cx,
            &store,
            temp.path().join("logs"),
            "non-retiring",
            &tab_no_folder,
        );
        // Cancelled folder chooser on no-folder pane.
        window
            .update(&mut visual, |root, window, cx| {
                root.peer_files.next_choose_folder = Some(None);
                root.open_peer_files(
                    PeerFilesOrigin::TabPane {
                        tab_id: tab_no_folder.clone(),
                        source_pane_id: "p1".into(),
                        from_click: true,
                        from_split_menu: false,
                    },
                    PeerFilesIntent::ShowFiles,
                    window,
                    cx,
                );
            })
            .unwrap();
        visual.run_until_parked();
        assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

        // Opening the legacy right side panel on ArchivedChat does NOT retire the tip.
        window
            .update(&mut visual, |root, _, cx| {
                root.route = AppRoute::ArchivedChat;
                root.set_chat_panel_open(true, cx);
            })
            .unwrap();
        visual.run_until_parked();
        assert!(!store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));

        // Opening a terminal file link via external editor fallback does NOT retire the tip.
        let sample_file = workspace.join("note.rs");
        std::fs::write(&sample_file, "fn main() {}\n").unwrap();
        store.update(&mut visual, |s, cx| {
            s.update_settings(
                |settings| {
                    settings.file_link_open_in = crate::app_settings::FileLinkOpenIn::Editor;
                    true
                },
                false,
                cx,
            );
        });
        visual.run_until_parked();
        let route = window
            .update(&mut visual, |root, _, cx| {
                root.file_link_route("valid-after", cx)
            })
            .unwrap();
        crate::file_links::LAUNCHED.with(|l| l.borrow_mut().clear());
        visual.update(|_, cx| {
            route.open(
                crate::file_links::FileLinkTarget {
                    path: sample_file.clone(),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
        });
        visual.run_until_parked();
        assert!(
            crate::file_links::LAUNCHED.with(|l| !l.borrow().is_empty()),
            "external editor fallback must have launched externally"
        );
        assert!(
            !store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")),
            "external editor fallback must not retire the Split -> Files tip"
        );

        // Returning to eligible live local chat still presents the tip!
        window
            .update(&mut visual, |root, window, cx| {
                root.route = AppRoute::Chat;
                root.tabs.activate(&tab_valid);
                root.sync_active_chat_detail(cx);
                root.ensure_active_tab_attached(window, cx).unwrap();
                root.focus_active_terminal(window, cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        advance_quiet_delay(&mut visual);
        wait_for_tip_visible(
            &mut visual,
            &window,
            "tip still appears after non-retiring failed open and old sidebar",
        );
    }

    // 5d. Malformed ui-settings.json (settings_load_failed): restored peer Files tab, direct
    //     open, and tip display may retire in memory, but MUST NEVER overwrite the malformed file.
    {
        use gpui::AppContext as _;
        use runner_daemon::{db, session, shell_path};
        use std::sync::RwLock;

        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let malformed_path = test_store_settings_path(temp.path());
        let malformed_raw = "{ invalid json that must stay untouched";
        std::fs::write(&malformed_path, malformed_raw).unwrap();

        let mut cx = TestAppContext::single();
        // Seed a restored Files tab in SQLite.
        let seed_store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let files_layout = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
            root: workspace.clone(),
            tree_filter: None,
            navigator: FilesPaneNavigator::Files,
        }));
        let files_tab_id = seed_store.update(&mut cx, |store, _| {
            let conn = store.test_core.db.get().unwrap();
            runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "Restored Files",
                1,
                &files_layout.serialize().unwrap(),
            )
            .unwrap()
            .id
        });
        drop(seed_store);

        // Open a fresh store with settings_error = Some(...) simulating a malformed profile file.
        let env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
        let discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
        let core = crate::test_support::core(
            Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap()),
            temp.path().to_owned(),
            session::SessionManager::new(
                env.clone(),
                discovery.clone(),
                Arc::new(session::pty_runtime::PtyRuntime::new()),
            ),
            env,
            discovery,
        );
        let err_store = cx.new(|cx| {
            crate::app_store::AppStore::new(
                core,
                None,
                None,
                malformed_path.clone(),
                AppSettings::default(),
                Some("parse error".into()),
                cx,
            )
        });
        cx.update(|cx| {
            cx.set_global(crate::app_store::GlobalAppStore(err_store.clone()));
        });
        // Restored Files tab retires in memory without overwriting the malformed file.
        assert!(err_store.read_with(&cx, |s, _| s.settings.is_tip_seen("split-files")));
        err_store.update(&mut cx, |store, _| store.flush_pending_settings_save());
        assert_eq!(
            std::fs::read_to_string(&malformed_path).unwrap(),
            malformed_raw,
            "startup restored retirement must never overwrite malformed ui-settings.json"
        );

        let (win, mut visual) = open_window_on_tab(
            &mut cx,
            &err_store,
            temp.path().join("logs-err"),
            "err-win",
            &files_tab_id,
        );
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        err_store.update(&mut visual, |store, _| store.flush_pending_settings_save());
        assert_eq!(
            std::fs::read_to_string(&malformed_path).unwrap(),
            malformed_raw,
            "shell render with malformed ui-settings.json must never overwrite the file"
        );

        // Even retiring through NativeRoot or recording directly while settings_load_failed
        // must retire in memory without scheduling a disk write.
        err_store.update(&mut visual, |store, _| {
            store.settings.seen_tips.clear();
        });
        win.update(&mut visual, |root, _window, cx| {
            root.retire_first_time_tip(TipId::SplitFiles, cx);
        })
        .unwrap();
        err_store.update(&mut visual, |store, _| store.flush_pending_settings_save());
        assert!(err_store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));
        assert_eq!(
            std::fs::read_to_string(&malformed_path).unwrap(),
            malformed_raw,
            "NativeRoot tip retirement must not overwrite malformed ui-settings.json"
        );

        err_store.update(&mut visual, |store, cx| {
            store.settings.seen_tips.clear();
            assert!(store.record_tip_seen(TipId::SplitFiles, cx));
            store.flush_pending_settings_save();
        });
        assert!(err_store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")));
        assert_eq!(
            std::fs::read_to_string(&malformed_path).unwrap(),
            malformed_raw,
            "direct tip seen write must not overwrite malformed ui-settings.json"
        );
    }
}

// ---------------------------------------------------------------------------
// 6. Dismissal & pass-through: ×, Split click + native Files item, outside click, typing
// ---------------------------------------------------------------------------

#[test]
fn split_files_tip_dismissal_pass_through_typing_split_click_and_native_menu() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    // 6a. Clicking × dismisses ONLY the tip, keeps terminal focus, and does not open Split.
    {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let tab_id = seed_running_session_tab_inner(
            &store,
            &mut cx,
            "close-x",
            "codex",
            Some(&workspace),
            None,
            false,
        );
        cx.run_until_parked();
        let (window, mut visual) = open_window_on_tab(
            &mut cx,
            &store,
            temp.path().join("logs"),
            "close-x-win",
            &tab_id,
        );
        let host = attach_recording_terminal(&window, &mut visual, "close-x");
        advance_quiet_delay(&mut visual);
        wait_for_tip_visible(&mut visual, &window, "tip visible before close click");

        let close_bounds = visual.debug_bounds("FIRST_TIME_TIP_CLOSE").unwrap();
        visual.simulate_click(close_bounds.center(), Modifiers::default());
        visual.run_until_parked();

        assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
        assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_none());
        assert!(host.inputs.lock().unwrap().is_empty());
        window
            .update(&mut visual, |root, window, cx| {
                assert!(root.attached["close-x"].terminal_focus.is_focused(window));
                assert!(!root.panes.split_menus[&SplitMenuKey {
                    surface: SplitMenuSurface::Pane,
                    tab_id: tab_id.clone(),
                    pane_id: "p1".into(),
                }]
                    .read(cx)
                    .is_trigger_highlighted());
            })
            .unwrap();
    }

    // 6b. Clicking Split directly dismisses tip AND opens Split menu on the FIRST click,
    //     and choosing Files opens the peer Files pane beside the source!
    {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let tab_id = seed_running_session_tab(
            &store,
            &mut cx,
            "split-click",
            "codex",
            Some(&workspace),
            None,
        );
        cx.run_until_parked();
        let (window, mut visual) = open_window_on_tab(
            &mut cx,
            &store,
            temp.path().join("logs"),
            "split-click-win",
            &tab_id,
        );
        advance_quiet_delay(&mut visual);
        wait_for_tip_visible(&mut visual, &window, "tip visible before Split click");

        let split_bounds = window
            .read_with(&visual, |root, cx| {
                root.panes.split_menus[&SplitMenuKey {
                    surface: SplitMenuSurface::Pane,
                    tab_id: tab_id.clone(),
                    pane_id: "p1".into(),
                }]
                    .read(cx)
                    .anchor_bounds()
                    .unwrap()
            })
            .unwrap();
        visual.simulate_click(split_bounds.center(), Modifiers::default());
        visual.run_until_parked();

        assert!(
            visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
            "clicking Split must dismiss the tip"
        );
        assert!(
            visual.debug_bounds("POPOVER_MENU_PANEL").is_some(),
            "clicking Split must open the regular Split menu on the first click"
        );
        let split_menu = window
            .read_with(&visual, |root, cx| {
                let menu = root.panes.split_menus[&SplitMenuKey {
                    surface: SplitMenuSurface::Pane,
                    tab_id: tab_id.clone(),
                    pane_id: "p1".into(),
                }]
                    .clone();
                assert!(!menu.read(cx).is_trigger_highlighted());
                assert!(menu.read(cx).has_label("Files"));
                menu
            })
            .unwrap();
        assert!(visual.update(|window, cx| {
            split_menu.update(cx, |m, cx| m.activate_label("Files", window, cx))
        }));
        wait_until(&mut visual, "Split -> Files opens peer Files pane", |v| {
            window
                .read_with(v, |root, _| {
                    let leaves = root.tabs.active().unwrap().root.leaves();
                    leaves.len() == 2 && leaves.iter().any(|l| l.files_app().is_some())
                })
                .unwrap()
        });
    }

    // 6d. Outside click on terminal dismisses tip and reaches terminal; programmatic Split open
    //     dismisses tip immediately.
    {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let tab_id = seed_running_session_tab(
            &store,
            &mut cx,
            "outside-click",
            "codex",
            Some(&workspace),
            None,
        );
        cx.run_until_parked();
        let (window, mut visual) = open_window_on_tab(
            &mut cx,
            &store,
            temp.path().join("logs"),
            "outside-click-win",
            &tab_id,
        );
        advance_quiet_delay(&mut visual);
        wait_for_tip_visible(&mut visual, &window, "tip visible before outside click");

        let pane_bounds = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
        visual.simulate_click(pane_bounds.center(), Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
        window
            .update(&mut visual, |root, window, _| {
                assert!(root.attached["outside-click"]
                    .terminal_focus
                    .is_focused(window));
            })
            .unwrap();
    }

    // 6e. Programmatic Split menu open dismisses a visible tip immediately.
    {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let tab_id = seed_running_session_tab(
            &store,
            &mut cx,
            "prog-split",
            "codex",
            Some(&workspace),
            None,
        );
        cx.run_until_parked();
        let (window, mut visual) = open_window_on_tab(
            &mut cx,
            &store,
            temp.path().join("logs"),
            "prog-split-win",
            &tab_id,
        );
        advance_quiet_delay(&mut visual);
        wait_for_tip_visible(
            &mut visual,
            &window,
            "tip visible before programmatic split",
        );

        let split_menu = window
            .read_with(&visual, |root, _| {
                root.panes.split_menus[&SplitMenuKey {
                    surface: SplitMenuSurface::Pane,
                    tab_id: tab_id.clone(),
                    pane_id: "p1".into(),
                }]
                    .clone()
            })
            .unwrap();
        visual.update(|window, cx| {
            split_menu.update(cx, |m, cx| m.toggle_open(window, cx));
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none());
        assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_some());
    }

    // 6c. Typing dismisses tip AND sends the keystroke to the terminal ONCE with zero focus grab
    //     and zero PTY resize!
    {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let tab_id = seed_running_session_tab_inner(
            &store,
            &mut cx,
            "type-pass",
            "codex",
            Some(&workspace),
            None,
            false,
        );
        cx.run_until_parked();
        let (window, mut visual) = open_window_on_tab(
            &mut cx,
            &store,
            temp.path().join("logs"),
            "type-pass-win",
            &tab_id,
        );
        let host = attach_recording_terminal(&window, &mut visual, "type-pass");
        host.resizes.lock().unwrap().clear();

        advance_quiet_delay(&mut visual);
        wait_for_tip_visible(&mut visual, &window, "tip visible before typing");
        assert!(
            host.resizes.lock().unwrap().is_empty(),
            "showing tip must not send PTY resize: {:?}",
            *host.resizes.lock().unwrap()
        );

        visual.simulate_keystrokes("a");
        visual.run_until_parked();

        assert!(
            visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
            "typing must dismiss tip immediately"
        );
        assert_eq!(
            *host.inputs.lock().unwrap(),
            vec![b"a".to_vec()],
            "keystroke must reach terminal exactly once"
        );
        assert!(
            host.resizes.lock().unwrap().is_empty(),
            "dismissing tip must not send PTY resize"
        );
        window
            .update(&mut visual, |root, window, _| {
                assert!(root.attached["type-pass"].terminal_focus.is_focused(window));
            })
            .unwrap();
    }
}

// ---------------------------------------------------------------------------
// 7. Hover pause, resume, and 8-second auto-dismiss
// ---------------------------------------------------------------------------

#[test]
fn split_files_tip_hover_pauses_resumes_and_expires_after_eight_seconds() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let settings_path = test_store_settings_path(temp.path());
    let tab_id = seed_running_session_tab(
        &store,
        &mut cx,
        "hover-chat",
        "codex",
        Some(&workspace),
        None,
    );
    cx.run_until_parked();

    let (window, mut visual) = open_window_on_tab(
        &mut cx,
        &store,
        temp.path().join("logs"),
        "hover-win",
        &tab_id,
    );
    advance_quiet_delay(&mut visual);
    wait_for_tip_visible(&mut visual, &window, "tip visible for hover test");

    // 3s elapsed unhovered -> still visible.
    visual
        .executor()
        .advance_clock(Duration::from_millis(3_000));
    visual.run_until_parked();
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_some());

    // Hover the callout -> advancing 20s must NOT dismiss while hovered.
    let card = visual.debug_bounds("FIRST_TIME_TIP_CARD").unwrap();
    visual.simulate_mouse_move(card.center(), None, Modifiers::default());
    visual.run_until_parked();
    assert!(window
        .read_with(&visual, |root, _| {
            root.first_time_tips
                .visible()
                .is_some_and(|v| v.timer.is_hovered())
        })
        .unwrap());
    visual.executor().advance_clock(Duration::from_secs(20));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("FIRST_TIME_TIP_CARD").is_some(),
        "hovering callout must pause the 8s auto-dismiss timer"
    );

    // Leave hover -> remaining ~5s resumes; still visible at 4.9s, gone by 5.1s.
    visual.simulate_mouse_move(point(px(20.), px(20.)), None, Modifiers::default());
    visual.run_until_parked();
    assert!(window
        .read_with(&visual, |root, _| {
            root.first_time_tips
                .visible()
                .is_some_and(|v| !v.timer.is_hovered())
        })
        .unwrap());
    visual
        .executor()
        .advance_clock(Duration::from_millis(4_900));
    visual.run_until_parked();
    assert!(visual.debug_bounds("FIRST_TIME_TIP_CARD").is_some());

    visual.executor().advance_clock(Duration::from_millis(200));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
        "tip must hide after 8s of unhovered visible time"
    );
    wait_for_settings_on_disk(&mut visual, &settings_path, true);
}

// ---------------------------------------------------------------------------
// 8. Locales (en + zh-Hans), Dark & Runner Light themes, zoom and resize
// ---------------------------------------------------------------------------

#[test]
fn split_files_tip_locales_themes_zoom_and_resize() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    // Verify exact copy for both locales.
    crate::i18n::testing::with_locale(Locale::English, || {
        assert_eq!(
            crate::i18n::text("tip.split_files.title"),
            "Open files beside your work"
        );
        assert_eq!(crate::i18n::text("ui.split"), "Split");
        assert_eq!(crate::i18n::text("ui.files"), "Files");
    });
    crate::i18n::testing::with_locale(Locale::SimplifiedChinese, || {
        assert_eq!(
            crate::i18n::text("tip.split_files.title"),
            "在右侧打开文件窗格"
        );
        assert_eq!(crate::i18n::text("ui.split"), "拆分");
        assert_eq!(crate::i18n::text("ui.files"), "文件");
    });

    // Exercise Dark Carbon, Runner Light, zh-Hans live rendering, zoom, and window resize.
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_id = seed_running_session_tab(
        &store,
        &mut cx,
        "visual-chat",
        "codex",
        Some(&workspace),
        None,
    );
    cx.run_until_parked();

    let (window, mut visual) = open_window_on_tab(
        &mut cx,
        &store,
        temp.path().join("logs"),
        "visual-win",
        &tab_id,
    );

    crate::i18n::testing::with_locale(Locale::SimplifiedChinese, || {
        advance_quiet_delay(&mut visual);
        wait_for_tip_visible(&mut visual, &window, "zh-Hans tip appears");

        // Dark Carbon tokens.
        store.update(&mut visual, |s, cx| {
            s.update_settings(
                |settings| {
                    settings.app_theme = ThemeIntent::Dark;
                    settings.dark_app_theme = DarkTheme::Runner;
                    true
                },
                false,
                cx,
            );
        });
        visual.run_until_parked();
        assert_eq!(
            crate::theme_snapshot::recorded_fill("FIRST_TIME_TIP_CARD"),
            Some(Fill::from(theme::raised()))
        );
        assert_eq!(
            crate::theme_snapshot::recorded_border("FIRST_TIME_TIP_CARD"),
            Some(theme::border_strong())
        );
        assert_eq!(
            crate::theme_snapshot::recorded_fill("HIGHLIGHTED_ICON_BUTTON"),
            Some(Fill::from(theme::with_alpha(theme::accent(), 0.12)))
        );

        // Runner Light tokens.
        store.update(&mut visual, |s, cx| {
            s.update_settings(
                |settings| {
                    settings.app_theme = ThemeIntent::Light;
                    settings.light_app_theme = LightTheme::RunnerLight;
                    true
                },
                false,
                cx,
            );
        });
        visual.run_until_parked();
        assert_eq!(
            crate::theme_snapshot::recorded_fill("FIRST_TIME_TIP_CARD"),
            Some(Fill::from(theme::raised()))
        );
        assert_eq!(
            crate::theme_snapshot::recorded_fill("HIGHLIGHTED_ICON_BUTTON"),
            Some(Fill::from(theme::with_alpha(theme::accent(), 0.10)))
        );

        // App zoom up (1.3x) keeps tip visible, scaled, and re-anchored to Split center.
        store.update(&mut visual, |s, cx| {
            s.update_settings(
                |settings| {
                    settings.app_zoom = 1.3;
                    true
                },
                false,
                cx,
            );
        });
        visual.run_until_parked();
        let card_zoomed = visual.debug_bounds("FIRST_TIME_TIP_CARD").unwrap();
        let caret_zoomed = visual.debug_bounds("FIRST_TIME_TIP_CARET").unwrap();
        let split_zoomed = window
            .read_with(&visual, |root, cx| {
                root.panes.split_menus[&SplitMenuKey {
                    surface: SplitMenuSurface::Pane,
                    tab_id: tab_id.clone(),
                    pane_id: "p1".into(),
                }]
                    .read(cx)
                    .anchor_bounds()
                    .unwrap()
            })
            .unwrap();
        assert!(
            f32::from(card_zoomed.size.width) >= 258. * 1.3 - 1.,
            "card width must scale with zoom: {card_zoomed:?}"
        );
        assert!(
            (f32::from(caret_zoomed.center().x) - f32::from(split_zoomed.center().x)).abs() <= 2.,
            "zoomed caret must stay centered on Split: caret={caret_zoomed:?} split={split_zoomed:?}"
        );

        // Window resize keeps tip visible and re-anchored when still above split floor.
        visual.simulate_resize(size(px(1100.), px(820.)));
        visual.run_until_parked();
        let caret_resized = visual.debug_bounds("FIRST_TIME_TIP_CARET").unwrap();
        let split_resized = window
            .read_with(&visual, |root, cx| {
                root.panes.split_menus[&SplitMenuKey {
                    surface: SplitMenuSurface::Pane,
                    tab_id: tab_id.clone(),
                    pane_id: "p1".into(),
                }]
                    .read(cx)
                    .anchor_bounds()
                    .unwrap()
            })
            .unwrap();
        assert!(
            (f32::from(caret_resized.center().x) - f32::from(split_resized.center().x)).abs() <= 2.,
            "resized caret must follow Split: caret={caret_resized:?} split={split_resized:?}"
        );

        // Narrowing below zoom-aware right-split floor dismisses the visible tip cleanly.
        visual.simulate_resize(size(px(700.), px(820.)));
        visual.run_until_parked();
        assert!(
            visual.debug_bounds("FIRST_TIME_TIP_CARD").is_none(),
            "narrowing below right-split floor must dismiss visible tip"
        );
    });
}
