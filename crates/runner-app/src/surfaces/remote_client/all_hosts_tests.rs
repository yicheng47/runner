use super::tests::{add_window, enable_front_page, fixture, overview};
use super::*;
use crate::app_settings::{HostScope, PresetKind, SidebarSelection, StatusFlags};
use crate::surfaces::sidebar::{AllHostsKey, LOCAL_HOST_COLLAPSE_KEY};
use crate::theme_snapshot::{recorded_fill, ThemeGuard};
use gpui::{px, TestAppContext, VisualTestContext};
use runner_app::pane_layout::PaneLayout;
use runner_core::companion::{
    Mission, MissionState, Overview, Pane, Project, Session, SessionKind,
    SessionStatus as CompanionSessionStatus, Status, Tab,
};
use runner_core::protocol::status::{AgentStatus, Lifecycle};
use runner_core::remote::{
    Computer, ComputerRoutePolicy, DirectEndpoint, HostInfo, RemoteState, RemoteStatus, RouteKind,
};

fn empty_overview() -> Overview {
    let mut ov = overview();
    ov.projects.clear();
    ov.sessions.clear();
    ov.tabs.clear();
    ov.missions.clear();
    ov
}

fn make_computer(
    id: &str,
    name: &str,
    platform: &str,
    paired: bool,
    online: bool,
    lan: Option<&str>,
    relay: Option<&str>,
) -> Computer {
    Computer {
        id: id.into(),
        name: name.into(),
        is_self: false,
        online,
        paired,
        fingerprint: format!("fp-{id}"),
        relay_host_id: relay.map(str::to_owned),
        lan_endpoint: lan.map(|address| DirectEndpoint {
            address: address.into(),
            port: 4800,
        }),
        info: HostInfo {
            platform: platform.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn mark_turned_off(computer: &mut Computer) {
    computer.route_override = Some(ComputerRoutePolicy {
        turned_off: true,
        ..Default::default()
    });
}

fn make_remote_session(
    title: &str,
    kind: SessionKind,
    status: Status,
    cwd: Option<&str>,
) -> Session {
    let mut base = overview().sessions.into_values().next().unwrap();
    base.title = title.into();
    base.kind = kind;
    base.cwd = cwd.map(str::to_owned);
    base.status = CompanionSessionStatus {
        startup_error: None,
        codex_workspace_error: None,
        status,
        reason: None,
        unread: false,
        error_acknowledged: false,
        interrupted_since: None,
    };
    base
}

fn make_remote_tab(
    id: &str,
    name: &str,
    session_id: &str,
    project: Option<&str>,
    pinned: bool,
) -> Tab {
    Tab {
        id: id.into(),
        name: name.into(),
        project: project.map(str::to_owned),
        pinned,
        panes: Pane::Leaf {
            session: Some(session_id.into()),
        },
        shells: Vec::new(),
        has_local_files: false,
    }
}

fn make_remote_mission(
    id: &str,
    title: &str,
    session_id: &str,
    project: Option<&str>,
    linked_session_id: Option<&str>,
    pinned: bool,
) -> Mission {
    let mut base = overview().missions.into_iter().next().unwrap();
    base.id = id.into();
    base.title = title.into();
    base.state = MissionState::Running;
    base.project = project.map(str::to_owned);
    base.pinned = pinned;
    base.asks.clear();
    base.members = vec![runner_core::companion::Member {
        handle: "coder".into(),
        session: session_id.into(),
        lead: true,
    }];
    base.linked_chat = linked_session_id.map(|sid| runner_core::companion::LinkedChat {
        session_id: sid.into(),
        title: "Linked chat".into(),
        archived: false,
        reports: true,
    });
    base
}

fn refresh_and_render(visual: &mut VisualTestContext) {
    visual.run_until_parked();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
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

fn wait_for_computers(
    visual: &mut VisualTestContext,
    clients: &Entity<model::ClientState>,
    expected_ids: &[&str],
) {
    wait_until(visual, "computers refresh", |visual| {
        clients.read_with(visual, |state, _| {
            state.computers.len() == expected_ids.len()
                && expected_ids
                    .iter()
                    .all(|id| state.computers.iter().any(|c| c.id == *id))
        })
    });
}

fn bounds_of(
    visual: &mut VisualTestContext,
    selector: impl Into<String>,
) -> Option<gpui::Bounds<gpui::Pixels>> {
    visual.debug_bounds(Box::leak(selector.into().into_boxed_str()))
}

fn seed_local_workspace(
    store: &Entity<AppStore>,
    cx: &mut TestAppContext,
) -> (String, String, String, String, String) {
    let core = store.read_with(cx, |store, _| store.test_core.clone());
    let conn = core.db.get().unwrap();
    conn.execute_batch(
        "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
         VALUES ('role-ah', 'coder', 'Coder', 'codex', 'codex', '2026-12-20T00:00:00Z', '2026-12-20T00:00:00Z');
         INSERT INTO crews (id, name, created_at, updated_at)
         VALUES ('crew-ah', 'AllHosts Crew', '2026-12-20T00:00:00Z', '2026-12-20T00:00:00Z');
         INSERT INTO slots (id, crew_id, role_id, slot_handle, position, lead, added_at)
         VALUES ('slot-ah', 'crew-ah', 'role-ah', 'coder', 0, 1, '2026-12-20T00:00:00Z');
         INSERT INTO sessions (id, status, agent_runtime, agent_command, title, started_at)
         VALUES ('loc-run', 'running', 'codex', 'codex', 'Local Running Chat', '2026-12-20T01:00:00Z'),
                ('loc-stopped-idle', 'stopped', 'codex', 'codex', 'Local Stopped Idle', '2026-12-20T01:05:00Z'),
                ('loc-stopped-err', 'crashed', 'codex', 'codex', 'Local Error Chat', '2026-12-20T01:10:00Z'),
                ('loc-stopped-pin', 'stopped', 'codex', 'codex', 'Local Pinned Stopped', '2026-12-20T01:15:00Z');
         INSERT INTO missions (id, crew_id, title, status, started_at, linked_session_id)
         VALUES ('loc-m-linked', 'crew-ah', 'Local Linked Mission', 'running', '2026-12-20T01:02:00Z', 'loc-run');
         INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command, started_at)
         VALUES ('loc-m-member', 'role-ah', 'loc-m-linked', 'slot-ah', 'running', 'codex', 'codex', '2026-12-20T01:02:00Z');",
    )
    .unwrap();

    let tab_run = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Local Running Chat",
        0,
        &PaneLayout::single(Some("loc-run"), &["loc-run".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let tab_idle = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Local Stopped Idle",
        1,
        &PaneLayout::single(Some("loc-stopped-idle"), &["loc-stopped-idle".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let tab_err = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Local Error Chat",
        2,
        &PaneLayout::single(Some("loc-stopped-err"), &["loc-stopped-err".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let tab_pin = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Local Pinned Stopped",
        3,
        &PaneLayout::single(Some("loc-stopped-pin"), &["loc-stopped-pin".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    runner_daemon::repo::node::set_pinned(&conn, &tab_pin.id, true).unwrap();
    let mission_node =
        runner_daemon::repo::node::ensure_mission_node(&conn, "loc-m-linked", None).unwrap();
    drop(conn);

    store.update(cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        let ready = store.read_with(cx, |store, _| {
            store.nodes.iter().any(|n| n.id == tab_run.id)
                && store.nodes.iter().any(|n| n.id == mission_node.id)
                && store.sessions.iter().any(|s| s.session_id == "loc-run")
                && store
                    .missions
                    .iter()
                    .any(|m| m.mission.id == "loc-m-linked")
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for seeded store refresh"
        );
        std::thread::yield_now();
    }
    store.update(cx, |store, cx| {
        store.session_statuses.insert(
            "loc-run".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "loc-stopped-idle".into(),
            AgentStatus {
                lifecycle: Lifecycle::Stopped,
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "loc-stopped-err".into(),
            AgentStatus {
                lifecycle: Lifecycle::Error,
                error_since: Some(1_700_000_000),
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "loc-stopped-pin".into(),
            AgentStatus {
                lifecycle: Lifecycle::Stopped,
                ..Default::default()
            },
        );
        for m in &mut store.missions {
            if m.mission.id == "loc-m-linked" {
                m.any_session_live = true;
            }
        }
        cx.notify();
    });
    cx.run_until_parked();
    (
        tab_run.id,
        tab_idle.id,
        tab_err.id,
        tab_pin.id,
        mission_node.id,
    )
}

#[test]
fn all_hosts_zero_paired_gating_auto_appear_and_forget_fallback() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    // 0 paired desktop computers: only self, an unpaired desktop, and a paired iOS phone.
    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let unpaired = make_computer(
        "unpaired-pc",
        "Unpaired PC",
        "windows",
        false,
        true,
        Some("192.168.1.50:4800"),
        None,
    );
    let phone = make_computer(
        "iphone-1",
        "Jason's iPhone",
        "ios",
        true,
        true,
        None,
        Some("phone-relay"),
    );
    fake.set_computers(vec![self_comp.clone(), unpaired.clone(), phone.clone()]);
    clients.update(&mut cx, |c, cx| c.refresh(cx));
    cx.run_until_parked();

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-gating");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "unpaired-pc", "iphone-1"]);
    refresh_and_render(&mut visual);

    // 1. Switcher menu omits All Hosts, and ⌘. cycles Projects <-> Active only.
    let switcher_btn = visual
        .debug_bounds("SIDEBAR_VIEW_SWITCHER")
        .expect("switcher trigger");
    visual.simulate_click(switcher_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:projects")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:active")
        .is_some());
    assert!(
        visual
            .debug_bounds("SIDEBAR_SWITCHER_VIEW:all-hosts")
            .is_none(),
        "All Hosts must stay hidden when 0 paired non-phone computers exist"
    );
    visual.simulate_click(switcher_btn.center(), Default::default());
    refresh_and_render(&mut visual);

    window
        .update(&mut visual, |root, window, cx| {
            root.cycle_sidebar_view(window, cx);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Active)
            );
            root.cycle_sidebar_view(window, cx);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Projects)
            );
        })
        .unwrap();

    // 2. Pair Win PC -> All Hosts automatically appears in switcher and ⌘. cycle.
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        Some("relay-win"),
    );
    fake.set_computers(vec![self_comp.clone(), win_pc.clone(), phone.clone()]);
    clients.update(&mut visual, |c, cx| c.refresh(cx));
    wait_for_computers(&mut visual, &clients, &["self", "win-pc", "iphone-1"]);
    refresh_and_render(&mut visual);

    let switcher_btn = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(
        visual
            .debug_bounds("SIDEBAR_SWITCHER_VIEW:all-hosts")
            .is_some(),
        "All Hosts must appear automatically once a desktop computer pairs"
    );
    visual.simulate_click(switcher_btn.center(), Default::default());
    refresh_and_render(&mut visual);

    window
        .update(&mut visual, |root, window, cx| {
            // Projects -> Active -> AllHosts
            root.cycle_sidebar_view(window, cx);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Active)
            );
            root.cycle_sidebar_view(window, cx);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
            assert!(root.all_hosts_mode);
        })
        .unwrap();

    // 2b. Sign-out keeps a paired relay-only computer available (no false last-computer
    //     fallback persisted) while releasing its undialable Follow handle.
    let relay_pc = make_computer(
        "relay-pc",
        "Relay PC",
        "linux",
        true,
        true,
        None,
        Some("relay-only-host"),
    );
    fake.set_computers(vec![self_comp.clone(), phone.clone(), relay_pc.clone()]);
    clients.update(&mut visual, |c, cx| c.refresh(cx));
    wait_for_computers(&mut visual, &clients, &["self", "iphone-1", "relay-pc"]);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_mode);
            assert!(root.all_hosts_follows.contains_key("relay-pc"));
        })
        .unwrap();

    fake.clear_follows();
    store.update(&mut visual, |store, cx| {
        store.apply_remote_status(
            RemoteStatus {
                state: RemoteState::Off,
                ..Default::default()
            },
            true,
        );
        cx.notify();
    });
    fake.emit(
        "remote/status",
        serde_json::to_value(RemoteStatus {
            state: RemoteState::Off,
            ..Default::default()
        })
        .unwrap(),
    );
    wait_until(&mut visual, "relay-pc unfollow on sign-out", |visual| {
        window
            .read_with(visual, |root, _| root.all_hosts_follows.is_empty())
            .unwrap()
    });
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(
                root.has_paired_computers(cx),
                "paired relay-only computer must keep All Hosts available after sign-out"
            );
            assert!(
                root.all_hosts_mode,
                "sign-out must not persist a false last-computer fallback out of All Hosts"
            );
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
            assert!(
                root.all_hosts_follows.is_empty(),
                "signed-out relay-only computer must not dial a Follow"
            );
        })
        .unwrap();

    // 2c. When only All Hosts is enabled (both Projects and Active disabled), picking
    //     This Mac from the Computers picker still lands on a valid enabled single-host view.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .set_enabled_for(PresetKind::Projects, false, true);
                settings
                    .sidebar
                    .set_enabled_for(PresetKind::Active, false, true);
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(self_comp.clone(), false, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert!(root.all_hosts_follows.is_empty());
            let selection = root.front_page_sidebar().read(cx).sidebar_selection(cx);
            assert!(
                matches!(
                    selection,
                    SidebarSelection::View(PresetKind::Projects | PresetKind::Active)
                ),
                "picking This Mac when only All Hosts was enabled must re-enable and select a single-host view, got {selection:?}"
            );
            if let SidebarSelection::View(preset) = selection {
                assert!(root.settings(cx).sidebar.is_preset_enabled_for(preset, false));
            }
        })
        .unwrap();
    // Re-select Active then AllHosts before verifying forget fallback.
    window
        .update(&mut visual, |root, window, cx| {
            root.update_app_settings(cx, false, |settings| {
                settings
                    .sidebar
                    .set_enabled_for(PresetKind::Active, true, true)
            });
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // 3. Forgetting the last paired computer falls back cleanly to last_single_host_view (Active).
    fake.set_computers(vec![self_comp, phone]);
    clients.update(&mut visual, |c, cx| c.refresh(cx));
    wait_for_computers(&mut visual, &clients, &["self", "iphone-1"]);
    refresh_and_render(&mut visual);

    window
        .update(&mut visual, |root, _, cx| {
            assert!(!root.all_hosts_mode);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Active)
            );
            assert!(root.all_hosts_follows.is_empty());
        })
        .unwrap();
}

#[test]
fn all_hosts_projection_ordering_states_omissions_links_pins_and_shortcuts() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);
    *fake.computers.lock().unwrap() = Vec::new();
    store.update(&mut cx, |store, _| {
        store.remote_status = Some(RemoteStatus {
            state: RemoteState::Connected {
                since: chrono::Utc::now(),
            },
            ..Default::default()
        });
    });

    let (loc_run, loc_idle, loc_err, loc_pin, loc_m_node) = seed_local_workspace(&store, &mut cx);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        Some("relay-win"),
    );
    let mac_studio = make_computer(
        "mac-studio",
        "公司电脑 · Studio",
        "macos",
        true,
        true,
        None,
        Some("relay-studio"),
    );
    let linux_offline = make_computer(
        "linux-dev",
        "Linux Dev",
        "linux",
        true,
        false,
        Some("10.0.0.5:4800"),
        None,
    );
    let connecting_box = make_computer(
        "build-box",
        "Build Box",
        "linux",
        true,
        true,
        Some("10.0.0.6:4800"),
        None,
    );
    let reconnecting_box = make_computer(
        "office-mac",
        "Office Mac",
        "macos",
        true,
        true,
        None,
        Some("relay-office"),
    );
    let revoked_box = make_computer(
        "old-laptop",
        "Old Laptop",
        "macos",
        false,
        true,
        None,
        Some("relay-old"),
    );
    let mut turned_off = make_computer(
        "turned-off-pc",
        "Turned Off PC",
        "windows",
        true,
        true,
        Some("192.168.1.99:4800"),
        None,
    );
    mark_turned_off(&mut turned_off);
    let phone = make_computer(
        "phone-ios",
        "Jason's iPhone",
        "ios",
        true,
        true,
        None,
        Some("relay-phone"),
    );

    fake.set_computers(vec![
        self_comp,
        win_pc.clone(),
        mac_studio.clone(),
        linux_offline.clone(),
        connecting_box.clone(),
        reconnecting_box.clone(),
        revoked_box.clone(),
        turned_off.clone(),
        phone.clone(),
    ]);

    // Build Win PC overview: pinned running chat + linked mission + NeedsYou chat + running shell.
    let mut win_ov = empty_overview();
    win_ov.projects.push(Project {
        id: "wp".into(),
        name: "runner".into(),
    });
    win_ov.sessions.insert(
        "ws-run".into(),
        make_remote_session(
            "ConPTY resize fix",
            SessionKind::Chat,
            Status::Working,
            Some("C:\\repos\\runner"),
        ),
    );
    win_ov.sessions.insert(
        "ws-m-member".into(),
        make_remote_session(
            "Mission worker",
            SessionKind::Chat,
            Status::Working,
            Some("C:\\repos\\runner"),
        ),
    );
    win_ov.sessions.insert(
        "ws-needs".into(),
        make_remote_session(
            "Approval needed",
            SessionKind::Chat,
            Status::NeedsYou,
            Some("C:\\repos\\runner"),
        ),
    );
    win_ov.sessions.insert(
        "ws-shell".into(),
        make_remote_session(
            "pwsh",
            SessionKind::Shell,
            Status::Idle,
            Some("C:\\repos\\runner"),
        ),
    );
    win_ov.tabs.push(make_remote_tab(
        "wtab-run",
        "ConPTY resize fix",
        "ws-run",
        Some("wp"),
        true,
    ));
    win_ov.tabs.push(make_remote_tab(
        "wtab-needs",
        "Approval needed",
        "ws-needs",
        Some("wp"),
        false,
    ));
    win_ov.tabs.push(make_remote_tab(
        "wtab-shell",
        "pwsh",
        "ws-shell",
        None,
        false,
    ));
    win_ov.missions.push(make_remote_mission(
        "wm-linked",
        "Win Linked Mission",
        "ws-m-member",
        Some("wp"),
        Some("ws-run"),
        false,
    ));

    // Build Mac Studio overview: 1 stopped idle session -> 0 matching rows under default filter.
    let mut studio_ov = empty_overview();
    studio_ov.sessions.insert(
        "ms-idle".into(),
        make_remote_session("Old build", SessionKind::Chat, Status::Stopped, None),
    );
    studio_ov.tabs.push(make_remote_tab(
        "mstab-idle",
        "Old build",
        "ms-idle",
        None,
        false,
    ));

    fake.set_per_computer_overview("win-pc", win_ov.clone());
    fake.set_per_computer_overview("mac-studio", studio_ov.clone());
    fake.set_computer_offline("linux-dev");
    fake.set_computer_offline("build-box");
    fake.set_computer_offline("office-mac");
    fake.set_computer_offline("old-laptop");

    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-proj");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(
        &mut visual,
        &clients,
        &[
            "self",
            "win-pc",
            "mac-studio",
            "linux-dev",
            "build-box",
            "office-mac",
            "old-laptop",
            "turned-off-pc",
            "phone-ios",
        ],
    );

    // Seed exact connection states & latency quality for each host after directory refresh lands.
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        c.connections
            .insert("mac-studio".into(), Connection::Connected);
        c.overviews.insert("mac-studio".into(), studio_ov);
        c.connections
            .insert("linux-dev".into(), Connection::Offline);
        c.connections
            .insert("build-box".into(), Connection::Opening);
        c.connections
            .insert("office-mac".into(), Connection::Reconnecting);
        c.connections
            .insert("old-laptop".into(), Connection::Revoked);
        c.connections
            .insert("turned-off-pc".into(), Connection::TurnedOff);
        cx.notify();
    });
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer":"mac-studio", "route":"relay", "ms":260}),
    );

    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "mac-studio slow link quality", |v| {
        clients.read_with(v, |c, _| c.link_quality("mac-studio") == LinkQuality::Slow)
    });
    refresh_and_render(&mut visual);

    // 1. Check host ordering, counts (linked missions excluded), link quality dot, unavailable rows, and omissions.
    let local_hdr = bounds_of(
        &mut visual,
        format!("ALL_HOSTS_HEADER:{LOCAL_HOST_COLLAPSE_KEY}"),
    )
    .expect("This computer header");
    let win_hdr = visual
        .debug_bounds("ALL_HOSTS_HEADER:win-pc")
        .expect("Win PC header");
    let studio_hdr = visual
        .debug_bounds("ALL_HOSTS_HEADER:mac-studio")
        .expect("Mac Studio 0-match online header");
    let divider = visual
        .debug_bounds("ALL_HOSTS_UNAVAILABLE_DIVIDER")
        .expect("unavailable divider");
    assert!(
        local_hdr.top() < win_hdr.top(),
        "This Mac must appear first"
    );
    assert!(
        win_hdr.top() < studio_hdr.top(),
        "online hosts ordered before 0-match / divider"
    );
    assert!(
        studio_hdr.top() < divider.top(),
        "unavailable hosts below divider"
    );

    // Local has 2 matching heads: loc-run (linked mission excluded from count) + loc-err (error guardrail).
    // loc-idle and loc-pin (stopped, pinned_section=false) are hidden under default Running+Attention.
    assert!(
        bounds_of(
            &mut visual,
            format!("ALL_HOSTS_COUNT:{LOCAL_HOST_COLLAPSE_KEY}:2")
        )
        .is_some(),
        "local count must be 2 (linked mission excluded, stopped idle/pin hidden)"
    );
    assert!(bounds_of(&mut visual, format!("ALL_HOSTS_TITLE:local:{loc_run}")).is_some());
    assert!(bounds_of(&mut visual, format!("ALL_HOSTS_TITLE:local:{loc_m_node}")).is_some());
    assert!(bounds_of(&mut visual, format!("ALL_HOSTS_TITLE:local:{loc_err}")).is_some());
    assert!(bounds_of(&mut visual, format!("ALL_HOSTS_TITLE:local:{loc_idle}")).is_none());
    assert!(bounds_of(&mut visual, format!("ALL_HOSTS_TITLE:local:{loc_pin}")).is_none());

    // Win PC has 3 matching heads: wtab-run (linked wm-linked excluded from count), wtab-needs, wtab-shell.
    assert!(visual.debug_bounds("ALL_HOSTS_COUNT:win-pc:3").is_some());
    assert!(visual
        .debug_bounds("ALL_HOSTS_TITLE:remote:win-pc:wtab-run")
        .is_some());
    assert!(visual
        .debug_bounds("ALL_HOSTS_TITLE:remote:win-pc:wm-linked")
        .is_some());
    assert!(visual
        .debug_bounds("ALL_HOSTS_TITLE:remote:win-pc:wtab-needs")
        .is_some());
    assert!(visual
        .debug_bounds("ALL_HOSTS_TITLE:remote:win-pc:wtab-shell")
        .is_some());

    // Mac Studio (0-match online) stays visible with count 0, inline slow dot, and no per-host +.
    let studio_name = visual
        .debug_bounds("ALL_HOSTS_NAME:mac-studio")
        .expect("Mac Studio name");
    let studio_dot = visual
        .debug_bounds("ALL_HOSTS_DOT:mac-studio:Slow")
        .expect("Mac Studio inline slow dot");
    let studio_count = visual
        .debug_bounds("ALL_HOSTS_COUNT:mac-studio:0")
        .expect("Mac Studio count 0");
    let studio_chevron = visual
        .debug_bounds("ALL_HOSTS_CHEVRON:mac-studio")
        .expect("Mac Studio chevron");
    assert!(
        studio_name.right() <= studio_dot.left() + px(0.5),
        "online host dot must sit inline right after host name: name={studio_name:?}, dot={studio_dot:?}"
    );
    assert!(
        studio_dot.right() <= studio_count.left() + px(0.5),
        "online host count must follow inline dot: dot={studio_dot:?}, count={studio_count:?}"
    );
    assert!(studio_count.right() <= studio_chevron.left() + px(0.5));
    assert!(visual.debug_bounds("ALL_HOSTS_ADD:mac-studio").is_none());
    assert!(visual.debug_bounds("ALL_HOSTS_ADD:win-pc").is_none());
    assert!(bounds_of(
        &mut visual,
        format!("ALL_HOSTS_ADD:{LOCAL_HOST_COLLAPSE_KEY}")
    )
    .is_none());

    // Unavailable states rendered at bottom with NO + button; Offline has dimmed inline dot.
    assert!(visual
        .debug_bounds("ALL_HOSTS_UNAVAILABLE:build-box:Connecting")
        .is_some());
    assert!(visual
        .debug_bounds("ALL_HOSTS_UNAVAILABLE:office-mac:Reconnecting")
        .is_some());
    assert!(visual
        .debug_bounds("ALL_HOSTS_UNAVAILABLE:linux-dev:Offline")
        .is_some());
    let linux_name = visual
        .debug_bounds("ALL_HOSTS_NAME:linux-dev")
        .expect("Offline host name");
    let linux_dot = visual
        .debug_bounds("ALL_HOSTS_DOT:linux-dev:Offline")
        .expect("Offline host dimmed inline dot");
    let linux_chevron = visual
        .debug_bounds("ALL_HOSTS_CHEVRON:linux-dev")
        .expect("Offline host chevron");
    assert!(
        linux_name.right() <= linux_dot.left() + px(0.5),
        "Offline dimmed dot must sit inline beside host name: name={linux_name:?}, dot={linux_dot:?}"
    );
    assert!(linux_dot.right() <= linux_chevron.left() + px(0.5));
    assert!(visual
        .debug_bounds("ALL_HOSTS_DOT:build-box:Offline")
        .is_none());
    assert!(visual
        .debug_bounds("ALL_HOSTS_UNAVAILABLE:old-laptop:PairAgain")
        .is_some());
    assert!(visual.debug_bounds("ALL_HOSTS_ADD:linux-dev").is_none());
    assert!(visual.debug_bounds("ALL_HOSTS_ADD:build-box").is_none());
    assert!(visual.debug_bounds("ALL_HOSTS_ADD:old-laptop").is_none());

    // TurnedOff computer and Phone omitted completely.
    assert!(visual
        .debug_bounds("ALL_HOSTS_HEADER:turned-off-pc")
        .is_none());
    assert!(visual
        .debug_bounds("ALL_HOSTS_UNAVAILABLE:turned-off-pc:Offline")
        .is_none());
    assert!(visual.debug_bounds("ALL_HOSTS_HEADER:phone-ios").is_none());

    // 2. Verify cross-host ⌘1–⌘9 shortcut numbering matches visible rendered order top-to-bottom.
    window
        .read_with(&visual, |root, cx| {
            let indices = root.sidebar.read(cx).test_tab_index_by_node();
            assert_eq!(indices.get(&format!("local:{loc_run}")), Some(&1));
            assert_eq!(indices.get(&format!("local:{loc_m_node}")), Some(&2));
            assert_eq!(indices.get(&format!("local:{loc_err}")), Some(&3));
            assert_eq!(indices.get("remote:win-pc:wtab-run"), Some(&4));
            assert_eq!(indices.get("remote:win-pc:wm-linked"), Some(&5));
            assert_eq!(indices.get("remote:win-pc:wtab-needs"), Some(&6));
            assert_eq!(indices.get("remote:win-pc:wtab-shell"), Some(&7));
        })
        .unwrap();

    // 3. Collapsing Win PC hides its rows, surfaces NeedsYou urgent rollup, and renumbers shortcuts.
    let win_toggle = visual.debug_bounds("ALL_HOSTS_TOGGLE:win-pc").unwrap();
    visual.simulate_click(win_toggle.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(visual
        .debug_bounds("ALL_HOSTS_TITLE:remote:win-pc:wtab-run")
        .is_none());
    assert!(
        visual
            .debug_bounds("ALL_HOSTS_URGENT:win-pc:NeedsYou")
            .is_some(),
        "collapsed online host must surface NeedsYou rollup icon"
    );
    window
        .read_with(&visual, |root, cx| {
            let indices = root.sidebar.read(cx).test_tab_index_by_node();
            assert!(!indices.contains_key("remote:win-pc:wtab-run"));
            assert_eq!(indices.len(), 3);
        })
        .unwrap();
    // Expand Win PC back.
    let win_toggle = visual.debug_bounds("ALL_HOSTS_TOGGLE:win-pc").unwrap();
    visual.simulate_click(win_toggle.center(), Default::default());
    refresh_and_render(&mut visual);

    // 4. Enabling Pinned section lifts local stopped pin + remote pinned chat (with linked mission)
    //    into PINNED, shows remote host tag only on remote rows, dims stopped pin, and decrements Win PC count with zero duplication.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .pinned_section = true;
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("ALL_HOSTS_PINNED_SECTION").is_some());
    assert!(
        bounds_of(&mut visual, format!("ALL_HOSTS_TITLE:local:{loc_pin}")).is_some(),
        "stopped pinned local row must appear in PINNED"
    );
    assert!(
        bounds_of(&mut visual, format!("ALL_HOSTS_PINNED_TAG:local:{loc_pin}")).is_none(),
        "local pinned row omits host tag"
    );
    assert!(
        visual
            .debug_bounds("ALL_HOSTS_PINNED_TAG:remote:win-pc:wtab-run")
            .is_some(),
        "remote pinned row shows host tag"
    );
    // Win PC count drops from 3 to 2 (wtab-run moved to PINNED, zero duplication).
    assert!(visual.debug_bounds("ALL_HOSTS_COUNT:win-pc:2").is_some());
    window
        .read_with(&visual, |root, cx| {
            let proj = root
                .sidebar
                .read(cx)
                .resolved_all_hosts_projection_for_tabs(
                    &root.tabs,
                    &root.settings(cx).sidebar.view(PresetKind::AllHosts),
                    cx,
                );
            let win_section = proj
                .online_hosts
                .iter()
                .find(|h| h.key == AllHostsKey::Remote("win-pc".into()))
                .unwrap();
            assert!(
                !win_section
                    .items
                    .iter()
                    .any(|item| item.head.row_key == "remote:win-pc:wtab-run"),
                "pinned remote row must not duplicate inside its host section"
            );
        })
        .unwrap();

    // 5. All-online-idle hint renders when all online hosts have 0 matching rows (while viewing a chat, not the New tab launcher).
    window
        .update(&mut visual, |root, window, cx| {
            root.open_local_tab_from_all_hosts(&loc_run, "loc-run", window, cx);
        })
        .unwrap();
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                let v = settings.sidebar.view_mut(PresetKind::AllHosts).unwrap();
                v.pinned_section = false;
                v.statuses = StatusFlags {
                    running: false,
                    attention: false,
                    stopped: false,
                };
                true
            },
            false,
            cx,
        );
        // Clear local error so guardrail doesn't keep loc-err visible.
        store.session_statuses.insert(
            "loc-stopped-err".into(),
            AgentStatus {
                lifecycle: Lifecycle::Stopped,
                ..Default::default()
            },
        );
        for s in &mut store.sessions {
            if s.session_id == "loc-stopped-err" {
                s.status = SessionStatus::Stopped;
            }
        }
        cx.notify();
    });
    clients.update(&mut visual, |c, cx| {
        // Clear Win PC's NeedsYou so Win PC also has 0 rows.
        if let Some(ov) = c.overviews.get_mut("win-pc") {
            ov.sessions.clear();
            ov.tabs.clear();
            ov.missions.clear();
        }
        cx.notify();
    });
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("ALL_HOSTS_ALL_IDLE").is_some(),
        "quiet centered idle hint must render when all online hosts have 0 rows"
    );
    for width in [
        crate::app_settings::SIDEBAR_DEFAULT,
        crate::app_settings::SIDEBAR_MIN,
    ] {
        window
            .update(&mut visual, |root, _, cx| {
                root.update_app_settings(cx, false, |settings| {
                    settings.sidebar_width = width;
                    true
                });
            })
            .unwrap();
        refresh_and_render(&mut visual);
        let list_bounds = visual
            .debug_bounds("ALL_HOSTS_LIST")
            .expect("All Hosts list bounds");
        let idle_text = visual
            .debug_bounds("ALL_HOSTS_ALL_IDLE_TEXT")
            .expect("All Hosts all-idle text bounds");
        assert!(
            idle_text.left() >= list_bounds.left() + px(16.)
                && idle_text.right() <= list_bounds.right() - px(16.),
            "all-idle hint must stay inset inside {width}px sidebar without clipping: idle={idle_text:?}, list={list_bounds:?}"
        );
        assert!(
            idle_text.size.height > px(24.),
            "all-idle hint must wrap onto multiple lines at {width}px instead of clipping on one line: idle={idle_text:?}"
        );
    }
    assert!(visual.debug_bounds("ALL_HOSTS_COUNT:win-pc:0").is_some());
    assert!(visual
        .debug_bounds("ALL_HOSTS_COUNT:mac-studio:0")
        .is_some());
}

#[test]
fn all_hosts_cross_host_activation_pane_header_control_bar_footer_and_launcher() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let (loc_run, _, _, _, _) = seed_local_workspace(&store, &mut cx);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        Some("relay-win"),
    );
    fake.set_computers(vec![self_comp, win_pc.clone()]);

    let mut win_ov = empty_overview();
    win_ov.projects.push(Project {
        id: "wp".into(),
        name: "runner".into(),
    });
    win_ov.sessions.insert(
        "ws-1".into(),
        make_remote_session(
            "ConPTY resize fix",
            SessionKind::Chat,
            Status::Working,
            Some("C:\\repos\\runner"),
        ),
    );
    win_ov.sessions.insert(
        "ws-m".into(),
        make_remote_session(
            "Worker",
            SessionKind::Chat,
            Status::Working,
            Some("C:\\repos\\runner"),
        ),
    );
    win_ov.tabs.push(make_remote_tab(
        "wtab-1",
        "ConPTY resize fix",
        "ws-1",
        Some("wp"),
        false,
    ));
    win_ov.missions.push(make_remote_mission(
        "wm-1",
        "Win Release",
        "ws-m",
        Some("wp"),
        None,
        false,
    ));
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-activation");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        cx.notify();
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let local_host_btn_fill = recorded_fill("SIDEBAR_HOST_BUTTON");
    assert_eq!(visual.window_title().as_deref(), Some("Runner"));

    // 1. Click remote row -> opens remote workspace with `{host} · {title}` header, passive ControlBar,
    //    tinted host button in footer, while keeping left sidebar on All Hosts.
    let remote_row = visual
        .debug_bounds("ALL_HOSTS_TITLE:remote:win-pc:wtab-1")
        .expect("Win PC tab row");
    visual.simulate_click(remote_row.center(), Default::default());
    refresh_and_render(&mut visual);
    assert_eq!(visual.window_title().as_deref(), Some("Win PC — Runner"));

    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode, "sidebar must stay on All Hosts");
            assert_eq!(root.remote_client.computer_id(), Some("win-pc"));
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();
    assert!(
        visual
            .debug_bounds("PANE_TITLE:Win PC · ConPTY resize fix")
            .is_some(),
        "remote pane header in All Hosts must prefix host name"
    );
    wait_until(&mut visual, "passive remote ControlBar", |v| {
        v.update(|window, _| window.refresh());
        v.debug_bounds("CONTROL_BAR").is_some()
    });
    let remote_host_btn_fill = recorded_fill("SIDEBAR_HOST_BUTTON");
    assert_eq!(
        remote_host_btn_fill, local_host_btn_fill,
        "footer host button stays calm and untinted in All Hosts even when viewing a remote pane"
    );

    // 2. Click remote mission row -> opens remote mission while staying on All Hosts.
    let remote_mission = visual
        .debug_bounds("ALL_HOSTS_TITLE:remote:win-pc:wm-1")
        .expect("Win PC mission row");
    visual.simulate_click(remote_mission.center(), Default::default());
    refresh_and_render(&mut visual);
    assert_eq!(visual.window_title().as_deref(), Some("Win PC — Runner"));
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_mode);
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Mission(id)) if id == "wm-1"
            ));
        })
        .unwrap();

    // 3. Top + / ⌘N targets active pane's host (win-pc), inserting dashed New tab under win-pc.
    window
        .update(&mut visual, |root, window, cx| {
            root.open_new_tab_modal(&crate::NewTab, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("SIDEBAR_LAUNCHER_TAB").is_some());
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(
                root.front_page_client(cx).target.computer_id(),
                Some("win-pc")
            );
        })
        .unwrap();

    // 4. Click local This Mac row -> workspace & footer return to local while staying on All Hosts.
    let local_row = bounds_of(&mut visual, format!("ALL_HOSTS_TITLE:local:{loc_run}"))
        .expect("local running row");
    visual.simulate_click(local_row.center(), Default::default());
    refresh_and_render(&mut visual);
    assert_eq!(visual.window_title().as_deref(), Some("Runner"));
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode, "sidebar must stay on All Hosts");
            assert!(root.remote_client.is_local());
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();
    assert_eq!(
        recorded_fill("SIDEBAR_HOST_BUTTON"),
        local_host_btn_fill,
        "footer host button returns untinted on This Mac"
    );

    // 5. Right-clicking Win PC header -> "New tab on Win PC" opens dashed New tab row directly
    //    under Win PC (no per-host hover + button exists on host headers).
    assert!(visual.debug_bounds("ALL_HOSTS_ADD:win-pc").is_none());
    let win_hdr = visual.debug_bounds("ALL_HOSTS_HEADER:win-pc").unwrap();
    let header_items = right_click_menu_items(&mut visual, window, win_hdr);
    select_open_menu_item(&mut visual, &header_items, "New tab on Win PC");
    let launcher_bounds = visual
        .debug_bounds("SIDEBAR_LAUNCHER_TAB")
        .expect("dashed New tab row under Win PC");
    let win_hdr = visual.debug_bounds("ALL_HOSTS_HEADER:win-pc").unwrap();
    assert!(
        launcher_bounds.top() >= win_hdr.bottom() - px(1.),
        "dashed New tab must appear directly under Win PC header"
    );
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_CHIP").is_some(),
        "All Hosts new-tab launcher must display the D1 Host chip"
    );
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert_eq!(
                root.front_page_client(cx).target.computer_id(),
                Some("win-pc")
            );
        })
        .unwrap();

    // 6. Team view (Crews) -> ⌘. returns to All Hosts.
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Crews, window, cx);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::Crews
            );
            root.cycle_sidebar_view(window, cx);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
            assert!(root.all_hosts_mode);
        })
        .unwrap();

    // 7. Host header right-click menu: Routes & settings… and Hide from All Hosts.
    let win_hdr = visual.debug_bounds("ALL_HOSTS_HEADER:win-pc").unwrap();
    visual.simulate_mouse_down(
        win_hdr.center(),
        gpui::MouseButton::Right,
        Default::default(),
    );
    visual.simulate_mouse_up(
        win_hdr.center(),
        gpui::MouseButton::Right,
        Default::default(),
    );
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            let items = root
                .sidebar
                .read(cx)
                .test_context_menu_items(cx)
                .expect("right-clicking a paired host header must open the host context menu");
            assert_eq!(
                items.len(),
                5,
                "online paired host menu must offer New tab, Switch window, Open in new window, Routes & settings, and Hide from All Hosts"
            );
        })
        .unwrap();
    // Dismiss context menu, then exercise Routes & settings… and Hide from All Hosts.
    window
        .update(&mut visual, |root, window, cx| {
            root.open_computer_route_settings("win-pc", None, window, cx);
            assert_eq!(root.route, crate::surfaces::AppRoute::Settings);
            assert_eq!(
                root.settings_page.pane,
                crate::surfaces::settings::page::SettingsPane::Remote
            );
            root.leave_settings(window, cx);
            assert!(root.all_hosts_mode);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // 8. Choosing a computer via the footer Computers picker switches to single-host mode.
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(win_pc.clone(), false, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(
                !root.all_hosts_mode,
                "choosing a host from Computers picker exits All Hosts to single-host mode"
            );
            assert_eq!(root.remote_client.computer_id(), Some("win-pc"));
        })
        .unwrap();
    assert_ne!(
        recorded_fill("SIDEBAR_HOST_BUTTON"),
        local_host_btn_fill,
        "footer host button tints once entering single-host remote connect"
    );
}

#[test]
fn all_hosts_follow_lifecycle_skips_turned_off_and_releases_on_leave_and_close() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    // mac-studio is LAN-paired and currently offline in the directory, so ClientState's
    // background attention-follow does NOT hold a refcount on it; All Hosts alone drives
    // remote_follow(true) and remote_follow(false) RPCs for mac-studio.
    let mac_studio = make_computer(
        "mac-studio",
        "Mac Studio",
        "macos",
        true,
        false,
        Some("192.168.1.21:4800"),
        None,
    );
    // Signed-in paired relay-only computer that is currently offline in the directory
    // must still hold an in-scope Follow handle while All Hosts is active.
    let relay_offline = make_computer(
        "relay-offline",
        "Relay Offline",
        "linux",
        true,
        false,
        None,
        Some("relay-off-host"),
    );
    let mut turned_off = make_computer(
        "turned-off-pc",
        "Turned Off PC",
        "windows",
        true,
        true,
        Some("192.168.1.22:4800"),
        None,
    );
    mark_turned_off(&mut turned_off);
    let phone = make_computer(
        "phone-ios",
        "iPhone",
        "ios",
        true,
        false,
        None,
        Some("relay-phone"),
    );
    fake.set_computers(vec![
        self_comp,
        win_pc.clone(),
        mac_studio.clone(),
        relay_offline.clone(),
        turned_off,
        phone,
    ]);
    clients.update(&mut cx, |c, cx| c.refresh(cx));
    cx.run_until_parked();

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-follows");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(
        &mut visual,
        &clients,
        &[
            "self",
            "win-pc",
            "mac-studio",
            "relay-offline",
            "turned-off-pc",
            "phone-ios",
        ],
    );
    fake.clear_follows();

    // 1. Entering All Hosts acquires Follow handles for win-pc, mac-studio, and offline
    //    relay-only relay-offline, skips turned-off and phone, and attaches zero PTY streams.
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "mac-studio and relay-offline follow=true",
        |_| {
            let follows = fake.follows();
            follows.contains(&("mac-studio".into(), true))
                && follows.contains(&("relay-offline".into(), true))
        },
    );
    refresh_and_render(&mut visual);

    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_follows.contains_key("win-pc"));
            assert!(root.all_hosts_follows.contains_key("mac-studio"));
            assert!(root.all_hosts_follows.contains_key("relay-offline"));
            assert!(!root.all_hosts_follows.contains_key("turned-off-pc"));
            assert!(!root.all_hosts_follows.contains_key("phone-ios"));
        })
        .unwrap();
    let follows = fake.follows();
    assert!(follows.contains(&("mac-studio".into(), true)));
    assert!(follows.contains(&("relay-offline".into(), true)));
    assert!(!follows.iter().any(|(id, _)| id == "turned-off-pc"));
    assert!(!follows.iter().any(|(id, _)| id == "phone-ios"));
    assert_eq!(
        fake.attach_count(),
        0,
        "non-active hosts in All Hosts must remain overview-only with 0 PTY attaches"
    );

    // 2. Excluding mac-studio via HostScope::Specific releases its Follow automatically via AppStore.
    fake.clear_follows();
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .hosts = HostScope::Specific(vec!["win-pc".into()]);
                true
            },
            false,
            cx,
        );
    });
    wait_until(&mut visual, "mac-studio and relay-offline unfollow", |_| {
        let follows = fake.follows();
        follows.contains(&("mac-studio".into(), false))
            && follows.contains(&("relay-offline".into(), false))
    });
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_follows.contains_key("win-pc"));
            assert!(!root.all_hosts_follows.contains_key("mac-studio"));
            assert!(!root.all_hosts_follows.contains_key("relay-offline"));
        })
        .unwrap();

    // 3. Re-include all hosts automatically, then switch to Crews and Roles -> releases Follows.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .hosts = HostScope::AllConnected;
                true
            },
            false,
            cx,
        );
    });
    wait_until(&mut visual, "mac-studio re-follow", |_| {
        fake.follows().contains(&("mac-studio".into(), true))
    });
    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Crews, window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "unfollow on Crews", |_| {
        fake.follows().contains(&("mac-studio".into(), false))
    });
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.all_hosts_follows.is_empty(),
                "Crews view must release All Hosts overview follows"
            );
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.all_hosts_follows.is_empty(),
                "Roles view must keep All Hosts overview follows released"
            );
        })
        .unwrap();

    // Return to All Hosts, then switch to Projects -> releases Follows.
    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "re-follow on return from Roles", |_| {
        fake.follows().contains(&("mac-studio".into(), true))
    });
    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "mac-studio unfollow on leave", |_| {
        fake.follows().contains(&("mac-studio".into(), false))
    });
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_follows.is_empty());
        })
        .unwrap();

    // 4. Preview-only follows in Settings -> Sidebar (editing All Hosts) release when
    //    switching to another Settings pane or leaving Settings back to Projects.
    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(
                crate::surfaces::settings::page::SettingsPane::Sidebar,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let all_hosts_row = visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:all-hosts")
        .expect("All Hosts settings row");
    visual.simulate_click(all_hosts_row.center(), Default::default());
    wait_until(&mut visual, "preview follow in Settings -> Sidebar", |_| {
        fake.follows().contains(&("mac-studio".into(), true))
    });
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_follows.contains_key("mac-studio"));
        })
        .unwrap();

    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(
                crate::surfaces::settings::page::SettingsPane::General,
                window,
                cx,
            );
        })
        .unwrap();
    wait_until(&mut visual, "unfollow on Settings pane switch", |_| {
        fake.follows().contains(&("mac-studio".into(), false))
    });
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.all_hosts_follows.is_empty(),
                "leaving Settings -> Sidebar for General must release preview follows"
            );
        })
        .unwrap();

    // Re-enter Settings -> Sidebar and select All Hosts again, then leave Settings -> releases follows.
    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(
                crate::surfaces::settings::page::SettingsPane::Sidebar,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let all_hosts_row = visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:all-hosts")
        .expect("All Hosts settings row");
    visual.simulate_click(all_hosts_row.center(), Default::default());
    wait_until(
        &mut visual,
        "re-follow on return to Settings -> Sidebar",
        |_| fake.follows().contains(&("mac-studio".into(), true)),
    );
    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.leave_settings(window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "unfollow on leave_settings to Projects",
        |_| fake.follows().contains(&("mac-studio".into(), false)),
    );
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.all_hosts_follows.is_empty(),
                "leaving Settings back to Projects must release preview follows"
            );
        })
        .unwrap();

    // 5. Leaving Settings back into All Hosts preserves/re-acquires follows, and closing
    //    the window releases Follow handles cleanly.
    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "mac-studio follow before Settings", |_| {
        fake.follows().contains(&("mac-studio".into(), true))
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(
                crate::surfaces::settings::page::SettingsPane::General,
                window,
                cx,
            );
        })
        .unwrap();
    wait_until(&mut visual, "unfollow while in Settings General", |_| {
        fake.follows().contains(&("mac-studio".into(), false))
    });
    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.leave_settings(window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "re-follow on leave_settings to All Hosts",
        |_| fake.follows().contains(&("mac-studio".into(), true)),
    );
    refresh_and_render(&mut visual);
    fake.clear_follows();
    window
        .update(&mut visual, |root, window, cx| {
            root.prepare_window_close(window, cx);
            assert!(root.all_hosts_follows.is_empty());
        })
        .unwrap();
    wait_until(&mut visual, "mac-studio unfollow on close", |_| {
        fake.follows().contains(&("mac-studio".into(), false))
    });
}

#[test]
fn all_hosts_settings_hosts_dropdown_live_preview_and_220px_narrow_layout() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let mut win_pc = make_computer(
        "win-pc",
        "Ultra Long Remote Workstation Name 2026 Studio Max",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    win_pc.active_route = Some(RouteKind::Lan);
    win_pc.active_rtt_ms = Some(4);
    let mac_studio = make_computer(
        "mac-studio",
        "Mac Studio",
        "macos",
        true,
        true,
        Some("192.168.1.21:4800"),
        None,
    );
    let mut turned_off = make_computer(
        "turned-off-pc",
        "Turned Off PC",
        "windows",
        true,
        false,
        Some("192.168.1.22:4800"),
        None,
    );
    mark_turned_off(&mut turned_off);
    let phone = make_computer(
        "phone-ios",
        "iPhone",
        "ios",
        true,
        true,
        None,
        Some("relay-phone"),
    );

    fake.set_computers(vec![
        self_comp,
        win_pc.clone(),
        mac_studio.clone(),
        turned_off,
        phone,
    ]);

    let mut win_ov = empty_overview();
    win_ov.sessions.insert(
        "ws-1".into(),
        make_remote_session("Build check", SessionKind::Chat, Status::Working, None),
    );
    win_ov
        .tabs
        .push(make_remote_tab("wtab-1", "Build check", "ws-1", None, true));
    let studio_ov = empty_overview();
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    fake.set_per_computer_overview("mac-studio", studio_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-settings-narrow");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(
        &mut visual,
        &clients,
        &["self", "win-pc", "mac-studio", "turned-off-pc", "phone-ios"],
    );
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        c.connections
            .insert("mac-studio".into(), Connection::Connected);
        c.overviews.insert("mac-studio".into(), studio_ov);
        c.connections
            .insert("turned-off-pc".into(), Connection::TurnedOff);
        cx.notify();
    });

    // 1. Open Settings -> Left sidebar and edit All Hosts.
    window
        .update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(
                crate::surfaces::settings::page::SettingsPane::Sidebar,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let all_hosts_row = visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:all-hosts")
        .expect("All Hosts must appear in Settings Views list when paired");
    visual.simulate_click(all_hosts_row.center(), Default::default());
    refresh_and_render(&mut visual);

    // Live preview renders real paired hosts.
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_HOST:win-pc")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_HOST:mac-studio")
        .is_some());

    // Open Hosts checkbox dropdown.
    let hosts_trigger = visual
        .debug_bounds("SETTINGS_SIDEBAR_HOSTS_TRIGGER")
        .expect("Hosts dropdown trigger");
    visual.simulate_click(hosts_trigger.center(), Default::default());
    refresh_and_render(&mut visual);

    assert!(visual.debug_bounds("SETTINGS_SIDEBAR_HOSTS_MENU").is_some());
    assert!(visual.debug_bounds("SETTINGS_SIDEBAR_HOSTS_ALL").is_some());
    assert!(visual
        .debug_bounds("SETTINGS_SIDEBAR_HOSTS_LOCAL")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_SIDEBAR_HOST_OPT:win-pc")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_SIDEBAR_HOST_OPT:mac-studio")
        .is_some());
    assert!(
        visual
            .debug_bounds("SETTINGS_SIDEBAR_HOST_TURNED_OFF:turned-off-pc")
            .is_some(),
        "Turned off computer renders dimmed in Hosts dropdown"
    );
    assert!(
        visual
            .debug_bounds("SETTINGS_SIDEBAR_HOST_OPT:phone-ios")
            .is_none(),
        "paired phone must not appear in Hosts dropdown"
    );

    // Clicking Turned off row does NOT alter HostScope.
    let turned_off_opt = visual
        .debug_bounds("SETTINGS_SIDEBAR_HOST_TURNED_OFF:turned-off-pc")
        .unwrap();
    visual.simulate_click(turned_off_opt.center(), Default::default());
    refresh_and_render(&mut visual);
    store.read_with(&visual, |store, _| {
        assert_eq!(
            store.settings.sidebar.view(PresetKind::AllHosts).hosts,
            HostScope::AllConnected
        );
    });

    // Unchecking mac-studio switches to Specific(["win-pc"]) and removes mac-studio from live preview.
    let studio_opt = visual
        .debug_bounds("SETTINGS_SIDEBAR_HOST_OPT:mac-studio")
        .unwrap();
    visual.simulate_click(studio_opt.center(), Default::default());
    refresh_and_render(&mut visual);
    store.read_with(&visual, |store, _| {
        assert_eq!(
            store.settings.sidebar.view(PresetKind::AllHosts).hosts,
            HostScope::Specific(vec!["win-pc".into()])
        );
    });
    assert!(
        visual
            .debug_bounds("SETTINGS_PREVIEW_HOST:mac-studio")
            .is_none(),
        "unchecking a host must update the 240 px live preview immediately"
    );

    // Close Hosts dropdown and test Reset defaults.
    let reset_btn = visual
        .debug_bounds("SETTINGS_SIDEBAR_RESET_DEFAULTS")
        .expect("Reset defaults button");
    visual.simulate_click(reset_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    store.read_with(&visual, |store, _| {
        let v = store.settings.sidebar.view(PresetKind::AllHosts);
        assert_eq!(v.hosts, HostScope::AllConnected);
        assert!(!v.pinned_section);
        assert_eq!(v.statuses, StatusFlags::active());
    });

    // 2. Narrow layout check at SIDEBAR_MIN (220 px) with update hint visible and a very long host name.
    window
        .update(&mut visual, |root, window, cx| {
            root.leave_settings(window, cx);
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.update_app_settings(cx, false, |settings| {
                settings.sidebar_width = crate::app_settings::SIDEBAR_MIN;
                true
            });
        })
        .unwrap();
    visual.update(|_, cx| {
        crate::global_updater(cx).update(cx, |updater, cx| {
            updater.set_state_for_test(
                runner_app::updater::UpdateState::Available {
                    info: runner_app::updater::UpdateInfo::new("9.9.9"),
                    size: 0,
                    manual_only: false,
                },
                cx,
            );
        });
    });
    refresh_and_render(&mut visual);

    let header = visual
        .debug_bounds("SIDEBAR_HEADER")
        .expect("sidebar header");
    let switcher = visual
        .debug_bounds("SIDEBAR_VIEW_SWITCHER")
        .expect("All Hosts switcher");
    let search = visual
        .debug_bounds("SIDEBAR_SEARCH")
        .expect("search button");
    let new_tab = visual
        .debug_bounds("SIDEBAR_NEW_TAB")
        .expect("new tab button");
    assert!(
        switcher.right() <= search.left() + px(0.5),
        "All Hosts switcher must fit left of Search at 220 px: switcher={switcher:?}, search={search:?}"
    );
    assert!(
        search.right() <= new_tab.left() + px(0.5),
        "Search and New tab must not overlap at 220 px"
    );
    assert!(
        new_tab.right() <= header.right() + px(0.5),
        "New tab button must stay inside 220 px sidebar header: new_tab={new_tab:?}, header={header:?}"
    );

    let win_hdr = visual
        .debug_bounds("ALL_HOSTS_HEADER:win-pc")
        .expect("long host header");
    let win_name = visual
        .debug_bounds("ALL_HOSTS_NAME:win-pc")
        .expect("long host name");
    let win_dot = visual
        .debug_bounds("ALL_HOSTS_DOT:win-pc:Good")
        .expect("long host inline dot");
    let win_count = visual
        .debug_bounds("ALL_HOSTS_COUNT:win-pc:1")
        .expect("long host count");
    let win_chevron = visual
        .debug_bounds("ALL_HOSTS_CHEVRON:win-pc")
        .expect("long host chevron");
    assert!(
        visual.debug_bounds("ALL_HOSTS_ADD:win-pc").is_none(),
        "host headers must not render a per-host + button"
    );
    assert!(
        win_name.right() <= win_dot.left() + px(0.5),
        "long host name must truncate before inline status dot: name={win_name:?}, dot={win_dot:?}"
    );
    assert!(
        win_dot.right() <= win_count.left() + px(0.5),
        "inline status dot must sit immediately before count: dot={win_dot:?}, count={win_count:?}"
    );
    assert!(win_count.right() <= win_chevron.left() + px(0.5));
    assert!(
        win_chevron.right() <= win_hdr.right() + px(0.5),
        "chevron must stay inside 220 px host header: chevron={win_chevron:?}, header={win_hdr:?}"
    );

    // 3. Pinned remote linked group at 220 px with a long mixed-case/CJK host name keeps
    //    both the parent chat title and location line readable beside the compact host tag.
    clients.update(&mut visual, |c, cx| {
        if let Some(comp) = c.computers.iter_mut().find(|comp| comp.id == "win-pc") {
            comp.name = "QA1665 公司电脑 · Studio Mixed Case Workspace".into();
        }
        if let Some(ov) = c.overviews.get_mut("win-pc") {
            ov.sessions.insert(
                "ws-1".into(),
                make_remote_session(
                    "QA1665 linked chat",
                    SessionKind::Chat,
                    Status::Idle,
                    Some("/private/tmp/qa1665/workspace"),
                ),
            );
            ov.sessions.insert(
                "ws-m".into(),
                make_remote_session("QA1665 slot", SessionKind::Chat, Status::Working, None),
            );
            ov.missions.push(make_remote_mission(
                "wm-linked-narrow",
                "QA1665 linked mission",
                "ws-m",
                None,
                Some("ws-1"),
                false,
            ));
        }
        cx.notify();
    });
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .pinned_section = true;
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);

    let pin_row = visual
        .debug_bounds("SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-1")
        .expect("pinned remote linked group head at 220 px");
    let pin_title = visual
        .debug_bounds("ALL_HOSTS_TITLE:remote:win-pc:wtab-1")
        .expect("pinned remote linked group title at 220 px");
    let pin_tag = visual
        .debug_bounds("ALL_HOSTS_PINNED_TAG:remote:win-pc:wtab-1")
        .expect("pinned remote host tag at 220 px");
    let pin_toggle = visual
        .debug_bounds("LINK_GROUP_TOGGLE remote:win-pc:wtab-1")
        .expect("pinned remote linked mission count button at 220 px");
    let pin_loc = visual
        .debug_bounds("ACTIVE_LOCATION remote:win-pc:wtab-1")
        .expect("pinned remote location line at 220 px");
    assert!(
        pin_title.size.width >= px(28.),
        "pinned remote title must remain visible beside host tag and count button at 220 px: title={pin_title:?}, tag={pin_tag:?}, toggle={pin_toggle:?}, row={pin_row:?}"
    );
    assert!(
        pin_title.right() <= pin_tag.left() + px(0.5),
        "pinned remote title and host tag must not overlap at 220 px: title={pin_title:?}, tag={pin_tag:?}"
    );
    assert!(
        pin_tag.right() <= pin_toggle.left() + px(0.5),
        "pinned remote host tag must not overlap count button at 220 px: tag={pin_tag:?}, toggle={pin_toggle:?}"
    );
    assert!(
        pin_toggle.size.width >= px(47.5) && pin_toggle.right() <= pin_row.right() + px(0.5),
        "pinned remote count button must keep its 48 px width inside row bounds at 220 px: toggle={pin_toggle:?}, row={pin_row:?}"
    );
    assert!(
        pin_loc.size.width >= px(56.) && pin_loc.right() <= pin_toggle.left() + px(0.5),
        "pinned remote location line must span beneath title+tag without colliding with count button at 220 px: loc={pin_loc:?}, toggle={pin_toggle:?}, row={pin_row:?}"
    );

    // 4. Outside All Hosts (e.g. Projects view), single-host keyboard focus on the Computers
    //    button and root is unchanged and no All Hosts headers render.
    let (root_focus, host_focus) = window
        .read_with(&visual, |root, _| {
            (
                root.root_focus.clone(),
                root.remote_client.ui.host_focus.clone(),
            )
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.close_launcher_page(window, cx);
            root.return_to_this_computer(window, cx);
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let host_btn = visual
        .debug_bounds("SIDEBAR_HOST_BUTTON")
        .expect("footer Computers button");
    visual.simulate_click(host_btn.center(), Default::default());
    visual.run_until_parked();
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(
        visual.update(|window, _| host_focus.is_focused(window)),
        "Escape from Computers picker must return focus to the footer Computers button"
    );
    visual.update(|window, cx| {
        window.focus(&root_focus, cx);
        window.refresh();
    });
    visual.run_until_parked();
    assert!(
        visual.update(|window, _| root_focus.is_focused(window)),
        "root_focus should remain focused on Projects"
    );
}

fn right_click_menu_items(
    visual: &mut VisualTestContext,
    window: gpui::WindowHandle<crate::NativeRoot>,
    row_bounds: gpui::Bounds<gpui::Pixels>,
) -> Vec<runner_app::ui::MenuItem> {
    visual.simulate_mouse_down(
        row_bounds.center(),
        gpui::MouseButton::Right,
        Default::default(),
    );
    visual.simulate_mouse_up(
        row_bounds.center(),
        gpui::MouseButton::Right,
        Default::default(),
    );
    refresh_and_render(visual);
    window
        .read_with(visual, |root, cx| {
            root.sidebar
                .read(cx)
                .test_context_menu_items(cx)
                .expect("right-clicking row must open sidebar context menu")
        })
        .unwrap()
}

fn select_open_menu_item(
    visual: &mut VisualTestContext,
    items: &[runner_app::ui::MenuItem],
    label: &str,
) {
    let selectable_index = items
        .iter()
        .filter(|item| !item.is_header() && !item.disabled)
        .position(|item| item.label.as_ref() == label)
        .unwrap_or_else(|| {
            panic!(
                "menu item {label:?} not found in {:?}",
                items
                    .iter()
                    .map(|item| item.label.as_ref())
                    .collect::<Vec<_>>()
            )
        });
    for _ in 0..selectable_index {
        visual.simulate_keystrokes("down");
    }
    visual.simulate_keystrokes("enter");
    refresh_and_render(visual);
}

#[test]
fn all_hosts_local_row_actions_do_not_target_active_remote_host() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let wt_dir = temp.path().join("repo").join(".worktrees").join("feat-wt");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let wt_cwd = wt_dir.to_string_lossy().into_owned();

    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let conn = core.db.get().unwrap();
    conn.execute_batch(
        "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
         VALUES ('role-loc', 'coder', 'Coder', 'codex', 'codex', '2026-12-20T00:00:00Z', '2026-12-20T00:00:00Z');
         INSERT INTO crews (id, name, created_at, updated_at)
         VALUES ('crew-loc', 'Local Crew', '2026-12-20T00:00:00Z', '2026-12-20T00:00:00Z');
         INSERT INTO slots (id, crew_id, role_id, slot_handle, position, lead, added_at)
         VALUES ('slot-loc', 'crew-loc', 'role-loc', 'coder', 0, 1, '2026-12-20T00:00:00Z');
         INSERT INTO sessions (id, status, agent_runtime, agent_command, title, started_at)
         VALUES ('loc-chat', 'running', 'codex', 'codex', 'Local Agent Chat', '2026-12-20T01:00:00Z'),
                ('loc-term', 'running', 'shell', 'zsh', 'Local Shell', '2026-12-20T01:05:00Z');",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO missions (id, crew_id, title, status, cwd, started_at)
         VALUES ('loc-m-wt', 'crew-loc', 'Local Worktree Mission', 'running', ?1, '2026-12-20T01:02:00Z')",
        [&wt_cwd],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command, cwd, started_at)
         VALUES ('loc-m-wt-s', 'role-loc', 'loc-m-wt', 'slot-loc', 'running', 'codex', 'codex', ?1, '2026-12-20T01:02:00Z')",
        [&wt_cwd],
    )
    .unwrap();
    let loc_chat_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Local Agent Chat",
        0,
        &PaneLayout::single(Some("loc-chat"), &["loc-chat".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let loc_term_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Local Shell",
        1,
        &PaneLayout::single(Some("loc-term"), &["loc-term".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let loc_mission_node =
        runner_daemon::repo::node::ensure_mission_node(&conn, "loc-m-wt", None).unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        let ready = store.read_with(&cx, |store, _| {
            store.nodes.iter().any(|n| n.id == loc_chat_tab.id)
                && store.nodes.iter().any(|n| n.id == loc_term_tab.id)
                && store.nodes.iter().any(|n| n.id == loc_mission_node.id)
                && store.missions.iter().any(|m| m.mission.id == "loc-m-wt")
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "seed refresh timed out"
        );
        std::thread::yield_now();
    }
    store.update(&mut cx, |store, cx| {
        store.session_statuses.insert(
            "loc-chat".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "loc-term".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                ..Default::default()
            },
        );
        for s in &mut store.sessions {
            if s.session_id == "loc-chat" {
                s.forkable = true;
                s.native_fork = true;
                s.agent_session_key = Some("loc-chat-key".into());
            }
        }
        for m in &mut store.missions {
            if m.mission.id == "loc-m-wt" {
                m.any_session_live = true;
            }
        }
        store.worktree_checkouts.insert(
            crate::app_store::WorktreeQueryKey {
                cwd: wt_cwd.clone(),
                project_id: None,
            },
            runner_core::protocol::worktree::WorktreeCheckout::Git {
                top: wt_dir.clone(),
                main_checkout: repo_dir.clone(),
                kind: runner_core::protocol::files::WorktreeKind::Linked,
                managed: true,
                branch: Some("feat-wt".into()),
                commit: Some("abc1234".into()),
                missing: false,
                missing_branch: None,
                candidate_branches: Vec::new(),
            },
        );
        cx.notify();
    });

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    let mut win_ov = empty_overview();
    win_ov.projects.push(Project {
        id: "host-project".into(),
        name: "Host project".into(),
    });
    win_ov.sessions.insert(
        "ws-1".into(),
        make_remote_session("Win Task", SessionKind::Chat, Status::Working, None),
    );
    win_ov
        .tabs
        .push(make_remote_tab("wtab-1", "Win Task", "ws-1", None, false));
    fake.set_computers(vec![self_comp, win_pc]);
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-local-actions");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        cx.notify();
    });

    let open_remote_in_all_hosts = |visual: &mut VisualTestContext| {
        window
            .update(visual, |root, window, cx| {
                root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
                root.open_remote_tab_from_all_hosts(
                    "win-pc",
                    "wtab-1".into(),
                    "ws-1".into(),
                    window,
                    cx,
                );
            })
            .unwrap();
        refresh_and_render(visual);
        fake.clear_action_requests();
    };

    // 1. Rename local tab while remote pane is active -> uses local placeholder, 0 remote RPCs.
    open_remote_in_all_hosts(&mut visual);
    let loc_chat_bounds = bounds_of(
        &mut visual,
        format!("ALL_HOSTS_TITLE:local:{}", loc_chat_tab.id),
    )
    .unwrap();
    let items = right_click_menu_items(&mut visual, window, loc_chat_bounds);
    select_open_menu_item(
        &mut visual,
        &items,
        crate::i18n::text("ui.rename_chat_action"),
    );
    assert!(
        bounds_of(
            &mut visual,
            format!("ALL_HOSTS_RENAME:local:{}", loc_chat_tab.id)
        )
        .is_some(),
        "local tab rename input must open while remote pane is active"
    );
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    assert!(
        fake.action_requests_for("win-pc").is_empty(),
        "renaming local tab must send zero remote RPCs"
    );

    // 2. Fork local chat while remote pane is active -> returns to local in All Hosts, 0 remote fork RPCs.
    open_remote_in_all_hosts(&mut visual);
    let loc_chat_bounds = bounds_of(
        &mut visual,
        format!("ALL_HOSTS_TITLE:local:{}", loc_chat_tab.id),
    )
    .unwrap();
    let items = right_click_menu_items(&mut visual, window, loc_chat_bounds);
    select_open_menu_item(
        &mut visual,
        &items,
        crate::i18n::text("ui.fork_chat_action"),
    );
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_mode);
            assert!(
                root.remote_client.is_local(),
                "local ForkChat must switch workspace back to local instead of targeting remote host"
            );
        })
        .unwrap();
    assert!(
        !fake
            .action_requests_for("win-pc")
            .iter()
            .any(|req| req["type"] == "fork"),
        "local ForkChat must never dispatch a remote fork RPC"
    );

    // 3. Close local terminal tab while remote pane is active -> targets local, 0 remote close/archive RPCs.
    open_remote_in_all_hosts(&mut visual);
    let loc_term_bounds = bounds_of(
        &mut visual,
        format!("ALL_HOSTS_TITLE:local:{}", loc_term_tab.id),
    )
    .unwrap();
    let items = right_click_menu_items(&mut visual, window, loc_term_bounds);
    select_open_menu_item(&mut visual, &items, crate::i18n::text("ui.close_terminal"));
    window
        .update(&mut visual, |root, _, _| {
            assert!(root.all_hosts_mode);
            assert!(
                root.remote_client.is_local(),
                "local CloseTerminalTab must switch workspace back to local"
            );
            root.panes.clear_close_confirm();
        })
        .unwrap();
    assert!(
        !fake
            .action_requests_for("win-pc")
            .iter()
            .any(|req| req["type"] == "close" || req["type"] == "archive"),
        "local CloseTerminalTab must never dispatch a remote close/archive RPC"
    );

    // 4. Archive local managed-worktree mission while remote pane is active -> targets local confirm, 0 remote archive RPCs.
    open_remote_in_all_hosts(&mut visual);
    store.update(&mut visual, |store, cx| {
        store.worktree_checkouts.insert(
            crate::app_store::WorktreeQueryKey {
                cwd: wt_cwd.clone(),
                project_id: None,
            },
            runner_core::protocol::worktree::WorktreeCheckout::Git {
                top: wt_dir.clone(),
                main_checkout: repo_dir.clone(),
                kind: runner_core::protocol::files::WorktreeKind::Linked,
                managed: true,
                branch: Some("feat-wt".into()),
                commit: Some("abc1234".into()),
                missing: false,
                missing_branch: None,
                candidate_branches: Vec::new(),
            },
        );
        assert!(
            !crate::surfaces::sidebar::emptied_managed_worktrees_for_archive(
                store,
                &[],
                &["loc-m-wt".into()],
            )
            .is_empty(),
            "test setup must trigger the local managed-worktree archive path"
        );
        cx.notify();
    });
    let loc_mission_bounds = bounds_of(
        &mut visual,
        format!("ALL_HOSTS_TITLE:local:{}", loc_mission_node.id),
    )
    .unwrap();
    let items = right_click_menu_items(&mut visual, window, loc_mission_bounds);
    select_open_menu_item(&mut visual, &items, crate::i18n::text("ui.archive"));
    window
        .update(&mut visual, |root, _, _| {
            assert!(root.all_hosts_mode);
            assert!(
                root.remote_client.is_local(),
                "local managed-worktree ArchiveMission must switch back to local"
            );
            assert!(
                root.panes.has_close_confirm(),
                "local managed-worktree mission archive must open local confirmation"
            );
            root.panes.clear_close_confirm();
        })
        .unwrap();
    assert!(
        !fake
            .action_requests_for("win-pc")
            .iter()
            .any(|req| req["type"] == "archive" || req["type"] == "archivePreview"),
        "local ArchiveMission must never send remote archive/archivePreview RPCs"
    );

    // 5. Archive local chat tab while remote pane is active -> targets local, 0 remote archive RPCs.
    open_remote_in_all_hosts(&mut visual);
    let loc_chat_bounds = bounds_of(
        &mut visual,
        format!("ALL_HOSTS_TITLE:local:{}", loc_chat_tab.id),
    )
    .unwrap();
    let items = right_click_menu_items(&mut visual, window, loc_chat_bounds);
    select_open_menu_item(&mut visual, &items, crate::i18n::text("ui.archive"));
    window
        .update(&mut visual, |root, _, _| {
            assert!(root.all_hosts_mode);
            assert!(
                root.remote_client.is_local(),
                "local ArchiveTab must switch workspace back to local"
            );
            root.panes.clear_close_confirm();
        })
        .unwrap();
    assert!(
        !fake
            .action_requests_for("win-pc")
            .iter()
            .any(|req| req["type"] == "archive" || req["type"] == "archivePreview"),
        "local ArchiveTab must never dispatch a remote archive RPC"
    );
}

#[test]
fn all_hosts_open_in_new_window_preserves_source_window_all_hosts_mode() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    let mut win_ov = empty_overview();
    win_ov.projects.push(Project {
        id: "host-project".into(),
        name: "Host project".into(),
    });
    win_ov.sessions.insert(
        "ws-1".into(),
        make_remote_session("Win Task", SessionKind::Chat, Status::Working, None),
    );
    win_ov
        .tabs
        .push(make_remote_tab("wtab-1", "Win Task", "ws-1", None, false));
    fake.set_computers(vec![self_comp, win_pc.clone()]);
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window_a = add_window(&mut cx, &store, temp.path(), "all-hosts-win-a");
    let window_b = add_window(&mut cx, &store, temp.path(), "all-hosts-win-b");
    let mut visual_a = VisualTestContext::from_window(window_a.into(), &cx);
    let mut visual_b = VisualTestContext::from_window(window_b.into(), &cx);
    wait_for_computers(&mut visual_a, &clients, &["self", "win-pc"]);
    clients.update(&mut visual_a, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        cx.notify();
    });

    // 1. Put Window A in All Hosts (first viewing local, then viewing a remote pane on win-pc).
    window_a
        .update(&mut visual_a, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual_a);
    window_a
        .read_with(&visual_a, |root, _| {
            assert!(root.all_hosts_mode);
            assert!(root.all_hosts_follows.contains_key("win-pc"));
        })
        .unwrap();

    // Simulate "Open in new window" on Window B (calls visit_computer on a separate window sharing AppStore).
    window_b
        .update(&mut visual_a, |root, window, cx| {
            root.visit_computer(win_pc.clone(), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual_a);

    assert_eq!(visual_a.window_title().as_deref(), Some("Runner"));
    assert_eq!(visual_b.window_title().as_deref(), Some("Win PC — Runner"));
    window_b
        .read_with(&visual_a, |root, _| {
            assert!(!root.all_hosts_mode);
            assert!(root.all_hosts_follows.is_empty());
            assert_eq!(root.remote_client.computer_id(), Some("win-pc"));
        })
        .unwrap();
    window_a
        .read_with(&visual_a, |root, cx| {
            assert!(
                root.all_hosts_mode,
                "opening a host in another window must NOT exit All Hosts in the source window"
            );
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
            assert!(root.all_hosts_follows.contains_key("win-pc"));
        })
        .unwrap();

    // 2. Also verify when Window A views a remote pane in All Hosts and Window B opens another single-host view.
    window_a
        .update(&mut visual_a, |root, window, cx| {
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "wtab-1".into(),
                "ws-1".into(),
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual_a);
    window_b
        .update(&mut visual_a, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual_a);
    window_a
        .read_with(&visual_a, |root, cx| {
            assert!(
                root.all_hosts_mode,
                "remote single-host view switch in Window B must not exit All Hosts in Window A"
            );
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();

    // 3. If shared local settings.sidebar.current changes to Projects (e.g. from a local window),
    //    Window A (currently viewing a remote pane) exits all_hosts_mode cleanly instead of
    //    rendering a local Projects sidebar over a remote workspace.
    store.update(&mut visual_a, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .select_for(SidebarSelection::View(PresetKind::Projects), true)
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual_a);
    window_a
        .read_with(&visual_a, |root, _| {
            assert!(
                !root.all_hosts_mode,
                "Window A viewing a remote pane must exit all_hosts_mode when shared local sidebar leaves AllHosts"
            );
            assert_eq!(root.remote_client.computer_id(), Some("win-pc"));
            assert_ne!(
                root.front_page_sidebar().entity_id(),
                root.sidebar.entity_id(),
                "remote window must show the remote sidebar, never local Projects over a remote workspace"
            );
        })
        .unwrap();
}

#[test]
fn all_hosts_remote_launcher_preserves_target_during_delayed_discovery_and_disconnect() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    let mut win_ov = empty_overview();
    win_ov.projects.push(Project {
        id: "host-project".into(),
        name: "Host project".into(),
    });
    win_ov.sessions.insert(
        "ws-1".into(),
        make_remote_session("Win Task", SessionKind::Chat, Status::Working, None),
    );
    win_ov
        .tabs
        .push(make_remote_tab("wtab-1", "Win Task", "ws-1", None, false));
    fake.set_computers(vec![self_comp, win_pc]);
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-launcher-discovery");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        cx.notify();
    });

    // Gate "overview" (used by FrontPageClient::discover) so discovery is in flight when ⌘N runs.
    let (release_discover, discover_started) = fake.gate_action("overview");

    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "wtab-1".into(),
                "ws-1".into(),
                window,
                cx,
            );
            root.open_new_tab_modal(&crate::NewTab, window, cx);

            // While discovery is still pending, launcher stays targeted on win-pc in loading state
            // (never silently falls back to This Mac).
            assert!(root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("win-pc"));
            assert_eq!(
                root.front_page_client(cx).target.computer_id(),
                Some("win-pc")
            );
            assert!(
                !root.front_page_client(cx).features_discovered(),
                "capability discovery must still be in flight when launcher opens"
            );
            let launcher = root
                .launchers
                .page(&root.front_page_client(cx).target)
                .expect("remote launcher page must be open");
            assert!(
                launcher.read(cx).loading_for_test(),
                "launcher must stay in loading state while capability discovery is in flight"
            );
            assert!(!launcher.read(cx).catalog_loaded_for_test());
            assert!(launcher.read(cx).error_for_test().is_none());
        })
        .unwrap();

    // Release capability discovery as soon as Fake receives the discover request so
    // GPUI's test executor completes discover() -> remote_clients notify -> remote catalog fetch.
    let releaser = std::thread::spawn(move || {
        let _ = discover_started.recv();
        let _ = release_discover.send(());
    });
    wait_until(&mut visual, "remote launcher catalog loaded", |visual| {
        window
            .read_with(visual, |root, cx| {
                root.launchers
                    .page(&root.front_page_client(cx).target)
                    .is_some_and(|launcher| launcher.read(cx).catalog_loaded_for_test())
            })
            .unwrap()
    });
    releaser.join().unwrap();
    window
        .read_with(&visual, |root, cx| {
            let launcher = root
                .launchers
                .page(&root.front_page_client(cx).target)
                .unwrap();
            assert_eq!(
                launcher.read(cx).role_handles_for_test(),
                vec!["host-coder"]
            );
            assert!(launcher.read(cx).error_for_test().is_none());
        })
        .unwrap();

    // When win-pc disconnects/reconnects, top + / ⌘N still stays targeted on win-pc with a reconnecting message.
    // First lock the launcher to a project so we also verify reconnect generation replacement preserves it.
    window
        .update(&mut visual, |root, window, cx| {
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Project("host-project".into()),
                crate::surfaces::start_chat::launcher::Step::Start,
                true,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            let target = root.front_page_client(cx).target;
            assert_eq!(
                root.launchers.page_project(&target, cx).as_deref(),
                Some("host-project")
            );
            assert_eq!(root.launchers.snapshot().len(), 1);
        })
        .unwrap();

    clients.update(&mut visual, |c, cx| {
        c.invalidate_capabilities("win-pc");
        c.connections
            .insert("win-pc".into(), Connection::Reconnecting);
        cx.notify();
    });
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(
                root.remote_client.computer_id(),
                Some("win-pc"),
                "remote launcher must stay targeted on win-pc while reconnecting"
            );
            let launcher = root
                .launchers
                .page(&root.front_page_client(cx).target)
                .expect("remote launcher remains targeted on win-pc");
            assert_eq!(
                launcher.read(cx).error_for_test(),
                Some(crate::i18n::text("client.reconnecting_banner"))
            );
        })
        .unwrap();

    // Reconnect: deliver client notification BEFORE the first post-reconnect render.
    // `render_launcher` must replace the stale generation launcher via `take_replaced_page_project`,
    // preserving the locked project without retaining a duplicate subscribed launcher.
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        cx.notify();
    });
    wait_until(
        &mut visual,
        "post-reconnect launcher replaced and loaded",
        |visual| {
            refresh_and_render(visual);
            window
                .read_with(visual, |root, cx| {
                    let target = root.front_page_client(cx).target;
                    root.launchers
                        .page(&target)
                        .is_some_and(|launcher| launcher.read(cx).catalog_loaded_for_test())
                })
                .unwrap()
        },
    );
    window
        .read_with(&visual, |root, cx| {
            let target = root.front_page_client(cx).target;
            assert_eq!(
                root.launchers.page_project(&target, cx).as_deref(),
                Some("host-project"),
                "post-reconnect launcher generation replacement must preserve locked project"
            );
            assert_eq!(
                root.launchers.snapshot().len(),
                1,
                "stale generation launcher must be removed rather than retaining a duplicate"
            );
        })
        .unwrap();

    // Failed capability discovery must surface unavailable rather than spinning Loading forever
    // or falling back to This Mac.
    fake.queue_result(
        "overview",
        Err(runner_core::protocol::ClientError::msg("discover failed")),
    );
    clients.update(&mut visual, |c, cx| {
        c.invalidate_capabilities("win-pc");
        c.connections.insert("win-pc".into(), Connection::Connected);
        cx.notify();
    });
    wait_until(
        &mut visual,
        "failed discovery surfaces unavailable",
        |visual| {
            refresh_and_render(visual);
            window
                .read_with(visual, |root, cx| {
                    let target = root.front_page_client(cx).target;
                    root.launchers.page(&target).is_some_and(|launcher| {
                        let l = launcher.read(cx);
                        !l.loading_for_test()
                            && l.error_for_test() == Some(crate::i18n::text("launcher.unavailable"))
                    })
                })
                .unwrap()
        },
    );
    window
        .read_with(&visual, |root, _| {
            assert_eq!(
                root.remote_client.computer_id(),
                Some("win-pc"),
                "failed discovery must not silently fall back to This Mac"
            );
        })
        .unwrap();
}

#[test]
fn all_hosts_remote_pin_first_click_shortcut_and_linked_mission_menu() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    let mac_studio = make_computer(
        "mac-studio",
        "Mac Studio",
        "macos",
        true,
        true,
        Some("192.168.1.21:4800"),
        None,
    );

    let mut win_ov = empty_overview();
    let mut role_chat = make_remote_session("Role Chat", SessionKind::Chat, Status::Working, None);
    role_chat.role_handle = Some("coder".into());
    win_ov.sessions.insert("ws-role".into(), role_chat);
    win_ov.sessions.insert(
        "ws-pin".into(),
        make_remote_session("Pinned Head", SessionKind::Chat, Status::Working, None),
    );
    win_ov.sessions.insert(
        "ws-m-slot".into(),
        make_remote_session("Mission Slot", SessionKind::Chat, Status::Working, None),
    );
    win_ov.tabs.push(make_remote_tab(
        "wtab-role",
        "Role Chat",
        "ws-role",
        None,
        false,
    ));
    win_ov.tabs.push(make_remote_tab(
        "wtab-pin",
        "Pinned Head",
        "ws-pin",
        None,
        true,
    ));
    // Linked mission child whose own `pinned` flag is false while its head tab (`wtab-pin`) IS pinned.
    win_ov.missions.push(make_remote_mission(
        "wm-linked",
        "Linked Release",
        "ws-m-slot",
        None,
        Some("ws-pin"),
        false,
    ));

    let mut studio_ov = empty_overview();
    studio_ov.sessions.insert(
        "ss-1".into(),
        make_remote_session("Studio Task", SessionKind::Chat, Status::Working, None),
    );
    studio_ov.tabs.push(make_remote_tab(
        "stab-1",
        "Studio Task",
        "ss-1",
        None,
        false,
    ));

    fake.set_computers(vec![self_comp, win_pc, mac_studio]);
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    fake.set_per_computer_overview("mac-studio", studio_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    // Configure win-pc's saved single-host sidebar to Active with roles_section = true so we
    // verify All Hosts overrides Roles pin blocking for remote direct role chats.
    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .pinned_section = true;
                let remote_sidebar = crate::app_settings::RemoteSidebarSettings {
                    current: SidebarSelection::View(PresetKind::Active),
                    last_view: PresetKind::Active,
                    ..Default::default()
                };
                settings
                    .remote_sidebars
                    .insert("win-pc".into(), remote_sidebar);
                settings
                    .sidebar
                    .view_mut(PresetKind::Active)
                    .unwrap()
                    .roles_section = true;
                true
            },
            false,
            cx,
        );
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-remote-pin");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "win-pc", "mac-studio"]);
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        c.connections
            .insert("mac-studio".into(), Connection::Connected);
        c.overviews.insert("mac-studio".into(), studio_ov);
        cx.notify();
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    fake.clear_action_requests();

    // 1. First Pin on never-opened mac-studio (capabilities not yet discovered) discovers then pins.
    let studio_row = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:mac-studio:stab-1").unwrap();
    let items = right_click_menu_items(&mut visual, window, studio_row);
    select_open_menu_item(&mut visual, &items, crate::i18n::text("ui.pin"));
    wait_until(&mut visual, "mac-studio discover + pin RPC", |_| {
        fake.action_requests_for("mac-studio")
            .iter()
            .any(|req| req["type"] == "pin" && req["pinned"] == true)
    });

    // 2. Right-clicking a remote linked mission child under a pinned head tab offers Unpin (not Pin).
    fake.clear_action_requests();
    let linked_mission_row =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wm-linked").unwrap();
    let items = right_click_menu_items(&mut visual, window, linked_mission_row);
    assert!(
        items
            .iter()
            .any(|item| item.label.as_ref() == crate::i18n::text("ui.unpin")),
        "linked mission child under a pinned remote head tab must offer Unpin, got {:?}",
        items.iter().map(|i| i.label.as_ref()).collect::<Vec<_>>()
    );
    select_open_menu_item(&mut visual, &items, crate::i18n::text("ui.unpin"));
    wait_until(&mut visual, "win-pc unpin linked mission", |_| {
        fake.action_requests_for("win-pc")
            .iter()
            .any(|req| req["type"] == "pin" && req["pinned"] == false)
    });

    // 3. PinTab shortcut (⌥⌘P) on an active remote direct role chat in All Hosts pins on win-pc
    //    even though win-pc's saved single-host Active view has roles_section = true.
    fake.clear_action_requests();
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "wtab-role".into(),
                "ws-role".into(),
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    wait_until(&mut visual, "win-pc features discovered", |visual| {
        window
            .read_with(visual, |root, cx| {
                root.front_page_client(cx).features_discovered()
            })
            .unwrap()
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.pin_tab(&crate::PinTab, window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "win-pc role chat PinTab RPC", |_| {
        fake.action_requests_for("win-pc").iter().any(|req| {
            req["type"] == "pin" && req["target"]["id"] == "wtab-role" && req["pinned"] == true
        })
    });
}

#[test]
fn all_hosts_same_host_remote_mission_header_and_keyboard_cycle() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    let mut win_ov = empty_overview();
    win_ov.sessions.insert(
        "ws-1".into(),
        make_remote_session("Win Task", SessionKind::Chat, Status::Working, None),
    );
    win_ov.sessions.insert(
        "ws-m".into(),
        make_remote_session("Win Slot", SessionKind::Chat, Status::Working, None),
    );
    win_ov
        .tabs
        .push(make_remote_tab("wtab-1", "Win Task", "ws-1", None, false));
    win_ov.missions.push(make_remote_mission(
        "wm-1",
        "Win Release",
        "ws-m",
        None,
        None,
        false,
    ));
    fake.set_computers(vec![self_comp, win_pc]);
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-mission-prefix");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        cx.notify();
    });

    // 1. Open remote tab on win-pc first, then switch to a mission on the SAME win-pc host.
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "wtab-1".into(),
                "ws-1".into(),
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_mission_from_all_hosts("win-pc", "wm-1".into(), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            let ws = root
                .remote_client
                .mission_workspace_entity()
                .expect("remote mission workspace");
            assert_eq!(
                ws.read(cx).remote_host_prefix_for_test(),
                Some("Win PC"),
                "same-host tab -> mission transition in All Hosts must keep host prefix"
            );
        })
        .unwrap();

    // 2. Switch back to tab on win-pc, then focus win-pc into single-host remote connect:
    //    leaving All Hosts while viewing a tab clears the cached remote mission host prefix.
    let win_pc_computer = clients.read_with(&visual, |c, _| {
        c.computers
            .iter()
            .find(|computer| computer.id == "win-pc")
            .cloned()
            .unwrap()
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "wtab-1".into(),
                "ws-1".into(),
                window,
                cx,
            );
            root.choose_computer(win_pc_computer, false, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("win-pc"));
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Projects)
            );
            let ws = root
                .remote_client
                .mission_workspace_entity()
                .expect("remote mission workspace");
            assert_eq!(
                ws.read(cx).remote_host_prefix_for_test(),
                None,
                "leaving All Hosts while viewing a tab must clear cached remote mission host prefix"
            );
        })
        .unwrap();

    // 3. Return to All Hosts in 1 click (keeps win-pc tab live), then press ⌘. to return cleanly
    //    to This Mac and cycle Projects -> Active -> AllHosts locally.
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("win-pc"));
        })
        .unwrap();

    for expected in [
        PresetKind::Projects,
        PresetKind::Active,
        PresetKind::AllHosts,
    ] {
        window
            .update(&mut visual, |root, window, cx| {
                root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
            })
            .unwrap();
        refresh_and_render(&mut visual);
        window
            .read_with(&visual, |root, cx| {
                assert!(
                    root.remote_client.is_local(),
                    "⌘. from All Hosts must return cleanly to This Mac and never trap on a remote host"
                );
                assert_eq!(
                    root.front_page_sidebar().read(cx).sidebar_selection(cx),
                    SidebarSelection::View(expected)
                );
                assert_eq!(root.all_hosts_mode, expected == PresetKind::AllHosts);
            })
            .unwrap();
    }
}

#[test]
fn all_hosts_same_host_remote_drag_and_cross_host_rejection() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let (_, _, _, loc_pin_tab_id, _) = seed_local_workspace(&store, &mut cx);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    let mac_studio = make_computer(
        "mac-studio",
        "Mac Studio",
        "macos",
        true,
        true,
        Some("192.168.1.21:4800"),
        None,
    );

    let mut win_ov = empty_overview();
    win_ov.sessions.insert(
        "ws-p1".into(),
        make_remote_session("Win Pin One", SessionKind::Chat, Status::Working, None),
    );
    win_ov.sessions.insert(
        "ws-p2".into(),
        make_remote_session("Win Pin Two", SessionKind::Chat, Status::Working, None),
    );
    win_ov.projects.push(Project {
        id: "proj-a".into(),
        name: "Alpha Proj".into(),
    });
    win_ov.projects.push(Project {
        id: "proj-b".into(),
        name: "Beta Proj".into(),
    });
    win_ov.sessions.insert(
        "ws-chat".into(),
        make_remote_session("Win Active Chat", SessionKind::Chat, Status::Working, None),
    );
    win_ov.sessions.insert(
        "ws-split-a".into(),
        make_remote_session("Alpha Chat", SessionKind::Chat, Status::Working, None),
    );
    win_ov.sessions.insert(
        "ws-split-b".into(),
        make_remote_session("Beta Chat", SessionKind::Chat, Status::Working, None),
    );
    win_ov.sessions.insert(
        "ws-b1".into(),
        make_remote_session("Beta Tab One", SessionKind::Chat, Status::Working, None),
    );
    win_ov.sessions.insert(
        "ws-b2".into(),
        make_remote_session("Beta Tab Two", SessionKind::Chat, Status::Working, None),
    );
    win_ov.sessions.insert(
        "ws-m".into(),
        make_remote_session("Win Mission Slot", SessionKind::Chat, Status::Working, None),
    );
    win_ov.sessions.insert(
        "ws-mpin".into(),
        make_remote_session(
            "Pinned Mission Slot",
            SessionKind::Chat,
            Status::Working,
            None,
        ),
    );
    win_ov.tabs.push(make_remote_tab(
        "wtab-p1",
        "Win Pin One",
        "ws-p1",
        None,
        true,
    ));
    win_ov.tabs.push(make_remote_tab(
        "wtab-p2",
        "Win Pin Two",
        "ws-p2",
        None,
        true,
    ));
    win_ov.tabs.push(make_remote_tab(
        "wtab-chat",
        "Win Active Chat",
        "ws-chat",
        None,
        false,
    ));
    win_ov.tabs.push(Tab {
        id: "wtab-split".into(),
        name: "Split Tab".into(),
        project: None,
        pinned: false,
        panes: Pane::Split {
            split: runner_core::companion::SplitDirection::Row,
            sizes: [0.5, 0.5],
            a: Box::new(Pane::Leaf {
                session: Some("ws-split-a".into()),
            }),
            b: Box::new(Pane::Leaf {
                session: Some("ws-split-b".into()),
            }),
        },
        shells: Vec::new(),
        has_local_files: false,
    });
    win_ov.tabs.push(make_remote_tab(
        "wtab-b1",
        "Beta Tab One",
        "ws-b1",
        Some("proj-b"),
        false,
    ));
    win_ov.tabs.push(make_remote_tab(
        "wtab-b2",
        "Beta Tab Two",
        "ws-b2",
        Some("proj-b"),
        false,
    ));
    win_ov.missions.push(make_remote_mission(
        "wm-1",
        "Win Standalone Mission",
        "ws-m",
        None,
        None,
        false,
    ));
    win_ov.missions.push(make_remote_mission(
        "wm-pin",
        "Pinned Cross-Project Mission",
        "ws-mpin",
        Some("proj-a"),
        None,
        true,
    ));

    let mut studio_ov = empty_overview();
    studio_ov.projects.push(Project {
        id: "sp-a".into(),
        name: "Studio A".into(),
    });
    studio_ov.projects.push(Project {
        id: "sp-b".into(),
        name: "Studio B".into(),
    });
    studio_ov.sessions.insert(
        "ss-p1".into(),
        make_remote_session("Studio Pin", SessionKind::Chat, Status::Working, None),
    );
    studio_ov.sessions.insert(
        "ss-b".into(),
        make_remote_session("Studio B Chat", SessionKind::Chat, Status::Working, None),
    );
    studio_ov.sessions.insert(
        "ss-m".into(),
        make_remote_session(
            "Studio Mission Slot",
            SessionKind::Chat,
            Status::Working,
            None,
        ),
    );
    studio_ov.tabs.push(make_remote_tab(
        "stab-p1",
        "Studio Pin",
        "ss-p1",
        None,
        true,
    ));
    studio_ov.tabs.push(make_remote_tab(
        "stab-b",
        "Studio B Chat",
        "ss-b",
        Some("sp-b"),
        false,
    ));
    studio_ov.missions.push(make_remote_mission(
        "sm-a",
        "Studio A Mission",
        "ss-m",
        Some("sp-a"),
        None,
        false,
    ));

    fake.set_computers(vec![self_comp, win_pc, mac_studio]);
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    fake.set_per_computer_overview("mac-studio", studio_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .pinned_section = true;
                true
            },
            false,
            cx,
        );
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-remote-drag");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1440.), px(1800.)));
    wait_for_computers(&mut visual, &clients, &["self", "win-pc", "mac-studio"]);
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        c.connections
            .insert("mac-studio".into(), Connection::Connected);
        c.overviews.insert("mac-studio".into(), studio_ov);
        cx.notify();
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    fake.clear_action_requests();

    let drag_between = |visual: &mut VisualTestContext,
                        from: gpui::Point<gpui::Pixels>,
                        to: gpui::Point<gpui::Pixels>| {
        let none = gpui::Modifiers::default();
        let left = gpui::MouseButton::Left;
        visual.simulate_mouse_move(from, None, none);
        visual.simulate_mouse_down(from, left, none);
        visual.simulate_mouse_move(gpui::point(from.x, from.y + px(5.)), Some(left), none);
        refresh_and_render(visual);
        visual.simulate_mouse_move(to, Some(left), none);
        refresh_and_render(visual);
        visual.simulate_mouse_up(to, left, none);
        refresh_and_render(visual);
    };

    // 1. Cross-host drag (win-pc -> local AND win-pc -> mac-studio) is rejected with 0 RPCs.
    let win_p2 = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-p2",
    )
    .unwrap();
    let loc_p1 = bounds_of(
        &mut visual,
        format!("SIDEBAR_ROW all-hosts-row-local:{loc_pin_tab_id}"),
    )
    .unwrap();
    let studio_p1 = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:mac-studio:stab-p1",
    )
    .unwrap();
    drag_between(
        &mut visual,
        win_p2.center(),
        gpui::point(loc_p1.center().x, loc_p1.top() + px(2.)),
    );
    drag_between(
        &mut visual,
        win_p2.center(),
        gpui::point(studio_p1.center().x, studio_p1.top() + px(2.)),
    );
    assert!(
        fake.action_requests_for("win-pc").is_empty()
            && fake.action_requests_for("mac-studio").is_empty(),
        "cross-host drag-and-drop must send zero remote RPCs"
    );

    // 2. Same-host remote PINNED reorder (win-pc wtab-p2 before wtab-p1) sends reorderPinned on win-pc.
    let win_p1 = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-p1",
    )
    .unwrap();
    let win_p2 = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-p2",
    )
    .unwrap();
    drag_between(
        &mut visual,
        win_p2.center(),
        gpui::point(win_p1.center().x, win_p1.top() + px(2.)),
    );
    wait_until(&mut visual, "win-pc reorderPinned RPC", |_| {
        fake.action_requests_for("win-pc").iter().any(|req| {
            req["type"] == "reorderPinned"
                && req["order"].as_array().is_some_and(|arr| {
                    arr.len() == 3
                        && arr[0]["id"] == "wtab-p2"
                        && arr[1]["id"] == "wtab-p1"
                        && arr[2]["id"] == "wm-pin"
                })
        })
    });

    // 3. Same-host remote mission linking (win-pc wm-1 onto middle of wtab-chat) sends linkMission on win-pc.
    fake.clear_action_requests();
    let win_mission =
        bounds_of(&mut visual, "SIDEBAR_ROW all-hosts-row-remote:win-pc:wm-1").unwrap();
    let win_chat = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-chat",
    )
    .unwrap();
    drag_between(&mut visual, win_mission.center(), win_chat.center());
    wait_until(&mut visual, "win-pc linkMission RPC", |_| {
        fake.action_requests_for("win-pc").iter().any(|req| {
            req["type"] == "linkMission" && req["mission"] == "wm-1" && req["session"] == "ws-chat"
        })
    });

    // 4. Remote split-tab drop opens LinkPicker without mutating: Escape cancels with 0 RPCs,
    //    and selecting the second chat links to ws-split-b.
    fake.clear_action_requests();
    let win_mission =
        bounds_of(&mut visual, "SIDEBAR_ROW all-hosts-row-remote:win-pc:wm-1").unwrap();
    let win_split = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-split",
    )
    .unwrap();
    drag_between(&mut visual, win_mission.center(), win_split.center());
    window
        .read_with(&visual, |root, cx| {
            assert!(
                root.sidebar.read(cx).link_picker().is_some(),
                "dropping a remote mission on a split tab must open LinkPicker"
            );
        })
        .unwrap();
    assert!(
        fake.action_requests_for("win-pc").is_empty(),
        "opening LinkPicker on split drop must not send move/linkMission before selection"
    );
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(root.sidebar.read(cx).link_picker().is_none());
        })
        .unwrap();
    assert!(
        fake.action_requests_for("win-pc").is_empty(),
        "cancelling split LinkPicker must send zero remote RPCs"
    );

    drag_between(&mut visual, win_mission.center(), win_split.center());
    visual.simulate_keystrokes("down enter");
    refresh_and_render(&mut visual);
    wait_until(
        &mut visual,
        "win-pc split second chat linkMission RPC",
        |_| {
            fake.action_requests_for("win-pc").iter().any(|req| {
                req["type"] == "linkMission"
                    && req["mission"] == "wm-1"
                    && req["session"] == "ws-split-b"
            })
        },
    );

    // 4b. If a remote overview moves the split tab to another project (or removes the chosen
    //     session) while the LinkPicker is open, selecting aborts with zero Move/LinkMission RPCs
    //     and reports `ui.target_tab_moved_or_unavailable`.
    let original_win_ov = clients.read_with(&visual, |c, _| c.overviews["win-pc"].clone());
    // First place wtab-split in proj-b, open LinkPicker, then move wtab-split to Recents (None) while open.
    let mut split_in_beta = original_win_ov.clone();
    split_in_beta
        .tabs
        .iter_mut()
        .find(|t| t.id == "wtab-split")
        .unwrap()
        .project = Some("proj-b".into());
    clients.update(&mut visual, |c, cx| {
        c.overviews.insert("win-pc".into(), split_in_beta.clone());
        cx.notify();
    });
    refresh_and_render(&mut visual);
    fake.clear_action_requests();
    let win_mission =
        bounds_of(&mut visual, "SIDEBAR_ROW all-hosts-row-remote:win-pc:wm-1").unwrap();
    let win_split = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-split",
    )
    .unwrap();
    drag_between(&mut visual, win_mission.center(), win_split.center());
    window
        .read_with(&visual, |root, cx| {
            assert!(root.sidebar.read(cx).link_picker().is_some());
        })
        .unwrap();
    // Remote overview moves wtab-split from proj-b into Recents (None) while picker stays open.
    clients.update(&mut visual, |c, cx| {
        c.overviews.insert("win-pc".into(), original_win_ov.clone());
        cx.notify();
    });
    visual.simulate_keystrokes("down enter");
    refresh_and_render(&mut visual);
    assert!(
        fake.action_requests_for("win-pc").is_empty(),
        "selecting from split LinkPicker after target tab moved project must send zero Move/LinkMission RPCs"
    );
    window
        .read_with(&visual, |root, _| {
            assert_eq!(
                root.toasts.active().map(|toast| toast.message.as_ref()),
                Some(crate::i18n::text("ui.target_tab_moved_or_unavailable"))
            );
        })
        .unwrap();
    // Also verify abort when the chosen session leaves the split tab while LinkPicker is open.
    fake.clear_action_requests();
    let win_mission =
        bounds_of(&mut visual, "SIDEBAR_ROW all-hosts-row-remote:win-pc:wm-1").unwrap();
    let win_split = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-split",
    )
    .unwrap();
    drag_between(&mut visual, win_mission.center(), win_split.center());
    let mut split_missing_b = original_win_ov.clone();
    split_missing_b
        .tabs
        .iter_mut()
        .find(|t| t.id == "wtab-split")
        .unwrap()
        .panes = Pane::Leaf {
        session: Some("ws-split-a".into()),
    };
    clients.update(&mut visual, |c, cx| {
        c.overviews.insert("win-pc".into(), split_missing_b);
        cx.notify();
    });
    visual.simulate_keystrokes("down enter");
    refresh_and_render(&mut visual);
    assert!(
        fake.action_requests_for("win-pc").is_empty(),
        "selecting a session that left the split tab while LinkPicker was open must send zero RPCs"
    );
    // Restore clean win-pc overview before step 5.
    clients.update(&mut visual, |c, cx| {
        c.overviews.insert("win-pc".into(), original_win_ov);
        cx.notify();
    });
    refresh_and_render(&mut visual);

    // 5. Pinned cross-project remote link excludes the still-pinned mission from Move.order
    //    and then dispatches LinkMission.
    fake.clear_action_requests();
    let win_pinned_mission = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wm-pin",
    )
    .unwrap();
    let win_b1 = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-b1",
    )
    .unwrap();
    drag_between(&mut visual, win_pinned_mission.center(), win_b1.center());
    wait_until(
        &mut visual,
        "win-pc pinned cross-project move + link",
        |_| {
            let reqs = fake.action_requests_for("win-pc");
            reqs.iter().any(|r| r["type"] == "move")
                && reqs.iter().any(|r| r["type"] == "linkMission")
        },
    );
    let reqs = fake.action_requests_for("win-pc");
    let move_pos = reqs.iter().position(|r| r["type"] == "move").unwrap();
    let link_pos = reqs
        .iter()
        .position(|r| r["type"] == "linkMission")
        .unwrap();
    assert!(move_pos < link_pos, "move must precede linkMission");
    let move_req = &reqs[move_pos];
    assert_eq!(move_req["target"]["id"], "wm-pin");
    assert_eq!(move_req["project"], "proj-b");
    let order_ids: Vec<&str> = move_req["order"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert_eq!(
        order_ids,
        vec!["wtab-b1", "wtab-b2"],
        "pinned mission must be absent from Move.order (only unpinned destination IDs)"
    );
    assert_eq!(reqs[link_pos]["mission"], "wm-pin");
    assert_eq!(reqs[link_pos]["session"], "ws-b1");

    // 6. Never-opened host missing the final capability (has move/pin/unlinkMission but lacks
    //    linkMission and reorderPinned): discovery runs, full feature check fails BEFORE any write.
    fake.clear_action_requests();
    fake.set_features(&["move", "pin", "unlinkMission"]);
    let studio_mission = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:mac-studio:sm-a",
    )
    .unwrap();
    let studio_b = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:mac-studio:stab-b",
    )
    .unwrap();
    drag_between(&mut visual, studio_mission.center(), studio_b.center());
    wait_until(
        &mut visual,
        "mac-studio discover before capability reject",
        |_| {
            fake.action_requests_for("mac-studio")
                .iter()
                .any(|req| req["type"] == "overview")
        },
    );
    refresh_and_render(&mut visual);
    let studio_reqs = fake.action_requests_for("mac-studio");
    assert!(
        !studio_reqs
            .iter()
            .any(|req| matches!(req["type"].as_str(), Some("move" | "linkMission"))),
        "host missing linkMission must send ZERO move/linkMission mutations, got {studio_reqs:?}"
    );
    // Re-test reorderPinned check on a never-opened host missing reorderPinned (reset capabilities first).
    clients.update(&mut visual, |c, cx| {
        c.invalidate_capabilities("mac-studio");
        cx.notify();
    });
    fake.clear_action_requests();
    let studio_mission = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:mac-studio:sm-a",
    )
    .unwrap();
    let studio_p1 = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:mac-studio:stab-p1",
    )
    .unwrap();
    drag_between(
        &mut visual,
        studio_mission.center(),
        gpui::point(studio_p1.center().x, studio_p1.top() + px(2.)),
    );
    wait_until(
        &mut visual,
        "mac-studio discover before reorderPinned reject",
        |_| {
            fake.action_requests_for("mac-studio")
                .iter()
                .any(|req| req["type"] == "overview")
        },
    );
    refresh_and_render(&mut visual);
    let studio_reqs = fake.action_requests_for("mac-studio");
    assert!(
        !studio_reqs.iter().any(|req| matches!(
            req["type"].as_str(),
            Some("unlinkMission" | "pin" | "reorderPinned")
        )),
        "host missing reorderPinned must send ZERO unlink/pin/reorderPinned mutations, got {studio_reqs:?}"
    );
}

#[test]
fn all_hosts_settings_preview_shows_real_zero_count_local_instead_of_sample() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let mut turned_off = make_computer(
        "turned-off-pc",
        "Turned Off PC",
        "windows",
        true,
        false,
        Some("192.168.1.22:4800"),
        None,
    );
    mark_turned_off(&mut turned_off);
    fake.set_computers(vec![self_comp, turned_off]);
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    // Local has 0 matching rows and all paired remotes are turned off (or excluded via HostScope).
    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-preview-empty");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "turned-off-pc"]);
    clients.update(&mut visual, |c, cx| {
        c.connections
            .insert("turned-off-pc".into(), Connection::TurnedOff);
        cx.notify();
    });

    window
        .update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(
                crate::surfaces::settings::page::SettingsPane::Sidebar,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let all_hosts_row = visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:all-hosts")
        .expect("All Hosts settings row");
    visual.simulate_click(all_hosts_row.center(), Default::default());
    refresh_and_render(&mut visual);

    assert!(
        bounds_of(
            &mut visual,
            format!("SETTINGS_PREVIEW_HOST:{LOCAL_HOST_COLLAPSE_KEY}")
        )
        .is_some(),
        "Settings preview must render actual local zero-count host when paired computers exist"
    );
    assert!(
        bounds_of(
            &mut visual,
            format!("SETTINGS_PREVIEW_HOST_DOT:{LOCAL_HOST_COLLAPSE_KEY}")
        )
        .is_some(),
        "Settings preview must render inline status dot beside local host name"
    );
    assert!(
        visual
            .debug_bounds("SETTINGS_PREVIEW_HOST:sample-win-pc")
            .is_none(),
        "Settings preview must NOT substitute fake sample computers when paired computers exist"
    );
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_HOST:sample-mac-studio")
        .is_none());
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_HOST_OFFLINE:sample-linux-dev")
        .is_none());
}

#[test]
fn all_hosts_launcher_host_picker_visibility_and_scale() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    {
        let core = store.read_with(&cx, |store, _| store.test_core.clone());
        runner_daemon::db::mark_onboarding_completed(&core.db).unwrap();
    }

    let (loc_run, _, _, _, _) = seed_local_workspace(&store, &mut cx);
    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.10:4800"),
        Some("relay-win"),
    );
    let mac_studio = make_computer(
        "mac-studio",
        "Mac Studio",
        "macos",
        true,
        true,
        Some("192.168.1.11:4800"),
        None,
    );
    let linux_offline = make_computer(
        "linux-dev",
        "Linux Dev",
        "linux",
        true,
        false,
        Some("192.168.1.12:4800"),
        None,
    );
    let mut turned_off = make_computer(
        "turned-off",
        "Turned Off PC",
        "windows",
        true,
        false,
        Some("192.168.1.13:4800"),
        None,
    );
    mark_turned_off(&mut turned_off);
    let phone = make_computer("phone-ios", "Jason iPhone", "ios", true, true, None, None);

    fake.set_computers(vec![
        self_comp.clone(),
        win_pc.clone(),
        mac_studio.clone(),
        linux_offline.clone(),
        turned_off.clone(),
        phone.clone(),
    ]);
    fake.set_per_computer_overview("win-pc", empty_overview());
    fake.set_per_computer_overview("mac-studio", empty_overview());
    fake.set_computer_offline("linux-dev");
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-launcher-vis");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(
        &mut visual,
        &clients,
        &[
            "self",
            "win-pc",
            "mac-studio",
            "linux-dev",
            "turned-off",
            "phone-ios",
        ],
    );

    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), empty_overview());
        c.connections
            .insert("mac-studio".into(), Connection::Connected);
        c.overviews.insert("mac-studio".into(), empty_overview());
        c.connections
            .insert("linux-dev".into(), Connection::Offline);
        c.connections
            .insert("turned-off".into(), Connection::TurnedOff);
        cx.notify();
    });
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer":"win-pc", "route":"lan", "ms":4}),
    );
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer":"mac-studio", "route":"relay", "ms":240}),
    );
    wait_until(&mut visual, "win-pc and mac-studio latencies", |v| {
        clients.read_with(v, |c, _| {
            c.latency("win-pc") == Some(4) && c.link_quality("mac-studio") == LinkQuality::Slow
        })
    });

    // 1. Projects & Active views must omit LAUNCHER_HOST_CHIP on new-tab launcher.
    window
        .update(&mut visual, |root, window, cx| {
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("START_SURFACE").is_some(),
        "new-tab launcher should be open on Projects"
    );
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_CHIP").is_none(),
        "Projects view must omit LAUNCHER_HOST_CHIP"
    );

    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_CHIP").is_none(),
        "Active view must omit LAUNCHER_HOST_CHIP"
    );

    // 2. Single-host remote window must also omit LAUNCHER_HOST_CHIP.
    window
        .update(&mut visual, |root, window, cx| {
            root.visit_computer(win_pc.clone(), window, cx);
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_CHIP").is_none(),
        "single-host remote window must omit LAUNCHER_HOST_CHIP"
    );

    // 3. All Hosts view with >= 1 online paired computer shows LAUNCHER_HOST_CHIP on new-tab
    //    launcher, and omits it on split-pane launchers (EMPTY_PANE_START).
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx);
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let chip = visual
        .debug_bounds("LAUNCHER_HOST_CHIP")
        .expect("All Hosts new-tab launcher must show LAUNCHER_HOST_CHIP");
    let search = visual
        .debug_bounds("LAUNCHER_SEARCH")
        .expect("LAUNCHER_SEARCH");
    assert!(
        chip.right() <= search.right() + px(0.5) && chip.left() >= search.left() - px(0.5),
        "Host chip must anchor inside right edge of LAUNCHER_SEARCH: chip={chip:?}, search={search:?}"
    );

    // 2-4 online hosts (This Mac + Win PC + Mac Studio = 3): simple list without filter input;
    // offline, turned-off, and phone computers are omitted.
    visual.simulate_click(chip.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("LAUNCHER_HOST_PICKER").is_some());
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_FILTER").is_none(),
        "2-4 online hosts must use a simple list without a filter input"
    );
    assert!(bounds_of(
        &mut visual,
        format!("LAUNCHER_HOST_OPTION:{LOCAL_HOST_COLLAPSE_KEY}")
    )
    .is_some());
    assert!(visual.debug_bounds("LAUNCHER_HOST_OPTION:win-pc").is_some());
    assert!(visual
        .debug_bounds("LAUNCHER_HOST_OPTION:mac-studio")
        .is_some());
    assert!(visual
        .debug_bounds("LAUNCHER_HOST_OPTION:linux-dev")
        .is_none());
    assert!(visual
        .debug_bounds("LAUNCHER_HOST_OPTION:turned-off")
        .is_none());
    assert!(visual
        .debug_bounds("LAUNCHER_HOST_OPTION:phone-ios")
        .is_none());

    // Esc closes the popover cleanly.
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("LAUNCHER_HOST_PICKER").is_none());

    // 4. >= 5 online hosts (This Mac + 5 paired online = 6): shows auto-focused filter input
    //    and +1 more footer indicator, and filters live by name/route.
    let extra_1 = make_computer(
        "gpu-rig",
        "GPU Rig",
        "linux",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    let extra_2 = make_computer(
        "ci-mac",
        "CI Mini",
        "macos",
        true,
        true,
        Some("192.168.1.21:4800"),
        None,
    );
    let extra_3 = make_computer(
        "edge-box",
        "Edge Box",
        "linux",
        true,
        true,
        None,
        Some("relay-edge"),
    );
    fake.set_computers(vec![
        self_comp,
        win_pc,
        mac_studio,
        extra_1,
        extra_2,
        extra_3,
        linux_offline,
        turned_off,
        phone,
    ]);
    clients.update(&mut visual, |c, cx| c.refresh(cx));
    wait_for_computers(
        &mut visual,
        &clients,
        &[
            "self",
            "win-pc",
            "mac-studio",
            "gpu-rig",
            "ci-mac",
            "edge-box",
            "linux-dev",
            "turned-off",
            "phone-ios",
        ],
    );
    clients.update(&mut visual, |c, cx| {
        for id in ["win-pc", "mac-studio", "gpu-rig", "ci-mac", "edge-box"] {
            c.connections.insert(id.into(), Connection::Connected);
            c.overviews.insert(id.into(), empty_overview());
        }
        c.connections
            .insert("linux-dev".into(), Connection::Offline);
        c.connections
            .insert("turned-off".into(), Connection::TurnedOff);
        cx.notify();
    });
    for (id, route, rtt) in [
        ("win-pc", "lan", 4),
        ("mac-studio", "relay", 240),
        ("gpu-rig", "tailscale", 12),
        ("ci-mac", "lan", 3),
        ("edge-box", "relay", 180),
    ] {
        fake.emit(
            "remote/latency",
            serde_json::json!({"computer": id, "route": route, "ms": rtt}),
        );
    }
    wait_until(&mut visual, "6 online host latencies", |v| {
        clients.read_with(v, |c, _| c.latency("edge-box") == Some(180))
    });
    refresh_and_render(&mut visual);

    let chip = visual
        .debug_bounds("LAUNCHER_HOST_CHIP")
        .expect("Host chip with 6 online hosts");
    visual.simulate_click(chip.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_FILTER").is_some(),
        ">= 5 online hosts must render the searchable filter box"
    );
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_PICKER_MORE").is_some(),
        "6 online hosts must display +1 more footer indicator"
    );

    // Filter by route/name narrows results immediately.
    visual.simulate_input("gpu");
    refresh_and_render(&mut visual);
    assert!(visual
        .debug_bounds("LAUNCHER_HOST_OPTION:gpu-rig")
        .is_some());
    assert!(visual.debug_bounds("LAUNCHER_HOST_OPTION:win-pc").is_none());
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("LAUNCHER_HOST_PICKER").is_none());

    // 5. Split-pane launcher (EMPTY_PANE_START) in All Hosts must omit LAUNCHER_HOST_CHIP.
    window
        .update(&mut visual, |root, window, cx| {
            root.close_launcher_page(window, cx);
            root.tabs.activate(&loc_run);
            root.set_route(AppRoute::Chat, cx);
            root.split_pane_right(&crate::SplitPaneRight, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("EMPTY_PANE_START").is_some(),
        "split pane should render EMPTY_PANE_START"
    );
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_CHIP").is_none(),
        "split-pane launcher must omit LAUNCHER_HOST_CHIP"
    );

    // 6. All Hosts with 0 online paired computers omits LAUNCHER_HOST_CHIP on local launcher.
    clients.update(&mut visual, |c, cx| {
        for id in ["win-pc", "mac-studio", "gpu-rig", "ci-mac", "edge-box"] {
            c.connections.insert(id.into(), Connection::Offline);
        }
        cx.notify();
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_CHIP").is_none(),
        "All Hosts with 0 online paired computers must omit LAUNCHER_HOST_CHIP"
    );
}

#[test]
fn all_hosts_launcher_host_switch_steps_goal_draft_and_tab_ring() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.set_features(&[
        "catalog",
        "folders",
        "startChat",
        "startShell",
        "layout",
        "startMission",
    ]);
    {
        let core = store.read_with(&cx, |store, _| store.test_core.clone());
        runner_daemon::db::mark_onboarding_completed(&core.db).unwrap();
    }

    let (loc_run, _, _, _, _) = seed_local_workspace(&store, &mut cx);
    store.update(&mut cx, |s, cx| {
        s.refresh_roles_inner();
        s.refresh_crews_inner();
        cx.notify();
    });
    let repo_dir = temp.path().join("local-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "test@runner.local"][..],
        &["config", "user.name", "Runner Test"][..],
        &["commit", "--allow-empty", "-q", "-m", "init"][..],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .status()
            .expect("git command");
        assert!(status.success(), "git {args:?} failed");
    }
    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.10:4800"),
        Some("relay-win"),
    );
    let mut win_ov = empty_overview();
    win_ov.sessions.insert(
        "ws-run".into(),
        make_remote_session("Win Running", SessionKind::Chat, Status::Working, None),
    );
    win_ov.tabs.push(make_remote_tab(
        "wtab-run",
        "Win Running",
        "ws-run",
        None,
        false,
    ));

    fake.set_computers(vec![self_comp, win_pc]);
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-launcher-switch");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);

    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        cx.notify();
    });
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer":"win-pc", "route":"relay", "ms":260}),
    );
    wait_until(&mut visual, "win-pc slow link quality", |v| {
        clients.read_with(v, |c, _| c.link_quality("win-pc") == LinkQuality::Slow)
    });

    // Enter All Hosts viewing local running tab, capture local footer tint, open new tab.
    window
        .update(&mut visual, |root, window, cx| {
            root.tabs.activate(&loc_run);
            root.set_route(AppRoute::Chat, cx);
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let local_host_btn_fill = recorded_fill("SIDEBAR_HOST_BUTTON");

    window
        .update(&mut visual, |root, window, cx| {
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("LAUNCHER_HOST_CHIP").is_some());
    let local_hdr = bounds_of(
        &mut visual,
        format!("ALL_HOSTS_HEADER:{LOCAL_HOST_COLLAPSE_KEY}"),
    )
    .expect("local host header");
    let win_hdr = visual
        .debug_bounds("ALL_HOSTS_HEADER:win-pc")
        .expect("Win PC header");
    let launcher_tab_local = visual
        .debug_bounds("SIDEBAR_LAUNCHER_TAB")
        .expect("dashed New tab under This Mac");
    assert!(
        launcher_tab_local.top() >= local_hdr.bottom() - px(1.)
            && launcher_tab_local.bottom() <= win_hdr.top() + px(1.),
        "initial dashed New tab must appear under This Mac"
    );

    // Open inline New worktree form on This Mac first so we also verify host switching resets it.
    let repo_cwd = repo_dir.to_string_lossy().into_owned();
    window
        .update(&mut visual, |root, _, cx| {
            let target = root.front_page_client(cx).target;
            let page = root
                .launchers
                .page(&target)
                .expect("local launcher")
                .clone();
            page.update(cx, |launcher, cx| {
                launcher.set_cwd_for_test(&repo_cwd, cx);
            });
        })
        .unwrap();
    wait_until(&mut visual, "local git checkout trigger", |visual| {
        refresh_and_render(visual);
        visual.debug_bounds("LAUNCHER_CHECKOUT").is_some()
    });
    let checkout_btn = visual.debug_bounds("LAUNCHER_CHECKOUT").unwrap();
    visual.simulate_click(checkout_btn.center(), Default::default());
    wait_until(
        &mut visual,
        "New worktree option in checkout picker",
        |visual| {
            refresh_and_render(visual);
            visual
                .debug_bounds("LAUNCHER_CHECKOUT_NEW_WORKTREE")
                .is_some()
        },
    );
    let new_wt_opt = visual
        .debug_bounds("LAUNCHER_CHECKOUT_NEW_WORKTREE")
        .unwrap();
    visual.simulate_click(new_wt_opt.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_NEW_WORKTREE").is_some(),
        "inline New worktree form should be open before switching host"
    );
    // Return focus to Search before testing Tab -> Host -> Shift+Tab -> Tab -> Enter.
    window
        .update(&mut visual, |root, window, cx| {
            let target = root.front_page_client(cx).target;
            if let Some(page) = root.launchers.page(&target).cloned() {
                page.update(cx, |launcher, cx| launcher.focus(window, cx));
            }
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // 1. Tab from Search lands on Host chip, Shift+Tab returns to Search, Tab + Enter opens
    //    popover, Down + Enter switches live from This Mac to Win PC.
    let win_catalog = || {
        serde_json::json!({
            "roles": [{
                "id": "win-role",
                "name": "Win Coder",
                "handle": "win-coder",
                "runtime": "codex",
                "model": null,
                "effort": null,
                "speed": null
            }],
            "runtimes": [{
                "name": "codex",
                "label": "Win Codex",
                "available": true,
                "nativeFork": true,
                "defaultModel": null,
                "defaultEffort": null,
                "models": [],
                "efforts": [],
                "speeds": ["standard", "fast"]
            }],
            "accounts": [{"id": "win-account", "name": "Win account"}],
            "activeAccount": "win-account",
            "crews": [{
                "id": "win-crew",
                "name": "Win Trio",
                "slots": [{"handle": "coder", "role": "win-role", "lead": true}]
            }],
            "projects": [{"id": "win-proj", "name": "Win Repo", "path": "C:\\work"}],
            "recentFolders": ["C:\\work"]
        })
    };
    fake.queue_result("catalog", Ok(win_catalog()));

    visual.simulate_keystrokes("tab");
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("shift-tab");
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("tab");
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("enter");
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_PICKER").is_some(),
        "Enter on Tab-focused LAUNCHER_HOST_CHIP must open the Host popover"
    );

    // Move selection from This Mac (index 0) to Win PC (index 1) and press Enter.
    visual.simulate_keystrokes("down enter");
    wait_until(&mut visual, "launcher switched to Win PC", |visual| {
        window
            .read_with(visual, |root, cx| {
                root.front_page_client(cx).target.computer_id() == Some("win-pc")
            })
            .unwrap()
    });
    refresh_and_render(&mut visual);

    // Dashed New tab row moved under Win PC, inline New worktree form reset, footer mirrored
    // Win PC's Slow tint, and sidebar stayed on All Hosts.
    assert!(
        visual.debug_bounds("LAUNCHER_NEW_WORKTREE").is_none(),
        "switching host must reset any open inline New worktree form"
    );
    let win_hdr = visual.debug_bounds("ALL_HOSTS_HEADER:win-pc").unwrap();
    let launcher_tab_win = visual
        .debug_bounds("SIDEBAR_LAUNCHER_TAB")
        .expect("dashed New tab under Win PC");
    assert!(
        launcher_tab_win.top() >= win_hdr.bottom() - px(1.),
        "switching host must move dashed New tab row directly under Win PC"
    );
    assert_eq!(
        recorded_fill("SIDEBAR_HOST_BUTTON"),
        local_host_btn_fill,
        "switching launcher host in All Hosts keeps footer host button calm and untinted"
    );
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();

    // 2. Switching host on Step::Roles stays on Step::Roles on the target host.
    window
        .update(&mut visual, |root, window, cx| {
            root.switch_all_hosts_launcher_host(
                AllHostsKey::Local,
                crate::surfaces::start_chat::launcher::Step::Roles(None),
                String::new(),
                None,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    fake.queue_result("catalog", Ok(win_catalog()));
    let roles_chip = visual
        .debug_bounds("LAUNCHER_HOST_CHIP")
        .expect("Host chip on Roles step");
    visual.simulate_click(roles_chip.center(), Default::default());
    refresh_and_render(&mut visual);
    let win_opt = visual.debug_bounds("LAUNCHER_HOST_OPTION:win-pc").unwrap();
    visual.simulate_click(win_opt.center(), Default::default());
    wait_until(&mut visual, "Roles step preserved on Win PC", |visual| {
        window
            .read_with(visual, |root, cx| {
                let target = root.front_page_client(cx).target;
                target.computer_id() == Some("win-pc")
                    && root.launchers.page(&target).is_some_and(|l| {
                        l.read(cx).step_for_test()
                            == &crate::surfaces::start_chat::launcher::Step::Roles(None)
                    })
            })
            .unwrap()
    });

    // 3. Switching host on Step::Goal(Some(crew)) preserves typed goal draft and lands on Crews
    //    on the target host (and Goal shows LAUNCHER_HOST_CHIP in top-right + LAUNCHER_GOAL_HINT at bottom).
    window
        .update(&mut visual, |root, window, cx| {
            root.switch_all_hosts_launcher_host(
                AllHostsKey::Local,
                crate::surfaces::start_chat::launcher::Step::Start,
                String::new(),
                None,
                window,
                cx,
            );
            root.open_mission_launcher(
                Some("crew-ah".into()),
                runner_core::protocol::project::ProjectScope::Root,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let goal_box = visual
        .debug_bounds("LAUNCHER_GOAL")
        .expect("LAUNCHER_GOAL on local crew");
    let goal_chip = visual
        .debug_bounds("LAUNCHER_HOST_CHIP")
        .expect("Host chip in LAUNCHER_GOAL header");
    assert!(
        goal_chip.right() <= goal_box.right() + px(0.5)
            && goal_chip.top() >= goal_box.top() - px(0.5),
        "Host chip must sit inside LAUNCHER_GOAL header: chip={goal_chip:?}, goal={goal_box:?}"
    );
    assert!(
        visual.debug_bounds("LAUNCHER_GOAL_HINT").is_some(),
        "LAUNCHER_GOAL must render the bottom goal-shared hint when Host chip is shown"
    );

    // Type a mission goal draft, then switch host to Win PC via the Host chip popover.
    visual.simulate_input("Ship 1665");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            let target = root.front_page_client(cx).target;
            let launcher = root.launchers.page(&target).expect("local Goal launcher");
            assert_eq!(launcher.read(cx).goal_text_for_test(cx), "Ship 1665");
        })
        .unwrap();
    for _ in 0..3 {
        fake.queue_result("catalog", Ok(win_catalog()));
    }
    let goal_chip = visual.debug_bounds("LAUNCHER_HOST_CHIP").unwrap();
    visual.simulate_click(goal_chip.center(), Default::default());
    refresh_and_render(&mut visual);
    let win_opt = visual
        .debug_bounds("LAUNCHER_HOST_OPTION:win-pc")
        .expect("Win PC option in Goal host popover");
    visual.simulate_click(win_opt.center(), Default::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        visual.run_until_parked();
        let state = window
            .read_with(&visual, |root, cx| {
                let target = root.front_page_client(cx).target;
                let page_info = root.launchers.page(&target).map(|l| {
                    let l = l.read(cx);
                    (
                        l.step_for_test().clone(),
                        l.goal_text_for_test(cx),
                        l.crews_loaded_for_test(),
                        l.loading_for_test(),
                        l.error_for_test().map(str::to_owned),
                        l.has_new_worktree_for_test(),
                    )
                });
                (target.computer_id().map(str::to_owned), page_info)
            })
            .unwrap();
        if state.0.as_deref() == Some("win-pc")
            && state
                .1
                .as_ref()
                .is_some_and(|(step, goal, crews, _, _, wt)| {
                    step == &crate::surfaces::start_chat::launcher::Step::Crews
                        && goal == "Ship 1665"
                        && *crews
                        && !*wt
                })
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for Goal switch to Win PC Crews: state={state:?}"
        );
        std::thread::yield_now();
    }
    refresh_and_render(&mut visual);

    // Pressing Enter picks Win Trio crew and opens Goal with the preserved draft text intact!
    visual.simulate_keystrokes("enter");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            let target = root.front_page_client(cx).target;
            let launcher = root.launchers.page(&target).expect("Win PC launcher");
            assert_eq!(
                launcher.read(cx).step_for_test(),
                &crate::surfaces::start_chat::launcher::Step::Goal(Some("win-crew".into()))
            );
            assert_eq!(
                launcher.read(cx).goal_text_for_test(cx),
                "Ship 1665",
                "picking a crew on the new host must retain the typed goal draft"
            );
        })
        .unwrap();

    // 4. Switching from Empty mission (Step::Goal(None)) on This Mac to Win PC falls back to
    //    Step::Crews (since remote hosts don't offer empty missions) while preserving draft text.
    window
        .update(&mut visual, |root, window, cx| {
            root.switch_all_hosts_launcher_host(
                AllHostsKey::Local,
                crate::surfaces::start_chat::launcher::Step::Goal(None),
                "Empty draft".into(),
                None,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    fake.queue_result("catalog", Ok(win_catalog()));
    let goal_chip = visual.debug_bounds("LAUNCHER_HOST_CHIP").unwrap();
    visual.simulate_click(goal_chip.center(), Default::default());
    refresh_and_render(&mut visual);
    let win_opt = visual.debug_bounds("LAUNCHER_HOST_OPTION:win-pc").unwrap();
    visual.simulate_click(win_opt.center(), Default::default());
    wait_until(
        &mut visual,
        "Empty mission fallback to remote Crews",
        |visual| {
            window
                .read_with(visual, |root, cx| {
                    let target = root.front_page_client(cx).target;
                    target.computer_id() == Some("win-pc")
                        && root.launchers.page(&target).is_some_and(|l| {
                            l.read(cx).step_for_test()
                                == &crate::surfaces::start_chat::launcher::Step::Crews
                                && l.read(cx).goal_text_for_test(cx) == "Empty draft"
                        })
                })
                .unwrap()
        },
    );

    // 5. Switching to an older host lacking `startMission` falls back from Crews to Start.
    fake.without_features(&["startMission"]);
    clients.update(&mut visual, |c, cx| {
        c.invalidate_capabilities("win-pc");
        cx.notify();
    });
    for _ in 0..3 {
        fake.queue_result("catalog", Ok(win_catalog()));
    }
    window
        .update(&mut visual, |root, window, cx| {
            root.switch_all_hosts_launcher_host(
                AllHostsKey::Local,
                crate::surfaces::start_chat::launcher::Step::Crews,
                String::new(),
                None,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let chip = visual.debug_bounds("LAUNCHER_HOST_CHIP").unwrap();
    visual.simulate_click(chip.center(), Default::default());
    refresh_and_render(&mut visual);
    let win_opt = visual.debug_bounds("LAUNCHER_HOST_OPTION:win-pc").unwrap();
    visual.simulate_click(win_opt.center(), Default::default());
    wait_until(
        &mut visual,
        "Crews fallback to Start on older host",
        |visual| {
            window
                .read_with(visual, |root, cx| {
                    let target = root.front_page_client(cx).target;
                    target.computer_id() == Some("win-pc")
                        && root.launchers.page(&target).is_some_and(|l| {
                            l.read(cx).step_for_test()
                                == &crate::surfaces::start_chat::launcher::Step::Start
                        })
                })
                .unwrap()
        },
    );

    // 6. Pressing Esc on the switched Start launcher cancels back to originating local tab while
    //    staying in All Hosts!
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.all_hosts_mode,
                "cancelling launcher must stay in All Hosts"
            );
            assert!(
                root.remote_client.is_local(),
                "cancelling switched launcher must return to originating local host"
            );
            assert_eq!(root.route, AppRoute::Chat);
            assert_eq!(root.tabs.active_tab_id(), Some(loc_run.as_str()));
        })
        .unwrap();
}

#[test]
fn all_hosts_launcher_host_picker_edge_cases_and_guards() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.set_features(&[
        "catalog",
        "folders",
        "startChat",
        "startShell",
        "layout",
        "startMission",
    ]);
    {
        let core = store.read_with(&cx, |store, _| store.test_core.clone());
        runner_daemon::db::mark_onboarding_completed(&core.db).unwrap();
    }

    let (loc_run, _, _, _, _) = seed_local_workspace(&store, &mut cx);
    {
        let core = store.read_with(&cx, |store, _| store.test_core.clone());
        let conn = core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('crew-long', 'SuperLongUnbrokenCrewNameThatWouldOtherwisePushTheHostChipOutsideTheGoalCardHeaderBoundary', '2026-12-20T00:00:00Z', '2026-12-20T00:00:00Z');
             INSERT INTO slots (id, crew_id, role_id, slot_handle, position, lead, added_at)
             VALUES ('slot-long', 'crew-long', 'role-ah', 'coder', 0, 1, '2026-12-20T00:00:00Z');",
        )
        .unwrap();
    }
    store.update(&mut cx, |s, cx| {
        s.refresh_roles_inner();
        s.refresh_crews_inner();
        cx.notify();
    });

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.10:4800"),
        Some("relay-win"),
    );
    let mac_studio = make_computer(
        "mac-studio",
        "Mac Studio",
        "macos",
        true,
        true,
        Some("192.168.1.11:4800"),
        None,
    );
    let gpu_rig = make_computer(
        "gpu-rig",
        "GPU Rig",
        "linux",
        true,
        true,
        Some("192.168.1.12:4800"),
        None,
    );
    let ci_mac = make_computer(
        "ci-mac",
        "CI Mini",
        "macos",
        true,
        true,
        Some("192.168.1.13:4800"),
        None,
    );
    let edge_box = make_computer(
        "edge-box",
        "Edge Box",
        "linux",
        true,
        true,
        None,
        Some("relay-edge"),
    );

    let mut win_ov = empty_overview();
    win_ov.sessions.insert(
        "ws-run".into(),
        make_remote_session("Win Running", SessionKind::Chat, Status::Working, None),
    );
    win_ov.tabs.push(make_remote_tab(
        "wtab-run",
        "Win Running",
        "ws-run",
        None,
        false,
    ));

    let mut studio_ov = empty_overview();
    studio_ov.sessions.insert(
        "ms-run".into(),
        make_remote_session("Studio Running", SessionKind::Chat, Status::Working, None),
    );
    studio_ov.tabs.push(make_remote_tab(
        "mstab-run",
        "Studio Running",
        "ms-run",
        None,
        false,
    ));

    // Start with ONLY ONE online remote (win-pc) so we can verify scope hiding & offline drop
    // while the launcher is currently targeted on that remote.
    fake.set_computers(vec![self_comp.clone(), win_pc.clone()]);
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-launcher-edges");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov.clone());
        cx.notify();
    });

    window
        .update(&mut visual, |root, window, cx| {
            root.tabs.activate(&loc_run);
            root.set_route(AppRoute::Chat, cx);
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.open_new_tab_for_all_hosts(AllHostsKey::Remote("win-pc".into()), window, cx);
        })
        .unwrap();
    wait_until(&mut visual, "win-pc launcher catalog loaded", |visual| {
        window
            .read_with(visual, |root, cx| {
                let target = root.front_page_client(cx).target;
                target.computer_id() == Some("win-pc")
                    && root
                        .launchers
                        .page(&target)
                        .is_some_and(|l| l.read(cx).catalog_loaded_for_test())
            })
            .unwrap()
    });
    refresh_and_render(&mut visual);

    // 1a. Focus Host chip on remote launcher, then hide win-pc from All Hosts -> chip must
    //     disappear (not bypass HostScope via is_current) and focus must return to Search!
    visual.simulate_keystrokes("tab");
    refresh_and_render(&mut visual);
    let chip_focused = visual.update(|window, cx| {
        let root = window.root::<crate::NativeRoot>().unwrap().unwrap();
        let target = root.read(cx).front_page_client(cx).target;
        root.read(cx)
            .launchers
            .page(&target)
            .is_some_and(|l| l.read(cx).host_chip_focused_for_test(window))
    });
    assert!(
        chip_focused,
        "Tab on remote All Hosts launcher must focus LAUNCHER_HOST_CHIP"
    );

    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .hosts = HostScope::Specific(Vec::new());
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_CHIP").is_none(),
        "hiding the only remote from All Hosts must hide LAUNCHER_HOST_CHIP even on that remote"
    );
    let primary_focused = visual.update(|window, cx| {
        let root = window.root::<crate::NativeRoot>().unwrap().unwrap();
        let target = root.read(cx).front_page_client(cx).target;
        root.read(cx)
            .launchers
            .page(&target)
            .is_some_and(|l| l.read(cx).primary_field_focused_for_test(window, cx))
    });
    assert!(
        primary_focused,
        "focus must return to the primary Search field when the focused Host chip disappears"
    );

    // 1b. Re-enable AllConnected, focus Host chip again, then take win-pc Offline -> chip
    //     disappears and focus returns to Search.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .hosts = HostScope::AllConnected;
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("LAUNCHER_HOST_CHIP").is_some());
    visual.simulate_keystrokes("tab");
    refresh_and_render(&mut visual);
    clients.update(&mut visual, |c, cx| {
        c.invalidate_capabilities("win-pc");
        c.connections.insert("win-pc".into(), Connection::Offline);
        cx.notify();
    });
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_CHIP").is_none(),
        "taking the only remote offline must hide LAUNCHER_HOST_CHIP even when currently remote"
    );
    let primary_focused = visual.update(|window, cx| {
        let root = window.root::<crate::NativeRoot>().unwrap().unwrap();
        let target = root.read(cx).front_page_client(cx).target;
        root.read(cx)
            .launchers
            .page(&target)
            .is_some_and(|l| l.read(cx).primary_field_focused_for_test(window, cx))
    });
    assert!(
        primary_focused,
        "focus must return to Search when the remote goes offline while Host chip was focused"
    );

    // 1c. With 2 online remotes (win-pc + mac-studio) and launcher currently on win-pc,
    //     hiding win-pc via HostScope::Specific(["mac-studio"]) omits win-pc from the popover!
    fake.set_computers(vec![
        self_comp.clone(),
        win_pc.clone(),
        mac_studio.clone(),
        gpu_rig.clone(),
        ci_mac.clone(),
        edge_box.clone(),
    ]);
    fake.set_per_computer_overview("mac-studio", studio_ov.clone());
    fake.set_per_computer_overview("gpu-rig", empty_overview());
    fake.set_per_computer_overview("ci-mac", empty_overview());
    fake.set_per_computer_overview("edge-box", empty_overview());
    clients.update(&mut visual, |c, cx| c.refresh(cx));
    wait_for_computers(
        &mut visual,
        &clients,
        &[
            "self",
            "win-pc",
            "mac-studio",
            "gpu-rig",
            "ci-mac",
            "edge-box",
        ],
    );
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov.clone());
        c.connections
            .insert("mac-studio".into(), Connection::Connected);
        c.overviews.insert("mac-studio".into(), studio_ov.clone());
        for id in ["gpu-rig", "ci-mac", "edge-box"] {
            c.connections.insert(id.into(), Connection::Connected);
            c.overviews.insert(id.into(), empty_overview());
        }
        cx.notify();
    });
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .hosts = HostScope::Specific(vec!["mac-studio".into()]);
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    let chip = visual
        .debug_bounds("LAUNCHER_HOST_CHIP")
        .expect("Host chip remains visible because mac-studio is eligible");
    visual.simulate_click(chip.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_OPTION:win-pc").is_none(),
        "hidden remote win-pc must be excluded from Host popover even when launcher is on win-pc"
    );
    assert!(visual
        .debug_bounds("LAUNCHER_HOST_OPTION:mac-studio")
        .is_some());
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // Restore AllConnected so all 6 hosts are eligible (>= 5 triggers searchable filter box).
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .hosts = HostScope::AllConnected;
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);

    // 2. Delayed remote catalog completion must NOT dismiss an open Host picker or lose
    //    its filter focus and typed filter text!
    window
        .update(&mut visual, |root, window, cx| {
            root.open_new_tab_for_all_hosts(AllHostsKey::Remote("mac-studio".into()), window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "mac-studio capabilities discovered",
        |visual| {
            window
                .read_with(visual, |root, cx| {
                    let target = root.front_page_client(cx).target;
                    root.front_page_client(cx).features_discovered()
                        && root
                            .launchers
                            .page(&target)
                            .is_some_and(|l| l.read(cx).catalog_loaded_for_test())
                })
                .unwrap()
        },
    );
    refresh_and_render(&mut visual);

    // Stage an async gate on a fresh initial host catalog fetch so the Host picker is open and
    // filtered when apply_host_catalog -> load_checkout_state later completes.
    let catalog_gate = window
        .update(&mut visual, |root, window, cx| {
            let target = root.front_page_client(cx).target;
            let computer = root.remote_client.computer().cloned();
            let page = root.launchers.page(&target).unwrap().clone();
            page.update(cx, |launcher, cx| {
                let handle = launcher.stage_catalog_gate_for_test();
                launcher.reload_host_catalog_for_test(computer, window, cx);
                handle
            })
        })
        .unwrap();
    wait_until(&mut visual, "mac-studio catalog reply staged", |_| {
        catalog_gate.is_entered()
    });
    refresh_and_render(&mut visual);
    let chip = visual
        .debug_bounds("LAUNCHER_HOST_CHIP")
        .expect("Host chip while remote catalog is still in flight");
    visual.simulate_click(chip.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("LAUNCHER_HOST_FILTER").is_some());
    visual.simulate_input("gpu");
    refresh_and_render(&mut visual);
    assert!(visual
        .debug_bounds("LAUNCHER_HOST_OPTION:gpu-rig")
        .is_some());
    assert!(visual.debug_bounds("LAUNCHER_HOST_OPTION:win-pc").is_none());

    // Release staged catalog reply and wait for apply_host_catalog + load_checkout_state to complete.
    let catalog_applied = catalog_gate.release();
    wait_until(&mut visual, "delayed mac-studio catalog applied", |_| {
        catalog_applied.is_applied()
    });
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_PICKER").is_some(),
        "delayed remote catalog completion must NOT dismiss the open Host picker"
    );
    assert!(
        visual
            .debug_bounds("LAUNCHER_HOST_OPTION:gpu-rig")
            .is_some(),
        "typed filter text in Host picker must survive delayed catalog completion"
    );
    assert!(
        visual.debug_bounds("LAUNCHER_HOST_OPTION:win-pc").is_none(),
        "filtered-out hosts must stay filtered after delayed catalog completion"
    );
    let filter_focused = visual.update(|window, cx| {
        let root = window.root::<crate::NativeRoot>().unwrap().unwrap();
        let target = root.read(cx).front_page_client(cx).target;
        root.read(cx)
            .launchers
            .page(&target)
            .is_some_and(|l| l.read(cx).host_filter_focused_for_test(window, cx))
    });
    assert!(
        filter_focused,
        "Host picker filter field must retain focus across delayed catalog completion"
    );
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // 3a. Remote-origin cancellation in All Hosts: open wtab-run on win-pc -> open launcher ->
    //     switch launcher to This Mac -> Esc -> restores win-pc wtab-run while staying in All Hosts!
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "wtab-run".into(),
                "ws-run".into(),
                window,
                cx,
            );
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let chip = visual.debug_bounds("LAUNCHER_HOST_CHIP").unwrap();
    visual.simulate_click(chip.center(), Default::default());
    refresh_and_render(&mut visual);
    visual.simulate_input("this");
    refresh_and_render(&mut visual);
    let local_opt = bounds_of(
        &mut visual,
        format!("LAUNCHER_HOST_OPTION:{LOCAL_HOST_COLLAPSE_KEY}"),
    )
    .expect("This Mac option");
    visual.simulate_click(local_opt.center(), Default::default());
    wait_until(&mut visual, "launcher switched to This Mac", |visual| {
        window
            .read_with(visual, |root, _| root.remote_client.is_local())
            .unwrap()
    });
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_mode);
            assert_eq!(
                root.remote_client.computer_id(),
                Some("win-pc"),
                "Esc in All Hosts must restore originating remote computer win-pc"
            );
            assert!(
                matches!(
                    root.remote_client.active_item(),
                    Some(RemoteItem::Tab(id)) if id == "wtab-run"
                ),
                "Esc in All Hosts must restore originating remote item wtab-run"
            );
        })
        .unwrap();

    // 3b. Remote A (win-pc wtab-run) -> open launcher -> switch launcher to This Mac ->
    //     switch sidebar to Projects (all_hosts_mode = false) -> Esc must NOT call
    //     select_remote_item(wtab-run) with no remote workspace or stay stuck on Launcher;
    //     it must respect Projects/This Mac and return to local loc_run!
    window
        .update(&mut visual, |root, window, cx| {
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let chip = visual.debug_bounds("LAUNCHER_HOST_CHIP").unwrap();
    visual.simulate_click(chip.center(), Default::default());
    refresh_and_render(&mut visual);
    visual.simulate_input("this");
    refresh_and_render(&mut visual);
    let local_opt = bounds_of(
        &mut visual,
        format!("LAUNCHER_HOST_OPTION:{LOCAL_HOST_COLLAPSE_KEY}"),
    )
    .unwrap();
    visual.simulate_click(local_opt.center(), Default::default());
    wait_until(
        &mut visual,
        "launcher switched to This Mac before Projects",
        |visual| {
            window
                .read_with(visual, |root, _| root.remote_client.is_local())
                .unwrap()
        },
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert!(
                root.remote_client.is_local(),
                "Esc after switching to Projects must stay on This Mac"
            );
            assert_eq!(
                root.route,
                AppRoute::Chat,
                "Esc after switching to Projects must exit Launcher cleanly"
            );
            assert_eq!(root.tabs.active_tab_id(), Some(loc_run.as_str()));
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Projects)
            );
        })
        .unwrap();

    // 3c. Remote A (win-pc wtab-run) -> open launcher in All Hosts -> switch launcher to
    //     Remote B (mac-studio) -> exit All Hosts on Remote B -> Esc must fall back to
    //     mac-studio's own tab (mstab-run), NEVER passing win-pc's wtab-run to mac-studio!
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "wtab-run".into(),
                "ws-run".into(),
                window,
                cx,
            );
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
            root.switch_all_hosts_launcher_host(
                AllHostsKey::Remote("mac-studio".into()),
                crate::surfaces::start_chat::launcher::Step::Start,
                String::new(),
                None,
                window,
                cx,
            );
            root.all_hosts_mode = false;
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(
                root.remote_client.computer_id(),
                Some("mac-studio"),
                "Esc in single-host remote B must stay on mac-studio"
            );
            assert!(
                matches!(
                    root.remote_client.active_item(),
                    Some(RemoteItem::Tab(id)) if id == "mstab-run"
                ),
                "Esc on mac-studio must fall back to mac-studio's mstab-run and never apply win-pc's wtab-run"
            );
        })
        .unwrap();

    // 4. Right-click New tab on <host> must respect pending launch guards and NOT reset a
    //    busy launcher page while a start is in flight!
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx);
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.open_new_tab_for_all_hosts(AllHostsKey::Remote("win-pc".into()), window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        "win-pc launcher ready for pending guard",
        |visual| {
            window
                .read_with(visual, |root, cx| {
                    let target = root.front_page_client(cx).target;
                    target.computer_id() == Some("win-pc")
                        && root
                            .launchers
                            .page(&target)
                            .is_some_and(|l| l.read(cx).catalog_loaded_for_test())
                })
                .unwrap()
        },
    );
    refresh_and_render(&mut visual);

    fake.queue_result(
        "startChat",
        Err(runner_core::protocol::ClientError::msg("launch canceled")),
    );
    let launch_gate = window
        .update(&mut visual, |root, _, cx| {
            let target = root.front_page_client(cx).target;
            let page = root.launchers.page(&target).unwrap().clone();
            page.update(cx, |launcher, _| launcher.stage_launch_gate_for_test())
        })
        .unwrap();
    // Enter starts the first agent/role row on Win PC while the launch completion is staged.
    visual.simulate_keystrokes("enter");
    wait_until(&mut visual, "win-pc startChat staged", |_| {
        launch_gate.is_entered()
    });
    refresh_and_render(&mut visual);
    let busy_launcher_id = window
        .read_with(&visual, |root, cx| {
            let target = root.front_page_client(cx).target;
            let page = root
                .launchers
                .page(&target)
                .expect("busy win-pc launcher must exist");
            assert!(page.read(cx).pending_start_for_test());
            page.entity_id()
        })
        .unwrap();

    // Right-click Win PC header -> New tab on Win PC while launch is pending: must be ignored!
    let win_hdr = visual.debug_bounds("ALL_HOSTS_HEADER:win-pc").unwrap();
    let header_items = right_click_menu_items(&mut visual, window, win_hdr);
    select_open_menu_item(&mut visual, &header_items, "New tab on Win PC");
    window
        .read_with(&visual, |root, cx| {
            let target = root.front_page_client(cx).target;
            let page = root
                .launchers
                .page(&target)
                .expect("busy launcher must not be discarded by New tab on <host>");
            assert_eq!(
                page.entity_id(),
                busy_launcher_id,
                "right-click New tab must not reset an in-flight launcher"
            );
            assert!(page.read(cx).pending_start_for_test());
        })
        .unwrap();
    assert_eq!(
        fake.request_count("startChat"),
        1,
        "only the original startChat request must be in flight"
    );
    let launch_applied = launch_gate.release();
    wait_until(&mut visual, "gated startChat settled", |_| {
        launch_applied.is_applied()
    });
    refresh_and_render(&mut visual);

    // 5. Long unbroken crew name in Goal header must truncate cleanly without pushing
    //    LAUNCHER_HOST_CHIP outside the 440 px LAUNCHER_GOAL card!
    window
        .update(&mut visual, |root, window, cx| {
            root.switch_all_hosts_launcher_host(
                AllHostsKey::Local,
                crate::surfaces::start_chat::launcher::Step::Start,
                String::new(),
                None,
                window,
                cx,
            );
            root.open_mission_launcher(
                Some("crew-long".into()),
                runner_core::protocol::project::ProjectScope::Root,
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let goal_box = visual
        .debug_bounds("LAUNCHER_GOAL")
        .expect("LAUNCHER_GOAL with long crew name");
    let crew_chip = visual
        .debug_bounds("LAUNCHER-CREW-CHIP")
        .expect("long crew chip in Goal header");
    let host_chip = visual
        .debug_bounds("LAUNCHER_HOST_CHIP")
        .expect("Host chip in Goal header beside long crew name");
    assert!(
        crew_chip.right() <= host_chip.left() + px(0.5),
        "long crew chip must truncate before Host chip: crew={crew_chip:?}, host={host_chip:?}"
    );
    assert!(
        host_chip.right() <= goal_box.right() + px(0.5),
        "Host chip must remain completely inside LAUNCHER_GOAL: host={host_chip:?}, goal={goal_box:?}"
    );
}

#[test]
fn all_hosts_bottom_selector_three_mode_bidirectional_sync_and_remote_switcher_gating() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);
    let _ = seed_local_workspace(&store, &mut cx);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let mac_studio = make_computer(
        "mac-studio",
        "Mac-Studio",
        "macos",
        true,
        true,
        Some("192.168.1.30:4800"),
        Some("relay-studio"),
    );
    let mut studio_ov = empty_overview();
    studio_ov.sessions.insert(
        "ms-1".into(),
        make_remote_session("Studio Build", SessionKind::Chat, Status::Working, None),
    );
    studio_ov.sessions.insert(
        "ms-m".into(),
        make_remote_session("Studio Worker", SessionKind::Chat, Status::Working, None),
    );
    studio_ov.tabs.push(make_remote_tab(
        "mstab-1",
        "Studio Build",
        "ms-1",
        None,
        false,
    ));
    studio_ov.missions.push(make_remote_mission(
        "mm-1",
        "Studio Release",
        "ms-m",
        None,
        None,
        false,
    ));
    fake.set_computers(vec![self_comp.clone(), mac_studio.clone()]);
    fake.set_per_computer_overview("mac-studio", studio_ov.clone());
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-three-mode-sync");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(&mut visual, &clients, &["self", "mac-studio"]);
    clients.update(&mut visual, |c, cx| {
        c.connections
            .insert("mac-studio".into(), Connection::Connected);
        c.overviews.insert("mac-studio".into(), studio_ov);
        cx.notify();
    });
    refresh_and_render(&mut visual);
    let untinted_host_btn = recorded_fill("SIDEBAR_HOST_BUTTON");

    // 1. Local -> All Hosts via bottom Computers popup syncs top switcher & bottom check/tile.
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    let all_hosts_row = visual
        .debug_bounds("COMPUTER_PICKER_ALL_HOSTS_ROW")
        .expect("All Hosts row at top of Computers popup");
    let all_hosts_divider = visual
        .debug_bounds("COMPUTER_PICKER_ALL_HOSTS_DIVIDER")
        .expect("1 px divider below All Hosts row");
    let this_row = visual.debug_bounds("COMPUTER_PICKER_ROW").unwrap();
    assert!(all_hosts_row.bottom() <= all_hosts_divider.top());
    assert!(all_hosts_divider.bottom() <= this_row.top());
    assert!(this_row.contains(
        &visual
            .debug_bounds("COMPUTER_PICKER_CHECK")
            .unwrap()
            .center()
    ));
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "COMPUTER_PICKER_ALL_HOSTS_TILE",
        Some(theme::raised()),
    );
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "COMPUTER_PICKER_SELF_TILE",
        Some(theme::with_alpha(theme::accent(), 0.14)),
    );

    visual.simulate_click(all_hosts_row.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();
    // Popup selection must restore a mounted focus target so immediate keyboard shortcuts work.
    let root_focus = window
        .read_with(&visual, |root, _| root.root_focus.clone())
        .unwrap();
    assert!(
        visual.update(|window, cx| root_focus.contains_focused(window, cx)),
        "choosing All Hosts from the Computers popup must restore focus to a mounted shell target"
    );
    visual.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-."
    } else {
        "ctrl-."
    });
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Projects)
            );
        })
        .unwrap();
    // Re-enter All Hosts from the Computers popup for the rest of the checks.
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    let all_hosts_row = visual
        .debug_bounds("COMPUTER_PICKER_ALL_HOSTS_ROW")
        .unwrap();
    visual.simulate_click(all_hosts_row.center(), Default::default());
    refresh_and_render(&mut visual);

    // Open popup in All Hosts (local pane focused): All Hosts carries ✓ + $accent-soft,
    // This Mac loses ✓/$accent-soft and carries the quiet Viewing pill.
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    let all_hosts_row = visual
        .debug_bounds("COMPUTER_PICKER_ALL_HOSTS_ROW")
        .unwrap();
    let this_row = visual.debug_bounds("COMPUTER_PICKER_ROW").unwrap();
    let check = visual.debug_bounds("COMPUTER_PICKER_CHECK").unwrap();
    let viewing_tag = visual
        .debug_bounds("COMPUTER_PICKER_VIEWING_TAG")
        .expect("Viewing pill on focused local host in All Hosts");
    assert!(all_hosts_row.contains(&check.center()));
    assert!(this_row.contains(&viewing_tag.center()));
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "COMPUTER_PICKER_ALL_HOSTS_TILE",
        Some(theme::with_alpha(theme::accent(), 0.14)),
    );
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "COMPUTER_PICKER_SELF_TILE",
        Some(theme::raised()),
    );

    // Clicking All Hosts while already in All Hosts simply closes the popup.
    visual.simulate_click(all_hosts_row.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("COMPUTER_PICKER_PANEL").is_none());
    window
        .read_with(&visual, |root, _| assert!(root.all_hosts_mode))
        .unwrap();

    // 2. Open remote Mac-Studio tab inside All Hosts -> footer stays calm, Viewing moves to
    //    Mac-Studio, and choosing Projects / Active / ⌘. ALWAYS returns cleanly to This Mac.
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_tab_from_all_hosts(
                "mac-studio",
                "mstab-1".into(),
                "ms-1".into(),
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    assert_eq!(
        recorded_fill("SIDEBAR_HOST_BUTTON"),
        untinted_host_btn,
        "footer host button stays calm and untinted in All Hosts on remote pane"
    );
    assert!(visual
        .debug_bounds("PANE_TITLE:Mac-Studio · Studio Build")
        .is_some());

    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    let remote_row = visual.debug_bounds("COMPUTER_PICKER_REMOTE_ROW").unwrap();
    let viewing_tag = visual.debug_bounds("COMPUTER_PICKER_VIEWING_TAG").unwrap();
    assert!(
        remote_row.contains(&viewing_tag.center()),
        "Viewing pill must move to focused remote host in All Hosts"
    );
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // Top switcher -> Projects from All Hosts with remote pane focused returns to This Mac.
    let switcher_btn = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    let projects_opt = visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:projects")
        .unwrap();
    visual.simulate_click(projects_opt.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert!(
                root.remote_client.is_local(),
                "picking Projects in All Hosts while viewing a remote pane must return to This Mac"
            );
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Projects)
            );
        })
        .unwrap();

    // ⌘. cycles Projects -> Active -> All Hosts locally.
    for expected in [PresetKind::Active, PresetKind::AllHosts] {
        window
            .update(&mut visual, |root, window, cx| {
                root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
            })
            .unwrap();
        refresh_and_render(&mut visual);
        window
            .read_with(&visual, |root, cx| {
                assert!(root.remote_client.is_local());
                assert_eq!(
                    root.front_page_sidebar().read(cx).sidebar_selection(cx),
                    SidebarSelection::View(expected)
                );
                assert_eq!(root.all_hosts_mode, expected == PresetKind::AllHosts);
            })
            .unwrap();
    }

    // Active from All Hosts while viewing remote pane also returns cleanly to This Mac.
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_tab_from_all_hosts(
                "mac-studio",
                "mstab-1".into(),
                "ms-1".into(),
                window,
                cx,
            );
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Active)
            );
            assert_eq!(
                root.settings(cx).sidebar.last_single_host_view,
                Some(PresetKind::Active)
            );
        })
        .unwrap();

    // 3. Re-enter All Hosts, open Mac-Studio tab, then click Mac-Studio in bottom popup ->
    //    window-scoped exit to single-host Remote connect (does NOT overwrite local
    //    settings.sidebar.current!), keeps Mac-Studio tab open, tints footer button, and
    //    omits All Hosts from top-left switcher and ⌘. cycle.
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.open_remote_tab_from_all_hosts(
                "mac-studio",
                "mstab-1".into(),
                "ms-1".into(),
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    let remote_row = visual.debug_bounds("COMPUTER_PICKER_REMOTE_ROW").unwrap();
    visual.simulate_click(remote_row.center(), Default::default());
    refresh_and_render(&mut visual);

    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("mac-studio"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "mstab-1"
            ));
            assert_eq!(
                root.settings(cx).sidebar.current,
                SidebarSelection::View(PresetKind::AllHosts),
                "entering single-host remote connect from All Hosts must stay window-scoped without mutating local settings.sidebar.current"
            );
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Projects)
            );
        })
        .unwrap();
    assert!(
        visual.debug_bounds("PANE_TITLE:Studio Build").is_some(),
        "exiting All Hosts into single-host remote connect must remove the host prefix"
    );
    assert_ne!(
        recorded_fill("SIDEBAR_HOST_BUTTON"),
        untinted_host_btn,
        "footer host button must tint in single-host remote connect"
    );

    // Top-left switcher in single-host remote connect omits All Hosts; ⌘. cycles Projects <-> Active.
    let switcher_btn = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:projects")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:active")
        .is_some());
    assert!(
        visual
            .debug_bounds("SIDEBAR_SWITCHER_VIEW:all-hosts")
            .is_none(),
        "single-host remote switcher must omit All Hosts"
    );
    visual.simulate_click(switcher_btn.center(), Default::default());
    refresh_and_render(&mut visual);

    window
        .update(&mut visual, |root, window, cx| {
            // Direct select_sidebar_view(AllHosts) is also guarded in single-host remote mode.
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            assert!(!root.all_hosts_mode);
            root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Active)
            );
            root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Projects)
            );
            assert!(!root.all_hosts_mode);
        })
        .unwrap();

    // Even if both single-host views are disabled locally while AllHosts is sole enabled view,
    // single-host remote switcher is never empty and still offers a single-host fallback.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .set_enabled_for(PresetKind::Projects, false, true);
                settings
                    .sidebar
                    .set_enabled_for(PresetKind::Active, false, true);
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    let switcher_btn = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(
        visual
            .debug_bounds("SIDEBAR_SWITCHER_VIEW:projects")
            .is_some(),
        "remote switcher must offer fallback Projects even when only All Hosts is enabled locally"
    );
    assert!(visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:all-hosts")
        .is_none());
    visual.simulate_click(switcher_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .set_enabled_for(PresetKind::Projects, true, true);
                settings
                    .sidebar
                    .set_enabled_for(PresetKind::Active, true, true);
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);

    // Same-peer round trip with a remote team selection (Roles) active:
    // Remote connect (Active -> Roles) -> All Hosts -> choose same remote peer must restore
    // the remote host's enabled last session view (Active), NOT land on Roles, without mutating
    // local settings.sidebar.current.
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::Roles
            );
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("mac-studio"));
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(mac_studio.clone(), false, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("mac-studio"));
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Active),
                "focusing the same remote peer from All Hosts must restore its single-host session view instead of Roles/Crews"
            );
            assert_eq!(
                root.settings(cx).sidebar.current,
                SidebarSelection::View(PresetKind::AllHosts),
                "restoring the remote single-host view must not overwrite local settings.sidebar.current"
            );
            assert_eq!(
                root.settings(cx)
                    .remote_sidebars
                    .get("mac-studio")
                    .map(|saved| saved.current),
                Some(SidebarSelection::Roles),
                "window-local session-view restoration must not overwrite persisted remote_sidebars"
            );
        })
        .unwrap();

    // 4. 1-click return from Remote connect -> All Hosts via bottom popup keeps open remote tab
    //    live, restores host prefix, and untints the footer button.
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    let all_hosts_row = visual
        .debug_bounds("COMPUTER_PICKER_ALL_HOSTS_ROW")
        .unwrap();
    let remote_row = visual.debug_bounds("COMPUTER_PICKER_REMOTE_ROW").unwrap();
    assert!(remote_row.contains(
        &visual
            .debug_bounds("COMPUTER_PICKER_CHECK")
            .unwrap()
            .center()
    ));
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "COMPUTER_PICKER_SELF_TILE",
        Some(theme::raised()),
    );
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "COMPUTER_PICKER_ACTIVE_REMOTE_TILE",
        Some(theme::with_alpha(theme::accent(), 0.14)),
    );
    assert!(visual.debug_bounds("COMPUTER_PICKER_VIEWING_TAG").is_none());

    visual.simulate_click(all_hosts_row.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("mac-studio"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "mstab-1"
            ));
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();
    assert!(visual
        .debug_bounds("PANE_TITLE:Mac-Studio · Studio Build")
        .is_some());
    assert_eq!(recorded_fill("SIDEBAR_HOST_BUTTON"), untinted_host_btn);

    // Same zero-loss 1-click return for an open remote mission.
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_mission_from_all_hosts("mac-studio", "mm-1".into(), window, cx);
            root.choose_computer(mac_studio.clone(), false, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Mission(id)) if id == "mm-1"
            ));
            assert_eq!(
                root.remote_client
                    .mission_workspace_entity()
                    .unwrap()
                    .read(cx)
                    .remote_host_prefix_for_test(),
                None
            );
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Mission(id)) if id == "mm-1"
            ));
            assert_eq!(
                root.remote_client
                    .mission_workspace_entity()
                    .unwrap()
                    .read(cx)
                    .remote_host_prefix_for_test(),
                Some("Mac-Studio")
            );
        })
        .unwrap();

    // 5. From Remote connect (while local settings.sidebar.current == AllHosts and
    //    last_single_host_view == Active), clicking This Mac lands cleanly on Active locally.
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_computer(mac_studio.clone(), false, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert_eq!(
                root.settings(cx).sidebar.current,
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    let this_row = visual.debug_bounds("COMPUTER_PICKER_ROW").unwrap();
    visual.simulate_click(this_row.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Active)
            );
        })
        .unwrap();

    // And return_to_this_computer directly from Remote connect when local current == AllHosts
    // also lands on a valid local single-host view instead of leaving a broken AllHosts state.
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.choose_computer(mac_studio.clone(), false, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Active)
            );
        })
        .unwrap();
}

#[test]
fn all_hosts_bottom_popup_chrome_live_peer_status_latency_repaint_attention_and_gating() {
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);
    let _ = seed_local_workspace(&store, &mut cx);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let mac_studio = make_computer(
        "mac-studio",
        "Mac-Studio",
        "macos",
        true,
        true,
        Some("192.168.1.30:4800"),
        Some("relay-studio"),
    );
    let mut win_pc = make_computer(
        "win-pc",
        "Win-PC",
        "windows",
        true,
        true,
        None,
        Some("relay-win"),
    );
    win_pc.tailscale_endpoint = Some(DirectEndpoint {
        address: "100.64.0.9".into(),
        port: 4800,
    });
    let linux_offline = make_computer(
        "linux-dev",
        "Linux-Dev",
        "linux",
        true,
        false,
        None,
        Some("relay-linux"),
    );
    let phone = make_computer(
        "iphone-1",
        "Jason's iPhone",
        "ios",
        true,
        true,
        None,
        Some("relay-phone"),
    );

    let mut studio_ov = empty_overview();
    studio_ov.sessions.insert(
        "ms-1".into(),
        make_remote_session("Studio Task", SessionKind::Chat, Status::Working, None),
    );
    studio_ov.tabs.push(make_remote_tab(
        "mstab-1",
        "Studio Task",
        "ms-1",
        None,
        false,
    ));

    let mut win_ov = empty_overview();
    win_ov.sessions.insert(
        "ws-attn".into(),
        make_remote_session("Win Approval", SessionKind::Chat, Status::NeedsYou, None),
    );
    win_ov.tabs.push(make_remote_tab(
        "wtab-attn",
        "Win Approval",
        "ws-attn",
        None,
        false,
    ));

    fake.set_computers(vec![
        self_comp.clone(),
        mac_studio.clone(),
        win_pc.clone(),
        linux_offline.clone(),
    ]);
    fake.set_per_computer_overview("mac-studio", studio_ov.clone());
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    fake.set_computer_offline("linux-dev");
    clients.update(&mut cx, |c, cx| c.refresh(cx));

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-popup-chrome");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    wait_for_computers(
        &mut visual,
        &clients,
        &["self", "mac-studio", "win-pc", "linux-dev"],
    );
    clients.update(&mut visual, |c, cx| {
        c.connections
            .insert("mac-studio".into(), Connection::Connected);
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("mac-studio".into(), studio_ov);
        c.overviews.insert("win-pc".into(), win_ov);
        cx.notify();
    });
    refresh_and_render(&mut visual);

    // 1. Disabling All Hosts in Settings -> Left sidebar omits the All Hosts row in both the
    //    bottom popup and ⌘⇧H.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .set_enabled_for(PresetKind::AllHosts, false, true)
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(
        visual
            .debug_bounds("COMPUTER_PICKER_ALL_HOSTS_ROW")
            .is_none(),
        "All Hosts row must be omitted when All Hosts is disabled in Settings"
    );
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert!(root.palette_shell_context(cx).switch_all_hosts.is_none());
        })
        .unwrap();

    // Re-enable All Hosts, enter All Hosts, and focus mac-studio.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .set_enabled_for(PresetKind::AllHosts, true, true)
            },
            false,
            cx,
        );
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::AllHosts), window, cx);
            root.open_remote_tab_from_all_hosts(
                "mac-studio",
                "mstab-1".into(),
                "ms-1".into(),
                window,
                cx,
            );
        })
        .unwrap();
    wait_until(&mut visual, "All Hosts follows mac-studio & win-pc", |v| {
        window
            .read_with(v, |root, _| {
                root.all_hosts_follows.contains_key("mac-studio")
                    && root.all_hosts_follows.contains_key("win-pc")
            })
            .unwrap()
    });
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "mac-studio", "route": "lan", "ms": 3}),
    );
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "win-pc", "route": "tailscale", "ms": 24}),
    );
    wait_until(&mut visual, "both followed peers receive latency", |v| {
        clients.read_with(v, |c, _| {
            c.latency("mac-studio") == Some(3) && c.latency("win-pc") == Some(24)
        })
    });
    refresh_and_render(&mut visual);

    // 2. Attention dot suppressed on footer button & popup rows under HostScope::AllConnected;
    //    live bars/latency/route and Open-in-window/··· retained on BOTH focused & non-focused peers.
    assert!(
        visual.debug_bounds("HOST_BUTTON_ATTENTION").is_none(),
        "HOST_BUTTON_ATTENTION must be suppressed for peers already included in All Hosts"
    );
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);

    assert!(
        visual.debug_bounds("COMPUTER_ROW_ATTENTION").is_none(),
        "COMPUTER_ROW_ATTENTION must be suppressed for peers already included in All Hosts"
    );
    assert!(
        visual
            .debug_bounds("COMPUTER_PICKER_OPEN_WINDOW:mac-studio")
            .is_some(),
        "focused remote peer in All Hosts must retain Open in another window"
    );
    assert!(
        visual
            .debug_bounds("COMPUTER_PICKER_MENU:mac-studio")
            .is_some(),
        "focused remote peer in All Hosts must retain ··· menu"
    );
    assert!(
        visual
            .debug_bounds("COMPUTER_PICKER_LATENCY_BARS:mac-studio")
            .is_some(),
        "focused remote peer in All Hosts must render live latency bars"
    );
    assert!(
        visual
            .debug_bounds("COMPUTER_PICKER_LATENCY_BARS:win-pc")
            .is_some(),
        "non-focused followed peer in All Hosts must also render live latency bars"
    );
    window
        .read_with(&visual, |root, cx| {
            let ctx = root.palette_shell_context(cx);
            assert_eq!(ctx.shown_computer, "All Hosts");
            assert_eq!(
                ctx.switch_all_hosts,
                Some(SwitchAllHostsEntry {
                    active: true,
                    online_count: 3,
                })
            );
            let studio = ctx
                .switch_computer_entries
                .iter()
                .find(|entry| entry.computer.id == "mac-studio")
                .unwrap();
            assert!(!studio.current);
            assert!(studio.viewing);
            assert!(studio.detail.contains("3 ms"), "got {}", studio.detail);
            let win = ctx
                .switch_computer_entries
                .iter()
                .find(|entry| entry.computer.id == "win-pc")
                .unwrap();
            assert!(!win.current);
            assert!(!win.viewing);
            assert!(!win.attention);
            assert!(win.detail.contains("24 ms"), "got {}", win.detail);
        })
        .unwrap();

    // 3. Emitting a same-quality latency update on non-focused followed peer while popup is open
    //    notifies NativeRoot and repaints the popup WITHOUT a forced window.refresh().
    let root_notifies = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let root_notifies_obs = root_notifies.clone();
    let _root_obs = window
        .update(&mut visual, |_, _, cx| {
            let root_entity = cx.entity();
            cx.observe(&root_entity, move |_, _, _| {
                root_notifies_obs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
        })
        .unwrap();
    root_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "win-pc", "route": "tailscale", "ms": 48}),
    );
    wait_until(
        &mut visual,
        "win-pc same-quality latency notifies open popup",
        |v| {
            clients.read_with(v, |c, _| {
                c.latency("win-pc") == Some(48) && c.link_quality("win-pc") == LinkQuality::Good
            }) && root_notifies.load(std::sync::atomic::Ordering::SeqCst) > 0
        },
    );
    assert!(
        visual.debug_bounds("COMPUTER_PICKER_PANEL").is_some(),
        "popup must stay open on same-quality latency update"
    );
    window
        .read_with(&visual, |root, cx| {
            let ctx = root.palette_shell_context(cx);
            let win = ctx
                .switch_computer_entries
                .iter()
                .find(|entry| entry.computer.id == "win-pc")
                .unwrap();
            assert!(win.detail.contains("48 ms"), "got {}", win.detail);
        })
        .unwrap();

    // And a quality-changing latency update (Slow) also notifies and repaints the open popup.
    root_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
    fake.emit(
        "remote/latency",
        serde_json::json!({"computer": "win-pc", "route": "tailscale", "ms": 260}),
    );
    wait_until(&mut visual, "win-pc latency updated to 260 ms", |v| {
        clients.read_with(v, |c, _| {
            c.latency("win-pc") == Some(260) && c.link_quality("win-pc") == LinkQuality::Slow
        }) && root_notifies.load(std::sync::atomic::Ordering::SeqCst) > 0
    });
    assert!(
        visual.debug_bounds("COMPUTER_PICKER_PANEL").is_some(),
        "popup must stay open and repaint on latency updates"
    );
    assert!(visual
        .debug_bounds("COMPUTER_PICKER_LATENCY_BARS:win-pc")
        .is_some());
    window
        .read_with(&visual, |root, cx| {
            let ctx = root.palette_shell_context(cx);
            let win = ctx
                .switch_computer_entries
                .iter()
                .find(|entry| entry.computer.id == "win-pc")
                .unwrap();
            assert!(win.detail.contains("260 ms"), "got {}", win.detail);
        })
        .unwrap();
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // 4. Excluding win-pc via HostScope::Specific restores HOST_BUTTON_ATTENTION and
    //    COMPUTER_ROW_ATTENTION for that excluded reachable peer, updates online count to 2,
    //    AND retains live latency/bars because ClientState::attention_follows still follows it.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .hosts = HostScope::Specific(vec!["mac-studio".into()]);
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("HOST_BUTTON_ATTENTION").is_some(),
        "excluded reachable peer with attention must show HOST_BUTTON_ATTENTION in All Hosts"
    );
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("COMPUTER_ROW_ATTENTION").is_some(),
        "excluded reachable peer with attention must show COMPUTER_ROW_ATTENTION in All Hosts popup"
    );
    assert!(
        visual
            .debug_bounds("COMPUTER_PICKER_LATENCY_BARS:win-pc")
            .is_some(),
        "excluded peer actively followed via attention_follows must retain live latency bars alongside its attention dot"
    );
    window
        .read_with(&visual, |root, cx| {
            let ctx = root.palette_shell_context(cx);
            assert_eq!(
                ctx.switch_all_hosts,
                Some(SwitchAllHostsEntry {
                    active: true,
                    online_count: 2,
                })
            );
            let win = ctx
                .switch_computer_entries
                .iter()
                .find(|entry| entry.computer.id == "win-pc")
                .unwrap();
            assert!(win.attention);
            assert!(
                win.detail.contains("260 ms"),
                "excluded followed peer must retain live latency text, got {}",
                win.detail
            );
        })
        .unwrap();
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // 5. With 0 paired desktop computers (only self + paired iOS phone), All Hosts row is omitted
    //    from both bottom popup and ⌘⇧H.
    fake.set_computers(vec![self_comp, phone]);
    clients.update(&mut visual, |c, cx| c.refresh(cx));
    wait_for_computers(&mut visual, &clients, &["self", "iphone-1"]);
    refresh_and_render(&mut visual);
    let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
    visual.simulate_click(host_btn.center(), Default::default());
    refresh_and_render(&mut visual);
    assert!(
        visual
            .debug_bounds("COMPUTER_PICKER_ALL_HOSTS_ROW")
            .is_none(),
        "All Hosts row must be omitted when 0 paired desktop computers exist"
    );
    window
        .read_with(&visual, |root, cx| {
            assert!(root.palette_shell_context(cx).switch_all_hosts.is_none());
        })
        .unwrap();
}

#[test]
fn all_hosts_click_and_shortcut_parity_across_focus_attention_archive_and_reconnect() {
    use runner_core::companion::{SidebarNode, SidebarNodeKind, SplitDirection};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    fake.set_computers(vec![self_comp.clone(), win_pc.clone()]);

    let (loc_run, _, _, _, _) = seed_local_workspace(&store, &mut cx);
    // Keep only one running local tab visible so shortcut indices are compact and predictable.
    store.update(&mut cx, |store, cx| {
        store.session_statuses.insert(
            "loc-stopped-err".into(),
            AgentStatus {
                lifecycle: Lifecycle::Stopped,
                ..Default::default()
            },
        );
        for s in &mut store.sessions {
            if s.session_id == "loc-stopped-err" {
                s.status = SessionStatus::Stopped;
            }
        }
        store.missions.clear();
        store
            .nodes
            .retain(|n| n.node_type != runner_core::protocol::node::NodeType::Mission);
        cx.notify();
    });

    let make_split_overview = |s1_status: Status, s2_status: Status| {
        let mut ov = empty_overview();
        ov.sessions.insert(
            "s1".into(),
            make_remote_session("Idle One", SessionKind::Chat, s1_status, None),
        );
        ov.sessions.insert(
            "s2".into(),
            make_remote_session("Idle Two", SessionKind::Chat, s2_status, None),
        );
        ov.sessions.insert(
            "s-other".into(),
            make_remote_session("Other Chat", SessionKind::Chat, Status::Idle, None),
        );
        ov.tabs = vec![
            Tab {
                id: "rtab-split".into(),
                name: "Idle Split".into(),
                project: None,
                pinned: false,
                panes: Pane::Split {
                    split: SplitDirection::Row,
                    sizes: [0.5, 0.5],
                    a: Box::new(Pane::Leaf {
                        session: Some("s1".into()),
                    }),
                    b: Box::new(Pane::Leaf {
                        session: Some("s2".into()),
                    }),
                },
                shells: Vec::new(),
                has_local_files: false,
            },
            make_remote_tab("rtab-other", "Other Chat", "s-other", None, false),
        ];
        ov.sidebar = Some(vec![
            SidebarNode {
                kind: SidebarNodeKind::Tab,
                id: "rtab-split".into(),
                parent: None,
                position: 0,
                pinned_position: None,
            },
            SidebarNode {
                kind: SidebarNodeKind::Tab,
                id: "rtab-other".into(),
                parent: None,
                position: 1,
                pinned_position: None,
            },
        ]);
        ov
    };

    let ov_idle = make_split_overview(Status::Idle, Status::Idle);
    fake.set_per_computer_overview("win-pc", ov_idle.clone());
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), ov_idle.clone());
        cx.notify();
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-parity");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);

    let current_dest = |visual: &mut VisualTestContext| {
        window
            .read_with(visual, |root, _| {
                if let Some(computer) = root.remote_client.computer_id() {
                    let item = match root.remote_client.active_item() {
                        Some(RemoteItem::Tab(id)) => format!("tab:{id}"),
                        Some(RemoteItem::Mission(id)) => format!("mission:{id}"),
                        _ => "other".into(),
                    };
                    let focused = root
                        .front_page_layout()
                        .and_then(|l| l.focused_session_id().map(str::to_owned));
                    (format!("remote:{computer}"), item, focused)
                } else {
                    let item = match &root.route {
                        AppRoute::Mission(id) => format!("mission:{id}"),
                        AppRoute::Chat => {
                            format!("tab:{}", root.tabs.active_tab_id().unwrap_or_default())
                        }
                        _ => "other".into(),
                    };
                    let focused = root
                        .tabs
                        .active()
                        .and_then(|l| l.focused_session_id().map(str::to_owned));
                    ("local".into(), item, focused)
                }
            })
            .unwrap()
    };

    // 1. Baseline case 1: active remote idle split with second pane focused and no attention override.
    //    Check immediately after focus_pane (before any sync_remote_state) AND after switching tabs.
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_all_hosts(window, cx);
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "rtab-split".into(),
                "s1".into(),
                window,
                cx,
            );
            let pane2 = root
                .front_page_layout()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("s2"))
                .unwrap()
                .id
                .clone();
            root.focus_pane(&pane2, cx);
            root.sync_sidebar_shortcut_rows(cx);
            let row2 = root
                .sidebar
                .read(cx)
                .test_numbered_shortcut_rows()
                .iter()
                .find(|row| row.node_id == "remote:win-pc:rtab-split")
                .expect("rtab-split numbered")
                .clone();
            assert_eq!(row2.index, 2);
            assert_eq!(
                row2.target,
                crate::surfaces::sidebar::SidebarActivationTarget::RemoteTab {
                    computer_id: "win-pc".into(),
                    tab_id: "rtab-split".into(),
                    session_id: "s2".into(),
                },
                "focus_pane must immediately propagate pane 2 to All Hosts shortcut target"
            );
            root.select_remote_item(RemoteItem::Tab("rtab-other".into()), cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // Click row 2 (rtab-split) vs invoke SelectTab2.
    let split_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:rtab-split")
        .expect("split row visible");
    visual.simulate_click(split_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    let click_dest = current_dest(&mut visual);
    assert_eq!(
        click_dest,
        (
            "remote:win-pc".into(),
            "tab:rtab-split".into(),
            Some("s2".into())
        )
    );

    window
        .update(&mut visual, |root, window, cx| {
            root.select_remote_item(RemoteItem::Tab("rtab-other".into()), cx);
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab2);
    refresh_and_render(&mut visual);
    let shortcut_dest = current_dest(&mut visual);
    assert_eq!(
        shortcut_dest, click_dest,
        "SelectTab2 must activate the exact same host, tab and focused pane as clicking the split row"
    );

    // 2. Attention override: pane 1 needs attention while pane 2 is focused -> both click and
    //    shortcut must target pane 1 (s1), then return to pane 2 (s2) once attention clears.
    let ov_needs_you = make_split_overview(Status::NeedsYou, Status::Idle);
    fake.set_per_computer_overview("win-pc", ov_needs_you.clone());
    clients.update(&mut visual, |c, cx| {
        c.overviews.insert("win-pc".into(), ov_needs_you);
        *c.overview_revisions.entry("win-pc".into()).or_default() += 1;
        cx.notify();
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.select_remote_item(RemoteItem::Tab("rtab-other".into()), cx);
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let split_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:rtab-split").unwrap();
    visual.simulate_click(split_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    let click_override = current_dest(&mut visual);
    assert_eq!(
        click_override,
        (
            "remote:win-pc".into(),
            "tab:rtab-split".into(),
            Some("s1".into())
        ),
        "click must respect attention override onto pane 1"
    );

    // Restore s2 focus on rtab-split while s1 still needs attention, switch away, then press ⌘2.
    window
        .update(&mut visual, |root, window, cx| {
            if let Some(layout) = root.front_page_layout_mut() {
                layout.focus_session("s2");
            }
            root.remote_client.sync_focused_layout_to_sidebar(cx);
            root.select_remote_item(RemoteItem::Tab("rtab-other".into()), cx);
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab2);
    refresh_and_render(&mut visual);
    assert_eq!(
        current_dest(&mut visual),
        click_override,
        "shortcut must match click attention override onto pane 1"
    );

    // Clear attention back to idle and re-focus s2; verify disconnect + reconnect preserves s2.
    fake.set_per_computer_overview("win-pc", ov_idle.clone());
    clients.update(&mut visual, |c, cx| {
        c.overviews.insert("win-pc".into(), ov_idle.clone());
        *c.overview_revisions.entry("win-pc".into()).or_default() += 1;
        cx.notify();
    });
    window
        .update(&mut visual, |root, _, cx| {
            if let Some(layout) = root.front_page_layout_mut() {
                layout.focus_session("s2");
            }
            root.remote_client.sync_focused_layout_to_sidebar(cx);
            root.select_remote_item(RemoteItem::Tab("rtab-other".into()), cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // 3. Reconnect: disconnect win-pc -> rows leave shortcuts (only local row 1 stays), then
    //    reconnect -> win-pc returns with pane 2 still focused for both click and shortcut.
    clients.update(&mut visual, |c, cx| {
        c.invalidate_capabilities("win-pc");
        c.connections
            .insert("win-pc".into(), Connection::Reconnecting);
        cx.notify();
    });
    refresh_and_render(&mut visual);
    assert!(
        bounds_of(&mut visual, "ALL_HOSTS_UNAVAILABLE:win-pc:Reconnecting").is_some(),
        "disconnected host must move to unavailable section"
    );
    window
        .read_with(&visual, |root, cx| {
            let ids: Vec<&str> = root
                .sidebar
                .read(cx)
                .test_numbered_shortcut_rows()
                .iter()
                .map(|r| r.node_id.as_str())
                .collect();
            assert_eq!(ids, vec![format!("local:{loc_run}")]);
        })
        .unwrap();

    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), ov_idle);
        *c.overview_revisions.entry("win-pc".into()).or_default() += 1;
        cx.notify();
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let split_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:rtab-split")
        .expect("split row restored after reconnect");
    visual.simulate_click(split_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    let after_reconnect_click = current_dest(&mut visual);
    assert_eq!(
        after_reconnect_click,
        (
            "remote:win-pc".into(),
            "tab:rtab-split".into(),
            Some("s2".into())
        ),
        "click after reconnect must preserve pane 2 focus"
    );

    window
        .update(&mut visual, |root, window, cx| {
            root.select_remote_item(RemoteItem::Tab("rtab-other".into()), cx);
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab2);
    refresh_and_render(&mut visual);
    assert_eq!(
        current_dest(&mut visual),
        after_reconnect_click,
        "shortcut after reconnect must match click and preserve pane 2 focus"
    );

    // 4. Baseline case 2: archiving a stopped remote chat and mission with a status filter active.
    let mut ov_archive = empty_overview();
    ov_archive.sessions.insert(
        "s-arch".into(),
        make_remote_session(
            "Stopped Archiving",
            SessionKind::Chat,
            Status::Stopped,
            None,
        ),
    );
    ov_archive.sessions.insert(
        "s-run".into(),
        make_remote_session("Running After", SessionKind::Chat, Status::Idle, None),
    );
    ov_archive.sessions.insert(
        "ms-arch".into(),
        make_remote_session("Mission Slot", SessionKind::Chat, Status::Stopped, None),
    );
    ov_archive.tabs = vec![
        make_remote_tab("rtab-arch", "Stopped Archiving", "s-arch", None, false),
        make_remote_tab("rtab-run", "Running After", "s-run", None, false),
    ];
    let mut m_arch =
        make_remote_mission("rm-arch", "Stopped Mission", "ms-arch", None, None, false);
    m_arch.state = MissionState::Stopped;
    ov_archive.missions = vec![m_arch];
    ov_archive.sidebar = Some(vec![
        SidebarNode {
            kind: SidebarNodeKind::Tab,
            id: "rtab-arch".into(),
            parent: None,
            position: 0,
            pinned_position: None,
        },
        SidebarNode {
            kind: SidebarNodeKind::Tab,
            id: "rtab-run".into(),
            parent: None,
            position: 1,
            pinned_position: None,
        },
        SidebarNode {
            kind: SidebarNodeKind::Mission,
            id: "rm-arch".into(),
            parent: None,
            position: 2,
            pinned_position: None,
        },
    ]);
    fake.set_per_computer_overview("win-pc", ov_archive.clone());
    clients.update(&mut visual, |c, cx| {
        c.overviews.insert("win-pc".into(), ov_archive);
        *c.overview_revisions.entry("win-pc".into()).or_default() += 1;
        cx.notify();
    });
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .statuses = StatusFlags {
                    running: true,
                    attention: false,
                    stopped: false,
                };
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, _, cx| {
            let rs = root.remote_client.sidebar().unwrap();
            rs.update(cx, |sidebar, cx| {
                sidebar.begin_archiving(&["s-arch".into()], &["rm-arch".into()], cx);
            });
            root.sidebar.update(cx, |sidebar, cx| {
                sidebar.set_test_shortcut_pills_shown(cx);
            });
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // Local running row is #1; remote archiving chat is #2, running chat is #3, archiving mission is #4.
    let expected_order = vec![
        format!("local:{loc_run}"),
        "remote:win-pc:rtab-arch".into(),
        "remote:win-pc:rtab-run".into(),
        "remote:win-pc:rm-arch".into(),
    ];
    window
        .read_with(&visual, |root, cx| {
            let s = root.sidebar.read(cx);
            let actual: Vec<String> = s
                .test_numbered_shortcut_rows()
                .iter()
                .map(|r| r.node_id.clone())
                .collect();
            assert_eq!(actual, expected_order);
            for (idx, key) in expected_order.iter().enumerate() {
                assert_eq!(
                    s.test_tab_index_by_node().get(key).copied(),
                    Some((idx + 1) as u8)
                );
            }
        })
        .unwrap();
    for pill in [
        "SIDEBAR_SHORTCUT_1",
        "SIDEBAR_SHORTCUT_2",
        "SIDEBAR_SHORTCUT_3",
        "SIDEBAR_SHORTCUT_4",
    ] {
        assert!(
            visual.debug_bounds(pill).is_some(),
            "shortcut pill {pill} must paint for archiving + running rows"
        );
    }

    // Compare click vs shortcut for each remote row (#2 archiving chat, #3 running chat, #4 archiving mission).
    for (selector, shortcut_num, expected_item) in [
        (
            "ALL_HOSTS_TITLE:remote:win-pc:rtab-arch",
            2u8,
            "tab:rtab-arch",
        ),
        (
            "ALL_HOSTS_TITLE:remote:win-pc:rtab-run",
            3u8,
            "tab:rtab-run",
        ),
        (
            "ALL_HOSTS_TITLE:remote:win-pc:rm-arch",
            4u8,
            "mission:rm-arch",
        ),
    ] {
        let bounds = bounds_of(&mut visual, selector).expect("row visible");
        visual.simulate_click(bounds.center(), Default::default());
        refresh_and_render(&mut visual);
        let clicked = current_dest(&mut visual);
        assert_eq!(clicked.0, "remote:win-pc");
        assert_eq!(clicked.1, expected_item);

        // Move away to another item on the same host (keeping active_remote on win-pc) and invoke shortcut.
        let other = if expected_item == "tab:rtab-run" {
            RemoteItem::Tab("rtab-arch".into())
        } else {
            RemoteItem::Tab("rtab-run".into())
        };
        window
            .update(&mut visual, |root, window, cx| {
                root.select_remote_item(other, cx);
                root.root_focus.focus(window, cx);
            })
            .unwrap();
        refresh_and_render(&mut visual);
        match shortcut_num {
            2 => visual.dispatch_action(crate::SelectTab2),
            3 => visual.dispatch_action(crate::SelectTab3),
            4 => visual.dispatch_action(crate::SelectTab4),
            _ => unreachable!(),
        }
        refresh_and_render(&mut visual);
        assert_eq!(
            current_dest(&mut visual),
            clicked,
            "shortcut destination must match click destination for {selector}"
        );
    }

    // Mirror status filter: Stopped only -> archiving rows count as running, so BOTH rendered rows
    // and shortcuts omit them (no ghost shortcuts).
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .statuses = StatusFlags {
                    running: false,
                    attention: false,
                    stopped: true,
                };
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    assert!(bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:rtab-arch").is_none());
    assert!(bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:rm-arch").is_none());
    window
        .read_with(&visual, |root, cx| {
            let s = root.sidebar.read(cx);
            assert!(
                !s.test_tab_index_by_node()
                    .contains_key("remote:win-pc:rtab-arch"),
                "archiving chat hidden by Stopped-only filter must not keep a shortcut"
            );
            assert!(
                !s.test_tab_index_by_node()
                    .contains_key("remote:win-pc:rm-arch"),
                "archiving mission hidden by Stopped-only filter must not keep a shortcut"
            );
        })
        .unwrap();
}

#[test]
fn all_hosts_identical_ids_pins_links_collapse_and_unavailable_parity() {
    use runner_core::companion::{SidebarNode, SidebarNodeKind};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let host_a = make_computer(
        "host-a",
        "Host Alpha",
        "macos",
        true,
        true,
        Some("192.168.1.30:4800"),
        None,
    );
    let host_b = make_computer(
        "host-b",
        "Host Beta",
        "linux",
        true,
        true,
        Some("192.168.1.31:4800"),
        None,
    );
    let offline_c = make_computer(
        "host-off",
        "Host Offline",
        "windows",
        true,
        false,
        None,
        None,
    );
    let pair_again_d = make_computer(
        "host-revoked",
        "Host Revoked",
        "macos",
        true,
        false,
        None,
        None,
    );
    fake.set_computers(vec![self_comp, host_a, host_b, offline_c, pair_again_d]);
    fake.set_computer_offline("host-off");
    fake.set_computer_offline("host-revoked");

    // Seed identical IDs ("shared-tab", "shared-sess", "shared-mission") on Local, host-a, and host-b!
    let local_layout = PaneLayout::single(Some("shared-sess"), &["shared-sess".into()]);
    let local_tab_node = runner_core::protocol::node::NodeRow {
        id: "shared-tab".into(),
        parent_id: None,
        position: 0,
        node_type: runner_core::protocol::node::NodeType::Tab,
        name: None,
        ref_id: None,
        layout: Some(local_layout.serialize().unwrap()),
        pinned_position: Some(0),
        last_completed_at: None,
        last_viewed_at: None,
        created_at: "2026-12-20T01:00:00Z".into(),
    };
    let local_mission_node = runner_core::protocol::node::NodeRow {
        id: "shared-mission".into(),
        parent_id: None,
        position: 1,
        node_type: runner_core::protocol::node::NodeType::Mission,
        name: None,
        ref_id: Some("shared-mission".into()),
        layout: None,
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: "2026-12-20T01:01:00Z".into(),
    };
    let local_extra_layout = PaneLayout::single(Some("local-extra"), &["local-extra".into()]);
    let local_extra_node = runner_core::protocol::node::NodeRow {
        id: "local-extra-tab".into(),
        parent_id: None,
        position: 2,
        node_type: runner_core::protocol::node::NodeType::Tab,
        name: None,
        ref_id: None,
        layout: Some(local_extra_layout.serialize().unwrap()),
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: "2026-12-20T01:02:00Z".into(),
    };
    let ts = chrono::Utc::now();
    store.update(&mut cx, |store, cx| {
        store.nodes = vec![local_tab_node, local_mission_node, local_extra_node];
        store.sessions = vec![
            runner_core::protocol::session::DirectSessionEntry {
                claude_account: None,
                session_id: "shared-sess".into(),
                project_id: None,
                role_id: None,
                handle: None,
                agent_runtime: "codex".into(),
                agent_command: "codex".into(),
                agent_model: None,
                agent_effort: None,
                display_name: "codex".into(),
                status: SessionStatus::Running,
                title: Some("Local Shared Chat".into()),
                live_title: None,
                cwd: Some("/tmp/local".into()),
                started_at: Some(ts),
                stopped_at: None,
                resumable: true,
                native_fork: false,
                forkable: false,
                agent_session_key: None,
                pinned: true,
                archived_at: None,
                execution_target: Default::default(),
            },
            runner_core::protocol::session::DirectSessionEntry {
                claude_account: None,
                session_id: "local-extra".into(),
                project_id: None,
                role_id: None,
                handle: None,
                agent_runtime: "codex".into(),
                agent_command: "codex".into(),
                agent_model: None,
                agent_effort: None,
                display_name: "codex".into(),
                status: SessionStatus::Running,
                title: Some("Local Unpinned".into()),
                live_title: None,
                cwd: Some("/tmp/local".into()),
                started_at: Some(ts),
                stopped_at: None,
                resumable: true,
                native_fork: false,
                forkable: false,
                agent_session_key: None,
                pinned: false,
                archived_at: None,
                execution_target: Default::default(),
            },
        ];
        store.session_statuses.insert(
            "shared-sess".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "local-extra".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                ..Default::default()
            },
        );
        store.missions = vec![runner_core::protocol::mission::MissionSummary {
            session_statuses: vec![(
                "local-slot".into(),
                AgentStatus {
                    lifecycle: Lifecycle::Running,
                    ..Default::default()
                },
            )],
            mission: runner_core::protocol::model::Mission {
                id: "shared-mission".into(),
                crew_id: None,
                project_id: None,
                title: "Local Linked Mission".into(),
                status: runner_core::protocol::model::MissionStatus::Running,
                goal_override: None,
                cwd: Some("/tmp/local".into()),
                started_at: ts,
                stopped_at: None,
                pinned_at: None,
                archived_at: None,
                linked_chat: Some(runner_core::protocol::LinkedChat {
                    session_id: "shared-sess".into(),
                    title: "Local Shared Chat".into(),
                    archived: false,
                    reports: true,
                }),
            },
            crew_name: None,
            pending_ask_count: 0,
            any_session_live: true,
            all_sessions_live: true,
            activity: None,
            phase: Some(runner_core::protocol::MissionPhase::Working),
        }];
        store
            .settings
            .sidebar
            .view_mut(PresetKind::AllHosts)
            .unwrap()
            .pinned_section = true;
        cx.notify();
    });

    let make_host_ov = |label: &str, pinned_tab: bool, with_sidebar: bool| {
        let mut ov = empty_overview();
        ov.sessions.insert(
            "shared-sess".into(),
            make_remote_session(
                &format!("{label} Chat"),
                SessionKind::Chat,
                Status::Idle,
                None,
            ),
        );
        ov.sessions.insert(
            "m-slot".into(),
            make_remote_session("Slot", SessionKind::Chat, Status::Working, None),
        );
        ov.tabs = vec![make_remote_tab(
            "shared-tab",
            &format!("{label} Chat"),
            "shared-sess",
            None,
            pinned_tab,
        )];
        ov.missions = vec![make_remote_mission(
            "shared-mission",
            &format!("{label} Linked Mission"),
            "m-slot",
            None,
            Some("shared-sess"),
            false,
        )];
        if with_sidebar {
            ov.sidebar = Some(vec![
                SidebarNode {
                    kind: SidebarNodeKind::Tab,
                    id: "shared-tab".into(),
                    parent: None,
                    position: 0,
                    pinned_position: pinned_tab.then_some(0),
                },
                SidebarNode {
                    kind: SidebarNodeKind::Mission,
                    id: "shared-mission".into(),
                    parent: None,
                    position: 1,
                    pinned_position: None,
                },
            ]);
        } else {
            // Older peer without explicit overview.sidebar tree.
            ov.sidebar = None;
        }
        ov
    };

    let ov_a = make_host_ov("Alpha", true, true);
    let ov_b = make_host_ov("Beta", false, false);
    fake.set_per_computer_overview("host-a", ov_a.clone());
    fake.set_per_computer_overview("host-b", ov_b.clone());
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections.insert("host-a".into(), Connection::Connected);
        c.overviews.insert("host-a".into(), ov_a);
        c.connections.insert("host-b".into(), Connection::Connected);
        c.overviews.insert("host-b".into(), ov_b);
        c.connections.insert("host-off".into(), Connection::Offline);
        c.connections
            .insert("host-revoked".into(), Connection::Revoked);
        cx.notify();
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-ids");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    wait_for_computers(
        &mut visual,
        &clients,
        &["self", "host-a", "host-b", "host-off", "host-revoked"],
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.tabs = TabSet::from_rows(&store.read(cx).nodes);
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // Expected order:
    // PINNED: local:shared-tab (1), local:shared-mission (2), remote:host-a:shared-tab (3), remote:host-a:shared-mission (4)
    // Local: local:local-extra-tab (5)
    // Host Alpha: 0 unpinned items
    // Host Beta (older peer, sidebar=None): remote:host-b:shared-tab (6), remote:host-b:shared-mission (7)
    // Unavailable: host-off, host-revoked (0 shortcut numbers)
    let expected_keys = vec![
        "local:shared-tab",
        "local:shared-mission",
        "remote:host-a:shared-tab",
        "remote:host-a:shared-mission",
        "local:local-extra-tab",
        "remote:host-b:shared-tab",
        "remote:host-b:shared-mission",
    ];
    assert!(bounds_of(&mut visual, "ALL_HOSTS_UNAVAILABLE:host-off:Offline").is_some());
    assert!(bounds_of(&mut visual, "ALL_HOSTS_UNAVAILABLE:host-revoked:PairAgain").is_some());
    window
        .read_with(&visual, |root, cx| {
            let rows = root.sidebar.read(cx).test_numbered_shortcut_rows();
            let keys: Vec<&str> = rows.iter().map(|r| r.node_id.as_str()).collect();
            assert_eq!(keys, expected_keys);
            assert_eq!(
                rows[0].target,
                crate::surfaces::sidebar::SidebarActivationTarget::Tab {
                    tab_id: "shared-tab".into(),
                    session_id: "shared-sess".into(),
                }
            );
            assert_eq!(
                rows[2].target,
                crate::surfaces::sidebar::SidebarActivationTarget::RemoteTab {
                    computer_id: "host-a".into(),
                    tab_id: "shared-tab".into(),
                    session_id: "shared-sess".into(),
                }
            );
            assert_eq!(
                rows[5].target,
                crate::surfaces::sidebar::SidebarActivationTarget::RemoteTab {
                    computer_id: "host-b".into(),
                    tab_id: "shared-tab".into(),
                    session_id: "shared-sess".into(),
                }
            );
        })
        .unwrap();

    // Activate host-a (tab #3) and host-b (mission #7) via click vs shortcut and verify exact host+item!
    let host_a_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:host-a:shared-tab").unwrap();
    visual.simulate_click(host_a_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("host-a"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "shared-tab"
            ));
        })
        .unwrap();

    // Switch to local tab via shortcut 1, then back to host-a via shortcut 3, then host-b mission via shortcut 7.
    window
        .update(&mut visual, |root, window, cx| {
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab1);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_local());
            assert_eq!(root.tabs.active_tab_id(), Some("shared-tab"));
        })
        .unwrap();

    window
        .update(&mut visual, |root, window, cx| {
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab3);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("host-a"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "shared-tab"
            ));
        })
        .unwrap();

    window
        .update(&mut visual, |root, window, cx| {
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab7);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("host-b"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Mission(id)) if id == "shared-mission"
            ));
        })
        .unwrap();

    // Collapse ONLY local's "shared-tab" link group -> local:shared-mission hides while
    // remote:host-a:shared-mission stays visible and numbered!
    // First verify all three colliding-ID groups render the shared count button and keep
    // independent folding, focus, selection, and hover behavior.
    let local_toggle_sel = "LINK_GROUP_TOGGLE local:shared-tab";
    let host_a_toggle_sel = "LINK_GROUP_TOGGLE remote:host-a:shared-tab";
    let host_b_toggle_sel = "LINK_GROUP_TOGGLE remote:host-b:shared-tab";
    for sel in [local_toggle_sel, host_a_toggle_sel, host_b_toggle_sel] {
        let toggle = bounds_of(&mut visual, sel)
            .unwrap_or_else(|| panic!("All Hosts must render trailing count button {sel}"));
        assert!(
            (toggle.size.width - px(48.)).abs() <= px(1.)
                && (toggle.size.height - px(28.)).abs() <= px(1.),
            "{sel}: expected 48x28 target, got {toggle:?}"
        );
    }
    assert!(
        bounds_of(&mut visual, "LINK_GROUP_PILL local:shared-tab Expanded 1").is_some()
            && bounds_of(
                &mut visual,
                "LINK_GROUP_PILL remote:host-a:shared-tab Expanded 1"
            )
            .is_some()
            && bounds_of(
                &mut visual,
                "LINK_GROUP_PILL remote:host-b:shared-tab Expanded 1"
            )
            .is_some(),
        "All Hosts local, pinned remote, and unpinned remote groups all show Expanded 1 pills"
    );

    // Select host-a:shared-tab and focus root; clicking local's count button must fold ONLY
    // local's group while keeping host-a:shared-tab selected and focused!
    window
        .update(&mut visual, |root, window, cx| {
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab3);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("host-a"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "shared-tab"
            ));
        })
        .unwrap();

    // Hover local count button -> suppresses ALL_HOSTS_ACTIONS; hover title -> shows it.
    let local_toggle = bounds_of(&mut visual, local_toggle_sel).unwrap();
    visual.simulate_mouse_move(local_toggle.center(), None, Default::default());
    refresh_and_render(&mut visual);
    assert!(
        bounds_of(&mut visual, "ALL_HOSTS_ACTIONS:local:shared-tab").is_none(),
        "hovering count button in All Hosts keeps chat status instead of swapping to menu button"
    );
    let local_title = bounds_of(&mut visual, "ALL_HOSTS_TITLE:local:shared-tab").unwrap();
    visual.simulate_mouse_move(local_title.center(), None, Default::default());
    refresh_and_render(&mut visual);
    assert!(
        bounds_of(&mut visual, "ALL_HOSTS_ACTIONS:local:shared-tab").is_some(),
        "hovering chat title in All Hosts still reveals row actions"
    );

    // Click local's count button icon -> folds only local ("shared-tab"), keeps host-a selected,
    // keeps location line visible, and never collapses host-a or host-b!
    let local_icon = bounds_of(&mut visual, "LINK_GROUP_TOGGLE_ICON local:shared-tab").unwrap();
    visual.simulate_click(local_icon.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(
                root.remote_client.computer_id(),
                Some("host-a"),
                "clicking local count button in All Hosts must preserve active remote host"
            );
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "shared-tab"
            ));
            let collapsed = &root
                .sidebar
                .read(cx)
                .settings(cx)
                .sidebar_collapsed_link_groups;
            assert!(collapsed.contains("shared-tab"));
            assert!(!collapsed.contains("remote:host-a:shared-tab"));
            assert!(!collapsed.contains("remote:host-b:shared-tab"));
        })
        .unwrap();
    assert!(
        bounds_of(&mut visual, "ACTIVE_LOCATION local:shared-tab").is_some()
            && bounds_of(&mut visual, "LINK_GROUP_SUMMARY local:shared-tab").is_none(),
        "folding local group in All Hosts keeps location line and renders no summary line"
    );
    // Click host-b's count button chevron -> folds ONLY host-b ("remote:host-b:shared-tab"),
    // then click its count number to unfold it again, preserving host-a selection throughout!
    let host_b_chevron = bounds_of(
        &mut visual,
        "LINK_GROUP_TOGGLE_CHEVRON remote:host-b:shared-tab",
    )
    .unwrap();
    visual.simulate_click(host_b_chevron.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(root.remote_client.computer_id(), Some("host-a"));
            let collapsed = &root
                .sidebar
                .read(cx)
                .settings(cx)
                .sidebar_collapsed_link_groups;
            assert!(collapsed.contains("shared-tab"));
            assert!(!collapsed.contains("remote:host-a:shared-tab"));
            assert!(collapsed.contains("remote:host-b:shared-tab"));
        })
        .unwrap();
    let host_b_count = bounds_of(
        &mut visual,
        "LINK_GROUP_TOGGLE_COUNT remote:host-b:shared-tab 1",
    )
    .unwrap();
    visual.simulate_click(host_b_count.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(root.remote_client.computer_id(), Some("host-a"));
            let collapsed = &root
                .sidebar
                .read(cx)
                .settings(cx)
                .sidebar_collapsed_link_groups;
            assert!(collapsed.contains("shared-tab"));
            assert!(!collapsed.contains("remote:host-b:shared-tab"));
        })
        .unwrap();
    window
        .read_with(&visual, |root, cx| {
            let keys: Vec<&str> = root
                .sidebar
                .read(cx)
                .test_numbered_shortcut_rows()
                .iter()
                .map(|r| r.node_id.as_str())
                .collect();
            assert_eq!(
                keys,
                vec![
                    "local:shared-tab",
                    "remote:host-a:shared-tab",
                    "remote:host-a:shared-mission",
                    "local:local-extra-tab",
                    "remote:host-b:shared-tab",
                    "remote:host-b:shared-mission",
                ],
                "local link collapse must not collapse remote host with identical tab ID"
            );
        })
        .unwrap();

    // Verify live titles and project paths stay strictly host-scoped even when session IDs collide.
    let mut local_live = std::collections::HashMap::new();
    local_live.insert("shared-sess".into(), "Local Live Title".into());
    let mut remote_live = std::collections::HashMap::new();
    remote_live.insert("shared-sess".into(), "Alpha Live Title".into());
    let mut remote_paths = std::collections::HashMap::new();
    remote_paths.insert("proj-shared".into(), Some("/Users/alpha/proj".into()));
    let snapshot = crate::surfaces::sidebar::all_hosts::AllHostsWindowSnapshot {
        active_remote: Some(
            crate::surfaces::sidebar::all_hosts::ActiveRemoteHostSnapshot {
                computer_id: "host-a".into(),
                archiving_sessions: Default::default(),
                archiving_missions: Default::default(),
                layouts: Default::default(),
                project_paths: remote_paths,
                live_titles: remote_live,
            },
        ),
        pending_remote_archives: Default::default(),
        local_live_titles: local_live,
    };
    assert_eq!(
        snapshot
            .live_title_for_host(&AllHostsKey::Local, "shared-sess")
            .as_deref(),
        Some("Local Live Title")
    );
    assert_eq!(
        snapshot
            .live_title_for_host(&AllHostsKey::Remote("host-a".into()), "shared-sess")
            .as_deref(),
        Some("Alpha Live Title")
    );
    assert_eq!(
        snapshot.live_title_for_host(&AllHostsKey::Remote("host-b".into()), "shared-sess"),
        None,
        "live titles from local or active remote host must never leak onto another remote host with identical session ID"
    );

    // Collapse PINNED section -> all pinned items skipped; local:local-extra-tab becomes #1.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar_collapsed_active_groups
                    .insert("pinned".into());
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            let keys: Vec<&str> = root
                .sidebar
                .read(cx)
                .test_numbered_shortcut_rows()
                .iter()
                .map(|r| r.node_id.as_str())
                .collect();
            assert_eq!(
                keys,
                vec![
                    "local:local-extra-tab",
                    "remote:host-b:shared-tab",
                    "remote:host-b:shared-mission",
                ]
            );
        })
        .unwrap();

    // Host isolation under archive + status filter: a local mission archiving with bare ID
    // `shared-stopped-m` must NOT mark a stopped, unlinked, unpinned peer mission with the same
    // bare ID as Working or archiving under either Running-only or Stopped-only filters.
    let ts = chrono::Utc::now();
    store.update(&mut visual, |store, cx| {
        store.nodes.push(runner_core::protocol::node::NodeRow {
            id: "local-stopped-m-node".into(),
            parent_id: None,
            node_type: runner_core::protocol::node::NodeType::Mission,
            name: None,
            ref_id: Some("shared-stopped-m".into()),
            layout: None,
            position: 5,
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-20T01:05:00Z".into(),
        });
        store
            .missions
            .push(runner_core::protocol::mission::MissionSummary {
                session_statuses: vec![(
                    "local-stopped-slot".into(),
                    AgentStatus {
                        lifecycle: Lifecycle::Stopped,
                        ..Default::default()
                    },
                )],
                mission: runner_core::protocol::model::Mission {
                    id: "shared-stopped-m".into(),
                    crew_id: None,
                    project_id: None,
                    title: "Local Stopped Archiving Mission".into(),
                    status: runner_core::protocol::model::MissionStatus::Completed,
                    goal_override: None,
                    cwd: Some("/tmp/local".into()),
                    started_at: ts,
                    stopped_at: Some(ts),
                    pinned_at: None,
                    archived_at: None,
                    linked_chat: None,
                },
                crew_name: None,
                pending_ask_count: 0,
                any_session_live: false,
                all_sessions_live: false,
                activity: None,
                phase: Some(runner_core::protocol::MissionPhase::Ended),
            });
        cx.notify();
    });
    let mut ov_b_with_stopped = make_host_ov("Beta", false, false);
    ov_b_with_stopped.sessions.insert(
        "b-stopped-slot".into(),
        make_remote_session("Stopped Slot", SessionKind::Chat, Status::Stopped, None),
    );
    let mut peer_stopped_m = make_remote_mission(
        "shared-stopped-m",
        "Beta Stopped Unlinked Mission",
        "b-stopped-slot",
        None,
        None,
        false,
    );
    peer_stopped_m.state = MissionState::Stopped;
    peer_stopped_m.phase = Some(runner_core::companion::MissionPhase::Ended);
    ov_b_with_stopped.missions.insert(0, peer_stopped_m);
    fake.set_per_computer_overview("host-b", ov_b_with_stopped.clone());
    clients.update(&mut visual, |c, cx| {
        c.overviews.insert("host-b".into(), ov_b_with_stopped);
        cx.notify();
    });
    window
        .update(&mut visual, |root, _, cx| {
            root.set_sidebar_mission_archiving("shared-stopped-m".into(), true, cx);
        })
        .unwrap();

    // Under Running-only: local:local-stopped-m-node stays (archiving), while remote:host-b:shared-stopped-m
    // stays out and does NOT displace remote:host-b:shared-tab (#3).
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .statuses = StatusFlags {
                    running: true,
                    attention: false,
                    stopped: false,
                };
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            let keys: Vec<&str> = root
                .sidebar
                .read(cx)
                .test_numbered_shortcut_rows()
                .iter()
                .map(|r| r.node_id.as_str())
                .collect();
            assert_eq!(
                keys,
                vec![
                    "local:local-extra-tab",
                    "local:local-stopped-m-node",
                    "remote:host-b:shared-tab",
                    "remote:host-b:shared-mission",
                ],
                "local archiving mission ID must not pull stopped same-ID peer mission into Running-only"
            );
        })
        .unwrap();
    assert!(
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:host-b:shared-stopped-m").is_none(),
        "stopped peer mission with colliding local archiving ID must remain hidden under Running-only"
    );
    let beta_tab_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:host-b:shared-tab").unwrap();
    visual.simulate_click(beta_tab_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("host-b"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "shared-tab"
            ));
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.select_remote_item(RemoteItem::Mission("shared-mission".into()), cx);
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab3);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("host-b"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "shared-tab"
            ));
        })
        .unwrap();

    // Under Stopped-only: remote:host-b:shared-stopped-m stays visible with non-archiving Ended
    // indicator, and click vs shortcut #2 (after local:local-stopped-m-node which stays archiving)
    // both activate host-b's shared-stopped-m.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .statuses = StatusFlags {
                    running: false,
                    attention: false,
                    stopped: true,
                };
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            let keys: Vec<&str> = root
                .sidebar
                .read(cx)
                .test_numbered_shortcut_rows()
                .iter()
                .map(|r| r.node_id.as_str())
                .collect();
            assert_eq!(
                keys,
                vec!["remote:host-b:shared-stopped-m"],
                "stopped peer mission must stay present as #1 under Stopped-only while local same-ID mission archives"
            );
        })
        .unwrap();
    assert!(
        bounds_of(
            &mut visual,
            "MISSION_STATE remote:host-b:shared-stopped-m Ended"
        )
        .is_some(),
        "peer mission trailing indicator must stay Ended rather than borrowing local archiving spinner"
    );
    let peer_stopped_bounds = bounds_of(
        &mut visual,
        "ALL_HOSTS_TITLE:remote:host-b:shared-stopped-m",
    )
    .unwrap();
    visual.simulate_click(peer_stopped_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("host-b"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Mission(id)) if id == "shared-stopped-m"
            ));
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.select_remote_item(RemoteItem::Tab("shared-tab".into()), cx);
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab1);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("host-b"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Mission(id)) if id == "shared-stopped-m"
            ));
        })
        .unwrap();
}

#[test]
fn all_hosts_single_projection_per_paint_no_stale_hints_hidden_and_view_switch_before_paint() {
    use crate::surfaces::sidebar::projection_metrics::measure;
    use runner_core::companion::{SidebarNode, SidebarNodeKind, SplitDirection};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.25:4800"),
        None,
    );
    fake.set_computers(vec![self_comp, win_pc]);

    let (loc_run, loc_idle, _, loc_pin, _) = seed_local_workspace(&store, &mut cx);
    let mut ov = empty_overview();
    ov.sessions.insert(
        "rs1".into(),
        make_remote_session("Remote Pane 1", SessionKind::Chat, Status::Idle, None),
    );
    ov.sessions.insert(
        "rs2".into(),
        make_remote_session("Remote Pane 2", SessionKind::Chat, Status::Idle, None),
    );
    ov.tabs = vec![Tab {
        id: "rtab-split".into(),
        name: "Remote Split".into(),
        project: None,
        pinned: false,
        panes: Pane::Split {
            split: SplitDirection::Row,
            sizes: [0.5, 0.5],
            a: Box::new(Pane::Leaf {
                session: Some("rs1".into()),
            }),
            b: Box::new(Pane::Leaf {
                session: Some("rs2".into()),
            }),
        },
        shells: Vec::new(),
        has_local_files: false,
    }];
    ov.sidebar = Some(vec![SidebarNode {
        kind: SidebarNodeKind::Tab,
        id: "rtab-split".into(),
        parent: None,
        position: 0,
        pinned_position: None,
    }]);
    fake.set_per_computer_overview("win-pc", ov.clone());
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), ov);
        cx.notify();
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-single-paint");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_all_hosts(window, cx);
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "rtab-split".into(),
                "rs2".into(),
                window,
                cx,
            );
            root.sidebar.update(cx, |sidebar, cx| {
                sidebar.set_test_shortcut_pills_shown(cx);
            });
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // 1. One expanded All Hosts paint builds the projection and index exactly once (no duplicate pre-render walk).
    let (_, paint_metrics) = measure(|| {
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    });
    assert_eq!(
        paint_metrics.all_hosts_projection_builds, 1,
        "expanded All Hosts paint must build exactly one projection: {paint_metrics:?}"
    );
    assert_eq!(
        paint_metrics.index_builds, 1,
        "expanded All Hosts paint must build SidebarProjectionIndex once: {paint_metrics:?}"
    );
    assert!(paint_metrics.rendered_rows > 0);
    assert!(paint_metrics.shortcut_rows_walked <= 9);

    // 2. Direct Sidebar repaint after host collapse updates shortcut pills immediately with no stale hints.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar_collapsed_hosts
                    .insert(LOCAL_HOST_COLLAPSE_KEY.into());
                true
            },
            false,
            cx,
        );
    });
    let (_, collapse_paint) = measure(|| {
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    });
    assert_eq!(collapse_paint.all_hosts_projection_builds, 1);
    assert_eq!(collapse_paint.index_builds, 1);
    window
        .read_with(&visual, |root, cx| {
            let s = root.sidebar.read(cx);
            assert_eq!(
                s.test_tab_index_by_node().get("remote:win-pc:rtab-split"),
                Some(&1),
                "collapsing local host must renumber remote split to #1 during Sidebar paint without stale hints"
            );
        })
        .unwrap();
    assert!(visual.debug_bounds("SIDEBAR_SHORTCUT_1").is_some());
    assert!(visual.debug_bounds("SIDEBAR_SHORTCUT_2").is_none());

    // 3. Reentrant-safe update + shortcuts while sidebar is collapsed/hidden and after view change before repaint.
    window
        .update(&mut visual, |root, window, cx| {
            root.set_sidebar_collapsed(true, false, cx);
            // Calling sync_sidebar_shortcut_rows while NativeRoot is mutably borrowed and viewing
            // an active remote split must not reentrantly read NativeRoot and must preserve rs2 focus.
            root.sync_sidebar_shortcut_rows(cx);
            let rows = root.sidebar.read(cx).test_numbered_shortcut_rows();
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows[0].target,
                crate::surfaces::sidebar::SidebarActivationTarget::RemoteTab {
                    computer_id: "win-pc".into(),
                    tab_id: "rtab-split".into(),
                    session_id: "rs2".into(),
                }
            );

            // Expand local host in settings while sidebar stays hidden, WITHOUT repainting.
            root.update_app_settings(cx, false, |settings| {
                settings
                    .sidebar_collapsed_hosts
                    .remove(LOCAL_HOST_COLLAPSE_KEY);
                true
            });
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    // Dispatch SelectTab1 BEFORE any repaint -> must rebuild on current inputs and activate local running tab.
    visual.dispatch_action(crate::SelectTab1);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.remote_client.is_local(),
                "hidden All Hosts shortcut after collapse change before repaint must activate local host"
            );
            assert_eq!(root.tabs.active_tab_id(), Some(loc_run.as_str()));
        })
        .unwrap();

    // Switch view All Hosts -> Projects while hidden and immediately dispatch SelectTab1 BEFORE repaint:
    // Projects puts pinned tab `loc_pin` first (unlike All Hosts with pinned_section=false).
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
            root.set_sidebar_collapsed(true, false, cx);
            root.root_focus.focus(window, cx);
            let _ = &loc_idle;
        })
        .unwrap();
    visual.dispatch_action(crate::SelectTab1);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_local());
            assert_eq!(
                root.tabs.active_tab_id(),
                Some(loc_pin.as_str()),
                "view switch before paint while hidden must activate Projects #1 (pinned tab)"
            );
        })
        .unwrap();
}

/// Deterministic before/after scale verification across 10, 100, and 1,000 rows:
/// - Expanded All Hosts paint builds 1 projection + 1 index, walks at most 9 shortcut rows,
///   performs 0 `overview.sidebar` clones, 0 source-collection copies, 0 linear helper scans,
///   and exactly N tab status scans (1 per tab, down from 4N baseline).
/// - Standalone `sync_sidebar_shortcut_rows` builds 1 projection + 1 index, walks at most 9 rows,
///   and performs 0 `overview.sidebar` clones and N tab status scans.
/// - Expanded Projects and Active paints through `NativeRoot` each build 1 projection + 1 index
///   (eliminating the duplicate pre-render shortcut walk) and 1 tab status scan per local tab.
#[test]
fn all_hosts_and_single_host_projection_work_counts_scale_linearly_at_10_100_1000_rows() {
    use crate::surfaces::sidebar::projection_metrics::measure;
    use runner_core::companion::{SidebarNode, SidebarNodeKind};

    let _theme = ThemeGuard::new();
    let mut all_hosts_paint_visits = Vec::new();
    let mut all_hosts_sync_visits = Vec::new();

    for n in [10usize, 100, 1_000] {
        let local_n = n / 2;
        let remote_n = n - local_n;

        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

        let self_comp = Computer {
            id: "self".into(),
            name: "My Mac".into(),
            is_self: true,
            online: true,
            fingerprint: "local-fp".into(),
            ..Default::default()
        };
        let host_a = make_computer(
            "win-pc",
            "Win PC",
            "windows",
            true,
            true,
            Some("192.168.1.30:4800"),
            None,
        );
        fake.set_computers(vec![self_comp, host_a]);

        let mut ov = empty_overview();
        ov.projects.push(runner_core::companion::Project {
            id: "rproj".into(),
            name: "RemoteProj".into(),
        });
        let mut rsidebar = vec![SidebarNode {
            kind: SidebarNodeKind::Project,
            id: "rproj".into(),
            parent: None,
            position: 0,
            pinned_position: None,
        }];
        for i in 0..remote_n {
            let sid = format!("rs-{i}");
            let tid = format!("rt-{i}");
            ov.sessions.insert(
                sid.clone(),
                make_remote_session(&format!("R{i}"), SessionKind::Chat, Status::Idle, None),
            );
            ov.tabs.push(make_remote_tab(
                &tid,
                &format!("RTab {i}"),
                &sid,
                Some("rproj"),
                false,
            ));
            rsidebar.push(SidebarNode {
                kind: SidebarNodeKind::Tab,
                id: tid,
                parent: Some("rproj".into()),
                position: (i + 1) as i64,
                pinned_position: None,
            });
        }
        ov.sidebar = Some(rsidebar);
        if n == 10 {
            // Positive control: prove `remote_sidebar_nodes_copies` fires when `sidebar_nodes`
            // clones a present `overview.sidebar` Vec, so the `== 0` assertions below catch regressions.
            let (_, m_control) = measure(|| crate::surfaces::remote_client::sidebar_nodes(&ov));
            assert_eq!(
                m_control.remote_sidebar_nodes_copies, 1,
                "positive control must record overview.sidebar Vec clone: {m_control:?}"
            );
        }
        fake.set_per_computer_overview("win-pc", ov.clone());

        store.update(&mut cx, |store, cx| {
            let proj = runner_daemon::ops::project::project_create(
                &store.test_core,
                "LocalProj".into(),
                None,
            )
            .unwrap();
            let conn = store.test_core.db.get().unwrap();
            let proj_node_id = runner_daemon::repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
                .unwrap()
                .id;
            let mut sql = String::from(
                "INSERT OR IGNORE INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
                 VALUES ('r-scale', 'r-scale', 'Scale', 'claude', 'claude', '2026-10-06T00:00:00Z', '2026-10-06T00:00:00Z');",
            );
            for i in 0..local_n {
                sql.push_str(&format!(
                    "INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command, title)
                     VALUES ('ls-{i}', 'r-scale', NULL, NULL, 'running', 'claude', 'claude', 'L{i}');"
                ));
            }
            conn.execute_batch(&sql).unwrap();
            for i in 0..local_n {
                let sid = format!("ls-{i}");
                let layout = PaneLayout::single(Some(&sid), &[]);
                runner_daemon::repo::node::create_tab(
                    &conn,
                    Some(&proj_node_id),
                    &format!("LTab {i}"),
                    (i + 1) as i64,
                    &layout.serialize().unwrap(),
                )
                .unwrap();
            }
            store.refresh_sessions(cx);
            store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
            store.projects = runner_daemon::repo::project::list(&conn).unwrap();
            cx.notify();
            store.update_settings(
                |settings| {
                    settings.sidebar_collapsed_hosts.clear();
                    settings.sidebar_collapsed_projects.clear();
                    settings.sidebar_projects_open = true;
                    settings.sidebar_chats_open = true;
                    settings.sidebar_collapsed_active_groups.clear();
                    if let Some(v) = settings.sidebar.view_mut(PresetKind::AllHosts) {
                        v.statuses = crate::app_settings::StatusFlags::all();
                    }
                    true
                },
                false,
                cx,
            );
        });
        clients.update(&mut cx, |c, cx| {
            c.refresh(cx);
            c.connections.insert("win-pc".into(), Connection::Connected);
            c.overviews.insert("win-pc".into(), ov);
            cx.notify();
        });

        let window = add_window(&mut cx, &store, temp.path(), "all-hosts-scale");
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(1200.), px(900.)));
        wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);

        window
            .update(&mut visual, |root, window, cx| {
                root.apply_tab_rows(cx);
                root.choose_all_hosts(window, cx);
                root.set_sidebar_collapsed(false, false, cx);
            })
            .unwrap();
        refresh_and_render(&mut visual);

        // 1. Expanded All Hosts paint through NativeRoot.
        let (_, m_paint) = measure(|| {
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        });
        assert_eq!(
            m_paint.all_hosts_projection_builds, 1,
            "N={n} All Hosts paint must build 1 projection: {m_paint:?}"
        );
        assert_eq!(
            m_paint.index_builds, 1,
            "N={n} All Hosts paint must build 1 index: {m_paint:?}"
        );
        assert_eq!(m_paint.rendered_rows, n, "N={n} rendered rows: {m_paint:?}");
        assert_eq!(
            m_paint.shortcut_rows_walked, 9,
            "N={n} All Hosts paint shortcut walk must cap at 9: {m_paint:?}"
        );
        assert_eq!(m_paint.remote_sidebar_nodes_copies, 0, "{m_paint:?}");
        assert_eq!(m_paint.source_collection_copies(), 0, "{m_paint:?}");
        assert_eq!(m_paint.linear_helper_scans, 0, "{m_paint:?}");
        assert_eq!(
            m_paint.tab_status_scans, n,
            "N={n} All Hosts paint must scan each tab status once: {m_paint:?}"
        );
        assert!(
            m_paint.lookup_visits <= 6 * n + 64,
            "N={n} All Hosts paint lookup visits must stay linear: {m_paint:?}"
        );
        all_hosts_paint_visits.push(m_paint.lookup_visits);

        // 2. Standalone sync_sidebar_shortcut_rows in All Hosts.
        let (_, m_sync) = measure(|| {
            window
                .update(&mut visual, |root, _, cx| {
                    root.sync_sidebar_shortcut_rows(cx);
                })
                .unwrap();
        });
        assert_eq!(m_sync.all_hosts_projection_builds, 1, "{m_sync:?}");
        assert_eq!(m_sync.index_builds, 1, "{m_sync:?}");
        assert_eq!(m_sync.shortcut_rows_walked, 9, "{m_sync:?}");
        assert_eq!(m_sync.remote_sidebar_nodes_copies, 0, "{m_sync:?}");
        assert_eq!(m_sync.source_collection_copies(), 0, "{m_sync:?}");
        assert_eq!(m_sync.linear_helper_scans, 0, "{m_sync:?}");
        assert_eq!(m_sync.tab_status_scans, n, "{m_sync:?}");
        assert!(
            m_sync.lookup_visits <= 6 * n + 64,
            "N={n} All Hosts sync lookup visits must stay linear: {m_sync:?}"
        );
        all_hosts_sync_visits.push(m_sync.lookup_visits);

        // 3. Expanded Projects paint through NativeRoot (single projection, no duplicate pre-render walk).
        window
            .update(&mut visual, |root, window, cx| {
                root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
            })
            .unwrap();
        refresh_and_render(&mut visual);
        let (_, m_proj) = measure(|| {
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        });
        assert_eq!(m_proj.workspace_projection_builds, 1, "{m_proj:?}");
        assert_eq!(m_proj.index_builds, 1, "{m_proj:?}");
        assert_eq!(m_proj.rendered_rows, local_n, "{m_proj:?}");
        assert_eq!(
            m_proj.shortcut_rows_walked,
            local_n.min(9),
            "N={n} Projects paint shortcut walk must cap at 9: {m_proj:?}"
        );
        assert_eq!(m_proj.source_collection_copies(), 0, "{m_proj:?}");
        assert_eq!(m_proj.linear_helper_scans, 0, "{m_proj:?}");
        assert_eq!(m_proj.tab_status_scans, local_n, "{m_proj:?}");

        // 4. Expanded Active paint through NativeRoot (single projection, single tab status scan).
        window
            .update(&mut visual, |root, window, cx| {
                root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
            })
            .unwrap();
        refresh_and_render(&mut visual);
        let (_, m_active) = measure(|| {
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        });
        assert_eq!(m_active.active_projection_builds, 1, "{m_active:?}");
        assert_eq!(m_active.index_builds, 1, "{m_active:?}");
        assert_eq!(m_active.rendered_rows, local_n, "{m_active:?}");
        assert_eq!(
            m_active.shortcut_rows_walked,
            local_n.min(9),
            "N={n} Active paint shortcut walk must cap at 9: {m_active:?}"
        );
        assert_eq!(m_active.source_collection_copies(), 0, "{m_active:?}");
        assert_eq!(m_active.linear_helper_scans, 0, "{m_active:?}");
        assert_eq!(m_active.tab_status_scans, local_n, "{m_active:?}");
    }

    assert!(
        all_hosts_paint_visits[2] <= all_hosts_paint_visits[1] * 12,
        "All Hosts paint lookup visits scaled super-linearly: {all_hosts_paint_visits:?}"
    );
    assert!(
        all_hosts_sync_visits[2] <= all_hosts_sync_visits[1] * 12,
        "All Hosts sync lookup visits scaled super-linearly: {all_hosts_sync_visits:?}"
    );
}

/// Covers Active and Projects shared-index parity:
/// 1. Local Projects host-only Files tab resolves its parent project name through `SidebarProjectionIndex`
///    with zero linear scans, and both clicking the row and `SelectTab1` activate the Files tab.
/// 2. Older peer (`overview.sidebar == None`) preserves project grouping, pins, linked missions,
///    and All Hosts shortcut ordering (default and pinned-section).
/// 3. Single-host remote Active and Projects views on the older peer build one projection/index per paint,
///    and both clicking the split row and dispatching `SelectTab1` preserve focused pane 2 (`old-s2`)
///    after `focus_pane`.
#[test]
fn active_and_projects_shared_indexing_preserves_files_only_older_peer_pins_and_split_focus_parity()
{
    use crate::surfaces::sidebar::projection_metrics::measure;
    use runner_core::companion::SplitDirection;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let legacy_peer = make_computer(
        "old-peer",
        "Legacy Peer",
        "windows",
        true,
        true,
        Some("192.168.1.40:4800"),
        None,
    );
    fake.set_computers(vec![self_comp, legacy_peer]);

    // Build an older-peer overview with `sidebar: None`, 1 project, 1 pinned idle split tab,
    // 1 linked mission, and 1 unpinned chat tab.
    let mut ov = empty_overview();
    ov.sidebar = None;
    ov.projects.push(runner_core::companion::Project {
        id: "p-old".into(),
        name: "LegacyRepo".into(),
    });
    ov.sessions.insert(
        "old-s1".into(),
        make_remote_session("Old Pane 1", SessionKind::Chat, Status::Idle, None),
    );
    ov.sessions.insert(
        "old-s2".into(),
        make_remote_session("Old Pane 2", SessionKind::Chat, Status::Idle, None),
    );
    ov.sessions.insert(
        "old-other".into(),
        make_remote_session("Old Other", SessionKind::Chat, Status::Idle, None),
    );
    ov.sessions.insert(
        "old-m-slot".into(),
        make_remote_session("Old Slot", SessionKind::Chat, Status::Working, None),
    );
    ov.tabs.push(Tab {
        id: "old-split".into(),
        name: "Legacy Split".into(),
        project: Some("p-old".into()),
        pinned: true,
        panes: Pane::Split {
            split: SplitDirection::Row,
            sizes: [0.5, 0.5],
            a: Box::new(Pane::Leaf {
                session: Some("old-s1".into()),
            }),
            b: Box::new(Pane::Leaf {
                session: Some("old-s2".into()),
            }),
        },
        shells: Vec::new(),
        has_local_files: false,
    });
    ov.tabs.push(make_remote_tab(
        "old-tab-2",
        "Legacy Chat 2",
        "old-other",
        Some("p-old"),
        false,
    ));
    ov.missions.push(make_remote_mission(
        "old-mission",
        "Legacy Mission",
        "old-m-slot",
        Some("p-old"),
        Some("old-s1"),
        false,
    ));
    fake.set_per_computer_overview("old-peer", ov.clone());

    let (files_tab_id, local_chat_tab_id) = store.update(&mut cx, |store, cx| {
        let proj = runner_daemon::ops::project::project_create(
            &store.test_core,
            "HostFilesProject".into(),
            Some(temp.path().to_string_lossy().into_owned()),
        )
        .unwrap();
        let conn = store.test_core.db.get().unwrap();
        let proj_node_id = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
            .unwrap()
            .id;
        let files_layout = PaneLayout::single_app(runner_core::pane_layout::PaneApp::Files(
            runner_core::pane_layout::FilesPaneState {
                root: temp.path().to_path_buf(),
                tree_filter: None,
                navigator: runner_core::pane_layout::FilesPaneNavigator::Files,
            },
        ));
        let files_tab = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_node_id),
            "",
            0,
            &files_layout.serialize().unwrap(),
        )
        .unwrap();
        conn.execute_batch(
            "INSERT OR IGNORE INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
             VALUES ('r-local', 'r-local', 'Local', 'claude', 'claude', '2026-10-06T00:00:00Z', '2026-10-06T00:00:00Z');
             INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command, title)
             VALUES ('loc-c1', 'r-local', NULL, NULL, 'running', 'claude', 'claude', 'Local Chat');",
        )
        .unwrap();
        let chat_layout = PaneLayout::single(Some("loc-c1"), &[]);
        let chat_tab = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_node_id),
            "Local Chat",
            1,
            &chat_layout.serialize().unwrap(),
        )
        .unwrap();
        store.refresh_sessions(cx);
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.projects = runner_daemon::repo::project::list(&conn).unwrap();
        cx.notify();
        store.update_settings(
            |settings| {
                settings.sidebar.current = SidebarSelection::View(PresetKind::Projects);
                settings.sidebar_projects_open = true;
                settings.sidebar_chats_open = true;
                settings.sidebar_collapsed_projects.clear();
                settings.sidebar_collapsed_active_groups.clear();
                settings.sidebar_collapsed_hosts.clear();
                true
            },
            false,
            cx,
        );
        (files_tab.id, chat_tab.id)
    });
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections
            .insert("old-peer".into(), Connection::Connected);
        c.overviews.insert("old-peer".into(), ov);
        cx.notify();
    });

    let window = add_window(&mut cx, &store, temp.path(), "shared-index-parity");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    wait_for_computers(&mut visual, &clients, &["self", "old-peer"]);

    // 1. Local Projects with host-only Files tab: 0 linear scans, 1 projection build, #1 == Files tab.
    window
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
            root.set_sidebar_collapsed(false, false, cx);
            assert!(root.tabs.activate(&local_chat_tab_id));
            root.route = AppRoute::Chat;
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let (_, m_files) = measure(|| {
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    });
    assert_eq!(m_files.workspace_projection_builds, 1, "{m_files:?}");
    assert_eq!(m_files.index_builds, 1, "{m_files:?}");
    assert_eq!(m_files.tab_status_scans, 2, "{m_files:?}");
    // Measure Sidebar directly (outside NativeRoot borrow, matching real GPUI render order)
    // so NativeRoot's active chat pane header lookup is isolated from Sidebar.
    let sidebar_handle = window
        .read_with(&visual, |root, _| root.sidebar.clone())
        .unwrap();
    let (_, m_sidebar_files) = visual.update(|window, cx| {
        measure(|| {
            sidebar_handle.update(cx, |sidebar, cx| {
                let _ = sidebar.render_sidebar_contents(window, cx);
            });
        })
    });
    assert_eq!(
        m_sidebar_files.linear_helper_scans, 0,
        "host-only Files tab must resolve project name via SidebarProjectionIndex: {m_sidebar_files:?}"
    );
    assert_eq!(m_sidebar_files.workspace_projection_builds, 1);
    assert_eq!(m_sidebar_files.index_builds, 1);
    assert_eq!(m_sidebar_files.tab_status_scans, 2);
    // Real click on the host-only Files row activates `files_tab_id`.
    let files_row_bounds = bounds_of(&mut visual, "SIDEBAR_ITEM_TITLE:HostFilesProject")
        .expect("host-only Files row rendered with project name");
    visual.simulate_click(files_row_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(
                root.tabs.active_tab_id(),
                Some(files_tab_id.as_str()),
                "clicking host-only Files row in Projects must activate files_tab_id"
            );
        })
        .unwrap();

    // Switch back to local chat, then dispatch SelectTab1 -> must match click destination.
    window
        .update(&mut visual, |root, window, cx| {
            let rows = root.sidebar.read(cx).test_numbered_shortcut_rows();
            assert_eq!(
                rows[0].target,
                crate::surfaces::sidebar::SidebarActivationTarget::Tab {
                    tab_id: files_tab_id.clone(),
                    session_id: String::new(),
                }
            );
            assert!(root.tabs.activate(&local_chat_tab_id));
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    visual.dispatch_action(crate::SelectTab1);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.tabs.active_tab_id(), Some(files_tab_id.as_str()));
        })
        .unwrap();

    // 2. Older peer (`overview.sidebar == None`) in All Hosts: single projection build, host-only
    // Files tab excluded from All Hosts, and older-peer linked/pinned order preserved.
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let (_, m_old_ah) = measure(|| {
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    });
    assert_eq!(m_old_ah.all_hosts_projection_builds, 1, "{m_old_ah:?}");
    assert_eq!(m_old_ah.index_builds, 1, "{m_old_ah:?}");
    window
        .read_with(&visual, |root, cx| {
            let rows = root.sidebar.read(cx).test_numbered_shortcut_rows();
            let keys: Vec<&str> = rows.iter().map(|r| r.node_id.as_str()).collect();
            let expected_local = format!("local:{local_chat_tab_id}");
            assert_eq!(
                keys,
                vec![
                    expected_local.as_str(),
                    "remote:old-peer:old-split",
                    "remote:old-peer:old-mission",
                    "remote:old-peer:old-tab-2",
                ],
                "All Hosts keeps host-only Files tab out of All Hosts and preserves older-peer linked order: {keys:?}"
            );
        })
        .unwrap();
    // With Pinned section enabled in All Hosts, older-peer pinned split + linked mission move above local.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                if let Some(v) = settings.sidebar.view_mut(PresetKind::AllHosts) {
                    v.pinned_section = true;
                }
                true
            },
            false,
            cx,
        );
    });
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, cx| {
            let rows = root.sidebar.read(cx).test_numbered_shortcut_rows();
            let keys: Vec<&str> = rows.iter().map(|r| r.node_id.as_str()).collect();
            let expected_local = format!("local:{local_chat_tab_id}");
            assert_eq!(
                keys,
                vec![
                    "remote:old-peer:old-split",
                    "remote:old-peer:old-mission",
                    expected_local.as_str(),
                    "remote:old-peer:old-tab-2",
                ],
                "All Hosts pinned section lifts older-peer pinned split + linked mission to #1/#2: {keys:?}"
            );
        })
        .unwrap();

    // 3. Switch to single-host remote Active view on the older peer, focus pane 2 (`old-s2`)
    // via `focus_pane`, and verify real click and `SelectTab1` both target `old-split` + `old-s2`.
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_tab_from_all_hosts(
                "old-peer",
                "old-split".into(),
                "old-s1".into(),
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            root.all_hosts_mode = false;
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
            let pane2 = root
                .remote_client
                .tab_layout("old-split")
                .expect("old-split layout")
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("old-s2"))
                .expect("pane 2")
                .id
                .clone();
            root.focus_pane(&pane2, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let (_, m_old_active) = measure(|| {
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    });
    assert_eq!(m_old_active.active_projection_builds, 1, "{m_old_active:?}");
    assert_eq!(m_old_active.index_builds, 1, "{m_old_active:?}");
    assert_eq!(m_old_active.linear_helper_scans, 0, "{m_old_active:?}");

    window
        .update(&mut visual, |root, _, cx| {
            let rs = root.remote_client.sidebar().expect("remote sidebar");
            let rows = rs.read(cx).test_numbered_shortcut_rows();
            assert_eq!(
                rows[0].target,
                crate::surfaces::sidebar::SidebarActivationTarget::Tab {
                    tab_id: "old-split".into(),
                    session_id: "old-s2".into(),
                },
                "single-host remote Active shortcut #1 must preserve focused pane 2 after focus_pane"
            );
            assert_eq!(
                rows[1].target,
                crate::surfaces::sidebar::SidebarActivationTarget::Mission {
                    mission_id: "old-mission".into(),
                    project_id: Some("p-old".into()),
                }
            );
            // Switch away to old-tab-2 before testing real click vs SelectTab1.
            root.select_remote_item(RemoteItem::Tab("old-tab-2".into()), cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let active_split_bounds =
        bounds_of(&mut visual, "ACTIVE_TITLE old-split").expect("Active split row rendered");
    visual.simulate_click(active_split_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "old-split"
            ));
            assert_eq!(
                root.remote_client
                    .tab_layout("old-split")
                    .and_then(|l| l.focused_session_id()),
                Some("old-s2"),
                "clicking split row in single-host remote Active must preserve focused pane old-s2"
            );
        })
        .unwrap();

    window
        .update(&mut visual, |root, window, cx| {
            root.select_remote_item(RemoteItem::Tab("old-tab-2".into()), cx);
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab1);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "old-split"
            ));
            assert_eq!(
                root.remote_client
                    .tab_layout("old-split")
                    .and_then(|l| l.focused_session_id()),
                Some("old-s2"),
                "SelectTab1 on single-host remote Active must activate focused pane old-s2"
            );
        })
        .unwrap();

    // 4. Switch to single-host remote Projects view on the older peer (`overview.sidebar == None`):
    // verify single projection/index build, pinned split + linked mission + project chat order,
    // and real click vs SelectTab1 parity preserving focused pane `old-s2`.
    window
        .update(&mut visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let (_, m_old_projects) = measure(|| {
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    });
    assert_eq!(
        m_old_projects.workspace_projection_builds, 1,
        "{m_old_projects:?}"
    );
    assert_eq!(m_old_projects.index_builds, 1, "{m_old_projects:?}");
    assert_eq!(m_old_projects.linear_helper_scans, 0, "{m_old_projects:?}");
    window
        .update(&mut visual, |root, _, cx| {
            let rs = root.remote_client.sidebar().expect("remote sidebar");
            let rows = rs.read(cx).test_numbered_shortcut_rows();
            let ids: Vec<&str> = rows.iter().map(|r| r.node_id.as_str()).collect();
            assert_eq!(
                ids,
                vec!["old-split", "old-mission", "old-tab-2"],
                "older peer remote Projects must preserve pinned split, linked mission, and project chat"
            );
            assert_eq!(
                rows[0].target,
                crate::surfaces::sidebar::SidebarActivationTarget::Tab {
                    tab_id: "old-split".into(),
                    session_id: "old-s2".into(),
                }
            );
            root.select_remote_item(RemoteItem::Tab("old-tab-2".into()), cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let proj_split_bounds = bounds_of(&mut visual, "SIDEBAR_ITEM_TITLE:Legacy Split")
        .expect("remote Projects split row rendered");
    visual.simulate_click(proj_split_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "old-split"
            ));
            assert_eq!(
                root.remote_client
                    .tab_layout("old-split")
                    .and_then(|l| l.focused_session_id()),
                Some("old-s2"),
                "clicking split row in single-host remote Projects must preserve focused pane old-s2"
            );
        })
        .unwrap();

    window
        .update(&mut visual, |root, window, cx| {
            root.select_remote_item(RemoteItem::Tab("old-tab-2".into()), cx);
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab1);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "old-split"
            ));
            assert_eq!(
                root.remote_client
                    .tab_layout("old-split")
                    .and_then(|l| l.focused_session_id()),
                Some("old-s2"),
                "SelectTab1 in single-host remote Projects must preserve focused pane old-s2"
            );
        })
        .unwrap();
}

/// Regression for QA R1 finding on All Hosts remote mission Feed:
/// Opening a remote (or local) mission from All Hosts must transfer focus from the unmounted
/// chat pane onto the mounted `MissionWorkspace` (`focus_active_mission_terminal` / `root_focus`)
/// so subsequent numbered shortcuts (`SelectTab1`..`SelectTab9`) leave the mission Feed without
/// requiring an intermediate mouse click.
#[test]
fn all_hosts_remote_and_local_mission_activation_preserves_window_shortcut_focus() {
    use runner_core::companion::{SidebarNode, SidebarNodeKind};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.set_features(&[
        "catalog",
        "post",
        "startChat",
        "startShell",
        "stop",
        "resume",
        "archive",
        "layout",
        "pin",
        "move",
        "stopMission",
        "resumeMission",
    ]);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let host_a = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.45:4800"),
        None,
    );
    fake.set_computers(vec![self_comp, host_a]);

    let (loc_run, _, _, _, _) = seed_local_workspace(&store, &mut cx);
    let loc_mission = "loc-m-linked".to_owned();

    let mut ov = empty_overview();
    ov.sessions.insert(
        "chat-b-sess".into(),
        make_remote_session("Chat B", SessionKind::Chat, Status::Idle, None),
    );
    ov.sessions.insert(
        "chat-a-sess".into(),
        make_remote_session("Chat A", SessionKind::Chat, Status::Idle, None),
    );
    ov.sessions.insert(
        "rm-slot".into(),
        make_remote_session("Remote Slot", SessionKind::Chat, Status::Working, None),
    );
    ov.tabs = vec![
        make_remote_tab("chat-b", "Chat B", "chat-b-sess", None, false),
        make_remote_tab("chat-a", "Chat A", "chat-a-sess", None, false),
    ];
    ov.missions = vec![make_remote_mission(
        "rm-feed",
        "Remote Mission",
        "rm-slot",
        None,
        None,
        false,
    )];
    ov.sidebar = Some(vec![
        SidebarNode {
            kind: SidebarNodeKind::Tab,
            id: "chat-b".into(),
            parent: None,
            position: 0,
            pinned_position: None,
        },
        SidebarNode {
            kind: SidebarNodeKind::Tab,
            id: "chat-a".into(),
            parent: None,
            position: 1,
            pinned_position: None,
        },
        SidebarNode {
            kind: SidebarNodeKind::Mission,
            id: "rm-feed".into(),
            parent: None,
            position: 2,
            pinned_position: None,
        },
    ]);
    fake.set_per_computer_overview("win-pc", ov.clone());
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), ov);
        cx.notify();
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-mission-focus");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);

    // Collapse This Mac so Host rows are #1 Chat B, #2 Chat A, #3 Remote Mission.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar_collapsed_hosts
                    .insert(LOCAL_HOST_COLLAPSE_KEY.into());
                true
            },
            false,
            cx,
        );
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // 1. Click Chat B -> Chat B is active and focused inside the window dispatch tree.
    let chat_b_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:chat-b").expect("Chat B row visible");
    visual.simulate_click(chat_b_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("win-pc"));
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "chat-b"
            ));
        })
        .unwrap();

    // 2. Without any manual root_focus.focus() or mouse click, dispatch SelectTab3 -> opens
    // Remote Mission Feed. While on rm-feed with the Feed composer focused, pressing SelectTab3
    // again (same host + same mission) must preserve composer focus rather than stealing it back
    // to neutral workspace focus; then SelectTab1 immediately leaves Feed for Chat B!
    visual.dispatch_action(crate::SelectTab3);
    refresh_and_render(&mut visual);
    let composer_focus = window
        .update(&mut visual, |root, window, cx| {
            assert!(
                matches!(
                    root.remote_client.active_item(),
                    Some(RemoteItem::Mission(id)) if id == "rm-feed"
                ),
                "SelectTab3 from Chat B must open Remote Mission Feed"
            );
            assert!(
                root.root_focus.contains_focused(window, cx),
                "opening remote mission from All Hosts must keep window focus inside NativeRoot's mounted dispatch tree"
            );
            let workspace = root
                .remote_client
                .remote_mission_workspace()
                .expect("remote mission workspace");
            let composer_focus = workspace.read(cx).test_composer_focus_handle(cx);
            composer_focus.focus(window, cx);
            composer_focus
        })
        .unwrap();
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            assert!(
                composer_focus.is_focused(window),
                "precondition: Feed composer holds focus before repeating SelectTab3"
            );
            assert!(
                root.root_focus.contains_focused(window, cx),
                "precondition: mounted Feed composer must live inside NativeRoot's dispatch tree"
            );
        })
        .unwrap();
    visual.dispatch_action(crate::SelectTab3);
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, _| {
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Mission(id)) if id == "rm-feed"
            ));
            assert!(
                composer_focus.is_focused(window),
                "re-selecting the already-active remote mission on the same host must preserve Feed composer focus"
            );
        })
        .unwrap();

    visual.dispatch_action(crate::SelectTab1);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(
                matches!(
                    root.remote_client.active_item(),
                    Some(RemoteItem::Tab(id)) if id == "chat-b"
                ),
                "SelectTab1 from Remote Mission Feed (without clicking) must switch back to Chat B"
            );
        })
        .unwrap();

    // 3. Repeat via real row click on Remote Mission -> SelectTab2 (without clicking) -> Chat A.
    let mission_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:rm-feed")
        .expect("Remote Mission row visible");
    visual.simulate_click(mission_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Mission(id)) if id == "rm-feed"
            ));
            assert!(root.root_focus.contains_focused(window, cx));
        })
        .unwrap();
    visual.dispatch_action(crate::SelectTab2);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(
                matches!(
                    root.remote_client.active_item(),
                    Some(RemoteItem::Tab(id)) if id == "chat-a"
                ),
                "SelectTab2 after clicking Remote Mission must switch to Chat A"
            );
        })
        .unwrap();

    // 4. Expand This Mac, verify returning from a remote chat to an already-open local mission
    // in All Hosts also preserves window focus for immediate numbered shortcut switching back.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar_collapsed_hosts
                    .remove(LOCAL_HOST_COLLAPSE_KEY);
                true
            },
            false,
            cx,
        );
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.open_local_mission_from_all_hosts(loc_mission.clone(), None, window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    // Switch to remote Chat B, verify the intermediate click actually reached remote Chat B,
    // then return to the SAME local mission (hitting open_mission's already-active local route
    // branch) and immediately dispatch SelectTab1 without clicking.
    let chat_b_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:chat-b")
        .expect("Chat B row visible after expanding local");
    visual.simulate_click(chat_b_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.remote_client.computer_id(), Some("win-pc"));
            assert!(
                matches!(
                    root.remote_client.active_item(),
                    Some(RemoteItem::Tab(id)) if id == "chat-b"
                ),
                "intermediate click must land on remote Chat B before testing return to local mission"
            );
        })
        .unwrap();
    visual.dispatch_action(crate::SelectTab2);
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            assert!(root.remote_client.is_local());
            assert_eq!(root.route, AppRoute::Mission(loc_mission.clone()));
            assert!(
                root.root_focus.contains_focused(window, cx),
                "returning from remote to an already-open local mission must keep focus inside NativeRoot"
            );
        })
        .unwrap();
    visual.dispatch_action(crate::SelectTab1);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_local());
            assert_eq!(
                root.route,
                AppRoute::Chat,
                "SelectTab1 from returned local mission must leave Mission route for Chat"
            );
            assert_eq!(
                root.tabs.active_tab_id(),
                Some(loc_run.as_str()),
                "SelectTab1 from returned local mission must switch to local running chat without clicking"
            );
        })
        .unwrap();
}

#[test]
fn all_hosts_remote_mission_feed_restores_focused_composer_across_same_host_and_cross_host_returns()
{
    use runner_core::companion::{SidebarNode, SidebarNodeKind};

    let _theme = ThemeGuard::new();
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
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.set_features(&["catalog", "feed", "post", "layout"]);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let host_a = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.45:4800"),
        None,
    );
    fake.set_computers(vec![self_comp, host_a]);

    let (loc_run, _, _, _, _) = seed_local_workspace(&store, &mut cx);

    let mut ov = empty_overview();
    ov.sessions.insert(
        "chat-b-sess".into(),
        make_remote_session("Chat B", SessionKind::Chat, Status::Idle, None),
    );
    ov.sessions.insert(
        "rm-slot".into(),
        make_remote_session("Remote Slot", SessionKind::Chat, Status::Working, None),
    );
    ov.tabs = vec![make_remote_tab(
        "chat-b",
        "Chat B",
        "chat-b-sess",
        None,
        false,
    )];
    ov.missions = vec![make_remote_mission(
        "rm-feed",
        "Remote Mission",
        "rm-slot",
        None,
        None,
        false,
    )];
    ov.sidebar = Some(vec![
        SidebarNode {
            kind: SidebarNodeKind::Tab,
            id: "chat-b".into(),
            parent: None,
            position: 0,
            pinned_position: None,
        },
        SidebarNode {
            kind: SidebarNodeKind::Mission,
            id: "rm-feed".into(),
            parent: None,
            position: 1,
            pinned_position: None,
        },
    ]);
    fake.set_per_computer_overview("win-pc", ov.clone());
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), ov);
        cx.notify();
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-feed-return");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);

    // Order with local expanded: #1 loc_run, #2 loc-m-linked, #3 loc-stopped-err, #4 chat-b, #5 rm-feed.
    window
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // First entry to remote mission Feed (#5) is neutral and exits via #4.
    visual.dispatch_action(crate::SelectTab5);
    wait_until(
        &mut visual,
        "win-pc front-page features discovered",
        |visual| {
            window
                .update(visual, |root, _, cx| {
                    root.front_page_client(cx).supports(&["post"])
                })
                .unwrap()
        },
    );
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(ws
                .read(cx)
                .has_neutral_remote_focus(window.focused(cx).as_ref()));
        })
        .unwrap();

    // Focus composer, type "xy", place caret at 1.
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.read(cx).test_composer_focus_handle(cx).focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("xy");
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, _, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| ws.test_set_composer_caret(1, cx));
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // Same-host return: #4 (remote chat-b) -> #5 (remote rm-feed).
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(
                ws.read(cx)
                    .test_composer_focus_handle(cx)
                    .is_focused(window),
                "precondition: composer focused before leaving"
            );
            assert!(
                ws.read(cx).test_composer_focus_state().0,
                "precondition: composer_was_focused must be set before leaving; state={:?}",
                ws.read(cx).test_composer_focus_state()
            );
            assert_eq!(ws.read(cx).test_composer_text(cx), "xy");
            assert_eq!(ws.read(cx).test_composer_caret(cx), 1);
        })
        .unwrap();
    fake.input.lock().unwrap().clear();
    visual.dispatch_action(crate::SelectTab4);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(
                matches!(
                    root.remote_client.active_item(),
                    Some(RemoteItem::Tab(id)) if id == "chat-b"
                ),
                "SelectTab4 must actually leave the mission for chat-b before returning via #5"
            );
            assert!(root.remote_client.remote_mission_workspace().is_none());
        })
        .unwrap();
    visual.dispatch_action(crate::SelectTab5);
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("m");
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(
                ws.read(cx)
                    .test_composer_focus_handle(cx)
                    .is_focused(window),
                "expected composer focus after #4 -> #5; focused={:?}, composer_handle={:?}, state={:?}, text={:?}",
                window.focused(cx),
                ws.read(cx).test_composer_focus_handle(cx),
                ws.read(cx).test_composer_focus_state(),
                ws.read(cx).test_composer_text(cx)
            );
            assert_eq!(ws.read(cx).test_composer_text(cx), "xmy");
            assert_eq!(ws.read(cx).test_composer_caret(cx), 2);
        })
        .unwrap();
    assert!(fake.input.lock().unwrap().is_empty());

    // Cross-host return: #1 (local chat) -> #5 (remote rm-feed).
    visual.dispatch_action(crate::SelectTab1);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_local());
            assert_eq!(root.tabs.active_tab_id(), Some(loc_run.as_str()));
        })
        .unwrap();

    visual.dispatch_action(crate::SelectTab5);
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("n");
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(ws
                .read(cx)
                .test_composer_focus_handle(cx)
                .is_focused(window));
            assert_eq!(ws.read(cx).test_composer_text(cx), "xmny");
            assert_eq!(ws.read(cx).test_composer_caret(cx), 3);
        })
        .unwrap();
    assert!(fake.input.lock().unwrap().is_empty());

    // Shortcut exit directly from the restored composer back to local #1.
    visual.dispatch_action(crate::SelectTab1);
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(root.remote_client.is_local());
            assert_eq!(root.tabs.active_tab_id(), Some(loc_run.as_str()));
        })
        .unwrap();
}

#[test]
fn all_hosts_remote_mission_snapshot_drops_in_flight_submissions_while_preserving_unsent_drafts() {
    use runner_core::companion::{SidebarNode, SidebarNodeKind};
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
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    fake.set_features(&["catalog", "feed", "post", "layout"]);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let host_a = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.45:4800"),
        None,
    );
    fake.set_computers(vec![self_comp, host_a]);
    let _ = seed_local_workspace(&store, &mut cx);

    let mut ov = empty_overview();
    ov.sessions.insert(
        "chat-b-sess".into(),
        make_remote_session("Chat B", SessionKind::Chat, Status::Idle, None),
    );
    ov.sessions.insert(
        "rm-slot".into(),
        make_remote_session("Remote Slot", SessionKind::Chat, Status::Working, None),
    );
    ov.tabs = vec![make_remote_tab(
        "chat-b",
        "Chat B",
        "chat-b-sess",
        None,
        false,
    )];
    ov.missions = vec![make_remote_mission(
        "rm-feed",
        "Remote Mission",
        "rm-slot",
        None,
        None,
        false,
    )];
    ov.sidebar = Some(vec![
        SidebarNode {
            kind: SidebarNodeKind::Tab,
            id: "chat-b".into(),
            parent: None,
            position: 0,
            pinned_position: None,
        },
        SidebarNode {
            kind: SidebarNodeKind::Mission,
            id: "rm-feed".into(),
            parent: None,
            position: 1,
            pinned_position: None,
        },
    ]);
    fake.set_per_computer_overview("win-pc", ov.clone());
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), ov);
        cx.notify();
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-inflight-post");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);

    window
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // Visit remote mission Feed (#5) and wait for feature discovery.
    visual.dispatch_action(crate::SelectTab5);
    wait_until(&mut visual, "win-pc post feature discovered", |visual| {
        window
            .update(visual, |root, _, cx| {
                root.front_page_client(cx).supports(&["post"])
            })
            .unwrap()
    });
    refresh_and_render(&mut visual);

    // 1. Active in-flight submission: send from Feed, switch directly to local #1 while in-flight,
    // let the post succeed, then return to #5. Composer must be empty and writable (no duplicate draft).
    let (release_active, started_active) = fake.gate_action("post");
    fake.queue_result("post", Ok(serde_json::json!({})));
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.read(cx).test_composer_focus_handle(cx).focus(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.simulate_input("send-active");
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| {
                ws.test_post_current_mission_composer(window, cx)
            });
            assert!(ws.read(cx).test_composer_posting());
            // Switch directly to local #1 while the post request is still in flight (snapshotting active state).
            root.return_to_this_computer_inner(true, window, cx);
            assert!(root.remote_client.is_local());
        })
        .unwrap();
    let active_releaser = std::thread::spawn(move || {
        let _ = started_active.recv();
        let _ = release_active.send(());
    });
    wait_until(&mut visual, "active post request completed", |_| {
        fake.request_count("post") == 1
    });
    active_releaser.join().unwrap();

    visual.dispatch_action(crate::SelectTab5);
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(!ws.read(cx).test_composer_posting());
            assert_eq!(ws.read(cx).test_composer_text(cx), "");
            assert!(ws
                .read(cx)
                .test_composer_focus_handle(cx)
                .is_focused(window));
        })
        .unwrap();

    // 2. Parked in-flight submission: send from Feed, switch to same-host chat #4 (parking the
    // in-flight submission in self.drafts), then switch to local #1, let the post succeed, and
    // return to #5. Composer must not be stranded with posting == true.
    let (release_parked, started_parked) = fake.gate_action("post");
    fake.queue_result("post", Ok(serde_json::json!({})));
    visual.simulate_input("send-parked");
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            ws.update(cx, |ws, cx| {
                ws.test_post_current_mission_composer(window, cx)
            });
            assert!(ws.read(cx).test_composer_posting());
            // Park in self.drafts via same-host #4, then snapshot via cross-host #1 while still in flight.
            root.open_remote_tab_from_all_hosts(
                "win-pc",
                "chat-b".into(),
                "chat-b-sess".into(),
                window,
                cx,
            );
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "chat-b"
            ));
            root.return_to_this_computer_inner(true, window, cx);
            assert!(root.remote_client.is_local());
        })
        .unwrap();
    let parked_releaser = std::thread::spawn(move || {
        let _ = started_parked.recv();
        let _ = release_parked.send(());
    });
    wait_until(&mut visual, "parked post request completed", |_| {
        fake.request_count("post") == 2
    });
    parked_releaser.join().unwrap();

    visual.dispatch_action(crate::SelectTab5);
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("draft");
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(!ws.read(cx).test_composer_posting());
            assert_eq!(ws.read(cx).test_composer_text(cx), "draft");
            assert!(ws
                .read(cx)
                .test_composer_focus_handle(cx)
                .is_focused(window));
            ws.update(cx, |ws, cx| ws.test_set_composer_caret(2, cx));
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // 3. Ordinary unsent draft survives same-host parking (#4) -> cross-host (#1) -> return (#5).
    visual.dispatch_action(crate::SelectTab4);
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab1);
    refresh_and_render(&mut visual);
    visual.dispatch_action(crate::SelectTab5);
    refresh_and_render(&mut visual);
    visual.simulate_keystrokes("!");
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            let ws = root.remote_client.remote_mission_workspace().unwrap();
            assert!(!ws.read(cx).test_composer_posting());
            assert_eq!(ws.read(cx).test_composer_text(cx), "dr!aft");
            assert_eq!(ws.read(cx).test_composer_caret(cx), 3);
            assert!(ws
                .read(cx)
                .test_composer_focus_handle(cx)
                .is_focused(window));
        })
        .unwrap();
}

#[test]
fn all_hosts_remote_row_menu_eligibility_and_capability_gating() {
    use runner_core::companion::SplitDirection;
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);
    let _ = seed_local_workspace(&store, &mut cx);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    let mac_studio = make_computer(
        "mac-studio",
        "Mac Studio",
        "macos",
        true,
        true,
        Some("192.168.1.21:4800"),
        None,
    );
    fake.set_computers(vec![self_comp, win_pc.clone(), mac_studio.clone()]);

    let mut win_ov = empty_overview();
    for (id, title, kind) in [
        ("ws-pin", "Pinned Chat", SessionKind::Chat),
        ("ws-chat", "Plain Chat", SessionKind::Chat),
        ("ws-s1", "Split Left", SessionKind::Chat),
        ("ws-s2", "Split Right", SessionKind::Chat),
        ("ws-dchat", "Drawer Chat", SessionKind::Chat),
        ("ws-dshell", "Drawer Shell", SessionKind::Shell),
        ("ws-shell", "Solo Shell", SessionKind::Shell),
        ("ws-m", "Mission Worker", SessionKind::Chat),
    ] {
        win_ov.sessions.insert(
            id.into(),
            make_remote_session(title, kind, Status::Working, None),
        );
    }
    win_ov.tabs.push(make_remote_tab(
        "wtab-pin",
        "Pinned Chat",
        "ws-pin",
        None,
        true,
    ));
    win_ov.tabs.push(make_remote_tab(
        "wtab-chat",
        "Plain Chat",
        "ws-chat",
        None,
        false,
    ));
    win_ov.tabs.push(Tab {
        id: "wtab-split".into(),
        name: "Remote Split".into(),
        project: None,
        pinned: false,
        panes: Pane::Split {
            split: SplitDirection::Row,
            sizes: [0.5, 0.5],
            a: Box::new(Pane::Leaf {
                session: Some("ws-s1".into()),
            }),
            b: Box::new(Pane::Leaf {
                session: Some("ws-s2".into()),
            }),
        },
        shells: Vec::new(),
        has_local_files: false,
    });
    win_ov.tabs.push(Tab {
        id: "wtab-drawer".into(),
        name: "Drawer Chat".into(),
        project: None,
        pinned: false,
        panes: Pane::Leaf {
            session: Some("ws-dchat".into()),
        },
        shells: vec!["ws-dshell".into()],
        has_local_files: false,
    });
    win_ov.tabs.push(make_remote_tab(
        "wtab-shell",
        "Solo Shell",
        "ws-shell",
        None,
        false,
    ));
    win_ov.missions.push(make_remote_mission(
        "wm-solo",
        "Solo Mission",
        "ws-m",
        None,
        None,
        false,
    ));

    let mut studio_ov = empty_overview();
    studio_ov.sessions.insert(
        "ms-chat".into(),
        make_remote_session("Studio Chat", SessionKind::Chat, Status::Working, None),
    );
    studio_ov.tabs.push(make_remote_tab(
        "mstab-chat",
        "Studio Chat",
        "ms-chat",
        None,
        false,
    ));

    fake.set_per_computer_overview("win-pc", win_ov.clone());
    fake.set_per_computer_overview("mac-studio", studio_ov.clone());
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov);
        c.connections
            .insert("mac-studio".into(), Connection::Connected);
        c.overviews.insert("mac-studio".into(), studio_ov);
        cx.notify();
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-archive-menu");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(1400.)));
    wait_for_computers(&mut visual, &clients, &["self", "win-pc", "mac-studio"]);

    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::AllHosts)
                    .unwrap()
                    .pinned_section = true;
                true
            },
            false,
            cx,
        );
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let archive_label = crate::i18n::text("ui.archive");
    let archive_all_label = crate::i18n::text("ui.archive_all");
    let close_terminal_label = crate::i18n::text("ui.close_terminal");

    // 1. Pinned remote chat, plain remote chat, and remote split offer Archive / Archive all.
    let pin_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-pin").unwrap();
    let pin_items = right_click_menu_items(&mut visual, window, pin_bounds);
    let pin_archive = pin_items
        .iter()
        .find(|item| item.label.as_ref() == archive_label)
        .expect("pinned remote chat must offer Archive");
    assert!(pin_archive.destructive);
    assert!(pin_archive.separator_before);
    assert_eq!(pin_archive.icon.as_deref(), Some("archive.svg"));
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // Verify the row hover `⋯` button opens the same Archive item.
    let chat_row_bounds = bounds_of(
        &mut visual,
        "SIDEBAR_ROW all-hosts-row-remote:win-pc:wtab-chat",
    )
    .unwrap();
    visual.simulate_mouse_move(chat_row_bounds.center(), None, Default::default());
    refresh_and_render(&mut visual);
    let more_bounds = bounds_of(&mut visual, "ALL_HOSTS_ACTIONS:remote:win-pc:wtab-chat")
        .expect("hovering remote chat row must reveal ⋯ actions button");
    visual.simulate_click(more_bounds.center(), Default::default());
    refresh_and_render(&mut visual);
    let more_items = window
        .read_with(&visual, |root, cx| {
            root.sidebar.read(cx).test_context_menu_items(cx)
        })
        .unwrap()
        .expect("clicking ⋯ must open row menu");
    assert!(more_items
        .iter()
        .any(|item| item.label.as_ref() == archive_label && item.destructive));
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    let split_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-split").unwrap();
    let split_items = right_click_menu_items(&mut visual, window, split_bounds);
    let split_archive = split_items
        .iter()
        .find(|item| item.label.as_ref() == archive_all_label)
        .expect("remote 2-chat split must offer Archive all");
    assert!(split_archive.destructive);
    assert!(split_archive.separator_before);
    assert_eq!(split_archive.icon.as_deref(), Some("archive.svg"));
    assert!(split_archive.shortcut.is_none());
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // 2. Standalone remote mission and shell-only remote tab keep menus unchanged (no Archive/Close).
    let mission_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wm-solo").unwrap();
    let mission_items = right_click_menu_items(&mut visual, window, mission_bounds);
    assert!(!mission_items.iter().any(
        |item| item.label.as_ref() == archive_label || item.label.as_ref() == archive_all_label
    ));
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    let shell_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-shell").unwrap();
    let shell_items = right_click_menu_items(&mut visual, window, shell_bounds);
    assert!(!shell_items.iter().any(|item| {
        item.label.as_ref() == archive_label
            || item.label.as_ref() == archive_all_label
            || item.label.as_ref() == close_terminal_label
    }));
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // 3. Never-opened host lacking `archive`: clicking Archive discovers first, refuses with
    //    error toast and ZERO archive/layout/preview writes, and hides Archive on next open.
    fake.clear_action_requests();
    fake.set_features(&["overview", "layout", "pin"]);
    let studio_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:mac-studio:mstab-chat").unwrap();
    let studio_items = right_click_menu_items(&mut visual, window, studio_bounds);
    assert!(studio_items
        .iter()
        .any(|item| item.label.as_ref() == archive_label));
    select_open_menu_item(&mut visual, &studio_items, archive_label);
    wait_until(
        &mut visual,
        "mac-studio archive capability refusal",
        |visual| {
            window
                .read_with(visual, |root, _| {
                    root.toasts
                        .active()
                        .is_some_and(|toast| toast.tone == crate::toast::ToastTone::Error)
                })
                .unwrap()
        },
    );
    let studio_reqs = fake.action_requests_for("mac-studio");
    assert!(
        studio_reqs.iter().any(|req| req["type"] == "overview"),
        "discovery must run on never-opened host"
    );
    assert!(
        !studio_reqs.iter().any(|req| matches!(
            req["type"].as_str(),
            Some("archive" | "close" | "layout" | "worktreeArchivePreview")
        )),
        "host lacking archive must send ZERO archive/close/layout/preview RPCs, got {studio_reqs:?}"
    );
    let studio_items_after = right_click_menu_items(&mut visual, window, studio_bounds);
    assert!(
        !studio_items_after
            .iter()
            .any(|item| item.label.as_ref() == archive_label),
        "discovered host lacking archive must omit Archive from the menu"
    );
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // 4. Discovered host lacking `close` hides Archive on chat+drawer-shell while keeping plain chat.
    fake.set_features(&["archive", "layout"]);
    let win_access = clients.update(&mut visual, |c, cx| c.front_page_access(&win_pc, cx));
    wait_until(&mut visual, "win-pc archive+layout discovered", |_| {
        win_access.features_discovered()
    });
    let drawer_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-drawer").unwrap();
    let drawer_items = right_click_menu_items(&mut visual, window, drawer_bounds);
    assert!(
        !drawer_items
            .iter()
            .any(|item| item.label.as_ref() == archive_label),
        "tab with drawer shell must hide Archive when host lacks close"
    );
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    let chat_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-chat").unwrap();
    let chat_items = right_click_menu_items(&mut visual, window, chat_bounds);
    assert!(
        chat_items
            .iter()
            .any(|item| item.label.as_ref() == archive_label),
        "plain chat tab must still offer Archive when host has archive + layout"
    );
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    // 5. Discovered host lacking `layout` hides both Archive and Archive all.
    fake.set_features(&["archive"]);
    win_access.set_features(vec!["archive".into()]);
    let chat_items_no_layout = right_click_menu_items(&mut visual, window, chat_bounds);
    assert!(!chat_items_no_layout
        .iter()
        .any(|item| item.label.as_ref() == archive_label));
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);

    let split_items_no_layout = right_click_menu_items(&mut visual, window, split_bounds);
    assert!(!split_items_no_layout
        .iter()
        .any(|item| item.label.as_ref() == archive_all_label));
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
}

#[test]
fn all_hosts_remote_archive_with_local_focus_plain_split_drawer_confirm_and_unavailable() {
    use runner_core::companion::SplitDirection;
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);
    let (loc_run, _, _, _, _) = seed_local_workspace(&store, &mut cx);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let win_pc = make_computer(
        "win-pc",
        "Win PC",
        "windows",
        true,
        true,
        Some("192.168.1.20:4800"),
        None,
    );
    fake.set_computers(vec![self_comp, win_pc.clone()]);

    let mut win_ov = empty_overview();
    for (id, title, kind) in [
        ("ws-plain", "Remote Plain", SessionKind::Chat),
        ("ws-s1", "Split Chat 1", SessionKind::Chat),
        ("ws-s2", "Split Chat 2", SessionKind::Chat),
        ("ws-dchat", "Drawer Chat", SessionKind::Chat),
        ("ws-dshell", "Drawer Shell", SessionKind::Shell),
        ("ws-keep", "Untouched Remote", SessionKind::Chat),
    ] {
        win_ov.sessions.insert(
            id.into(),
            make_remote_session(title, kind, Status::Working, None),
        );
    }
    win_ov.tabs.push(make_remote_tab(
        "wtab-plain",
        "Remote Plain",
        "ws-plain",
        None,
        false,
    ));
    win_ov.tabs.push(Tab {
        id: "wtab-split".into(),
        name: "Remote Split".into(),
        project: None,
        pinned: false,
        panes: Pane::Split {
            split: SplitDirection::Row,
            sizes: [0.5, 0.5],
            a: Box::new(Pane::Leaf {
                session: Some("ws-s1".into()),
            }),
            b: Box::new(Pane::Leaf {
                session: Some("ws-s2".into()),
            }),
        },
        shells: Vec::new(),
        has_local_files: false,
    });
    win_ov.tabs.push(Tab {
        id: "wtab-drawer".into(),
        name: "Drawer Chat".into(),
        project: None,
        pinned: false,
        panes: Pane::Leaf {
            session: Some("ws-dchat".into()),
        },
        shells: vec!["ws-dshell".into()],
        has_local_files: false,
    });
    win_ov.tabs.push(make_remote_tab(
        "wtab-keep",
        "Untouched Remote",
        "ws-keep",
        None,
        false,
    ));
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections.insert("win-pc".into(), Connection::Connected);
        c.overviews.insert("win-pc".into(), win_ov.clone());
        cx.notify();
    });

    let window = add_window(
        &mut cx,
        &store,
        temp.path(),
        "all-hosts-archive-local-focus",
    );
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    wait_for_computers(&mut visual, &clients, &["self", "win-pc"]);

    window
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.tabs.activate(&loc_run);
            root.route = crate::AppRoute::Chat;
            root.choose_all_hosts(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    let archive_label = crate::i18n::text("ui.archive");
    let archive_all_label = crate::i18n::text("ui.archive_all");

    // 1. Plain remote chat archives immediately while local chat stays focused and All Hosts stays selected.
    fake.clear_action_requests();
    let plain_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-plain").unwrap();
    let items = right_click_menu_items(&mut visual, window, plain_bounds);
    select_open_menu_item(&mut visual, &items, archive_label);
    wait_until(&mut visual, "plain remote chat archived", |_| {
        fake.action_requests_for("win-pc")
            .iter()
            .any(|req| req["type"] == "archive" && req["target"]["id"] == "ws-plain")
    });
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert_eq!(root.tabs.active_tab_id(), Some(loc_run.as_str()));
            assert!(!root.panes.has_close_confirm());
            assert!(
                root.app_store
                    .read(cx)
                    .sessions
                    .iter()
                    .any(|s| s.session_id == "loc-run" && s.archived_at.is_none()),
                "local focused chat must remain unarchived"
            );
        })
        .unwrap();
    // Host pushes updated overview without wtab-plain -> row vanishes from All Hosts.
    win_ov.sessions.remove("ws-plain");
    win_ov.tabs.retain(|t| t.id != "wtab-plain");
    fake.set_per_computer_overview("win-pc", win_ov.clone());
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer": "win-pc", "overview": win_ov}),
    );
    wait_until(&mut visual, "wtab-plain removed from All Hosts", |visual| {
        refresh_and_render(visual);
        bounds_of(visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-plain").is_none()
    });

    // 2. Chat-only remote split archives both sessions immediately via Archive all without touching wtab-keep.
    fake.clear_action_requests();
    let split_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-split").unwrap();
    let split_items = right_click_menu_items(&mut visual, window, split_bounds);
    select_open_menu_item(&mut visual, &split_items, archive_all_label);
    wait_until(&mut visual, "remote split both sessions archived", |_| {
        let reqs = fake.action_requests_for("win-pc");
        reqs.iter()
            .any(|req| req["type"] == "archive" && req["target"]["id"] == "ws-s1")
            && reqs
                .iter()
                .any(|req| req["type"] == "archive" && req["target"]["id"] == "ws-s2")
    });
    assert!(
        !fake
            .action_requests_for("win-pc")
            .iter()
            .any(|req| req["target"]["id"] == "ws-keep"),
        "Archive all must only archive that split tab's sessions"
    );
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert_eq!(root.tabs.active_tab_id(), Some(loc_run.as_str()));
        })
        .unwrap();

    // 3a. Opening a remote confirmation from All Hosts while local focus is on AppRoute::Launcher
    //     (e.g. after ⌘N) visibly renders CONFIRM_DIALOG_PANEL and Escape cancels cleanly back to Launcher.
    fake.clear_action_requests();
    window
        .update(&mut visual, |root, window, cx| {
            root.open_new_tab_modal(&crate::NewTab, window, cx);
            assert_eq!(root.route, crate::AppRoute::Launcher);
            assert!(root.remote_client.is_local());
            assert!(root.all_hosts_mode);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    let drawer_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-drawer").unwrap();
    let drawer_items = right_click_menu_items(&mut visual, window, drawer_bounds);
    select_open_menu_item(&mut visual, &drawer_items, archive_label);
    wait_until(
        &mut visual,
        "drawer shell confirmation opened on Launcher route",
        |visual| {
            window
                .read_with(visual, |root, _| root.panes.has_close_confirm())
                .unwrap()
        },
    );
    refresh_and_render(&mut visual);
    assert!(
        visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some(),
        "All Hosts confirmation modal must mount visibly on AppRoute::Launcher"
    );
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(!root.panes.has_close_confirm());
            assert_eq!(root.route, crate::AppRoute::Launcher);
            assert!(root.all_hosts_mode);
            assert!(root.remote_client.is_local());
        })
        .unwrap();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());
    assert!(fake
        .action_requests_for("win-pc")
        .iter()
        .all(|req| req["type"] != "archive" && req["type"] != "close"));

    // Return to the focused local chat before testing cancel + confirm from AppRoute::Chat.
    window
        .update(&mut visual, |root, _, cx| {
            root.tabs.activate(&loc_run);
            root.set_route(crate::AppRoute::Chat, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);

    // 3b. Remote chat with drawer shell opens confirmation; Cancel sends 0 RPCs, Confirm sends archive + close.
    fake.clear_action_requests();
    let drawer_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-drawer").unwrap();
    let drawer_items = right_click_menu_items(&mut visual, window, drawer_bounds);
    select_open_menu_item(&mut visual, &drawer_items, archive_label);
    wait_until(&mut visual, "drawer shell confirmation opened", |visual| {
        window
            .read_with(visual, |root, _| root.panes.has_close_confirm())
            .unwrap()
    });
    refresh_and_render(&mut visual);
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some());
    assert!(
        fake.action_requests_for("win-pc")
            .iter()
            .all(|req| req["type"] != "archive" && req["type"] != "close"),
        "opening confirmation must send no archive/close writes"
    );
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_mode);
            assert!(root.remote_client.is_local());
        })
        .unwrap();

    // Cancel via Escape leaves both chats intact and stays in All Hosts.
    visual.simulate_keystrokes("escape");
    refresh_and_render(&mut visual);
    window
        .read_with(&visual, |root, _| {
            assert!(!root.panes.has_close_confirm());
            assert!(root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert_eq!(root.tabs.active_tab_id(), Some(loc_run.as_str()));
        })
        .unwrap();
    assert!(fake
        .action_requests_for("win-pc")
        .iter()
        .all(|req| req["type"] != "archive" && req["type"] != "close"));

    // Reopen and confirm -> sends archive for ws-dchat and close for ws-dshell to win-pc.
    let drawer_items = right_click_menu_items(&mut visual, window, drawer_bounds);
    select_open_menu_item(&mut visual, &drawer_items, archive_label);
    wait_until(
        &mut visual,
        "drawer shell confirmation reopened",
        |visual| {
            window
                .read_with(visual, |root, _| root.panes.has_close_confirm())
                .unwrap()
        },
    );
    visual.simulate_keystrokes("enter");
    wait_until(&mut visual, "drawer chat archived and shell closed", |_| {
        let reqs = fake.action_requests_for("win-pc");
        reqs.iter()
            .any(|req| req["type"] == "archive" && req["target"]["id"] == "ws-dchat")
            && reqs
                .iter()
                .any(|req| req["type"] == "close" && req["session"] == "ws-dshell")
    });
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert_eq!(root.tabs.active_tab_id(), Some(loc_run.as_str()));
        })
        .unwrap();

    // 4. RPC failure surfaces error toast and clears pending marks; offline target never redirects to local.
    fake.clear_action_requests();
    fake.queue_result(
        "archive",
        Err(runner_core::protocol::ClientError::msg(
            "host archive failed",
        )),
    );
    let keep_bounds = bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:win-pc:wtab-keep").unwrap();
    let keep_items = right_click_menu_items(&mut visual, window, keep_bounds);
    select_open_menu_item(&mut visual, &keep_items, archive_label);
    wait_until(&mut visual, "remote archive error toast shown", |visual| {
        window
            .read_with(visual, |root, cx| {
                root.toasts.active().is_some_and(|toast| {
                    toast.tone == crate::toast::ToastTone::Error
                        && toast.message.contains("host archive failed")
                }) && !root.remote_client.has_pending_archive_for(
                    "win-pc",
                    &["ws-keep".into()],
                    &[],
                    cx,
                )
            })
            .unwrap()
    });

    // Disconnect win-pc then invoke archive -> errors cleanly and never archives local chat.
    fake.clear_action_requests();
    clients.update(&mut visual, |c, cx| {
        c.connections.insert("win-pc".into(), Connection::Offline);
        c.invalidate_capabilities("win-pc");
        cx.notify();
    });
    refresh_and_render(&mut visual);
    window
        .update(&mut visual, |root, window, cx| {
            root.request_remote_archive_all_from_all_hosts(
                "win-pc".into(),
                "wtab-keep".into(),
                vec!["ws-keep".into()],
                window,
                cx,
            );
        })
        .unwrap();
    refresh_and_render(&mut visual);
    assert!(fake.action_requests_for("win-pc").is_empty());
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert!(root.toasts.active().is_some_and(|toast| {
                toast.tone == crate::toast::ToastTone::Error
                    && toast.message.as_str()
                        == crate::i18n::text("ui.target_tab_moved_or_unavailable")
            }));
            assert!(root
                .app_store
                .read(cx)
                .sessions
                .iter()
                .any(|s| s.session_id == "loc-run" && s.archived_at.is_none()));
        })
        .unwrap();
}

#[test]
fn all_hosts_remote_archive_inactive_host_with_colliding_ids_worktree_and_linked_mission() {
    use runner_core::companion::SplitDirection;
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    super::tests::enable_worktrees(&fake);
    fake.set_controller(runner_core::protocol::terminal::TerminalController::HostDesktop);

    let self_comp = Computer {
        id: "self".into(),
        name: "My Mac".into(),
        is_self: true,
        online: true,
        fingerprint: "local-fp".into(),
        ..Default::default()
    };
    let host_a = make_computer(
        "host-a",
        "Alpha Mac",
        "macos",
        true,
        true,
        Some("192.168.1.30:4800"),
        None,
    );
    let host_b = make_computer(
        "host-b",
        "Beta PC",
        "windows",
        true,
        true,
        Some("192.168.1.31:4800"),
        None,
    );
    fake.set_computers(vec![self_comp, host_a.clone(), host_b.clone()]);

    // Deliberately give host-a and host-b IDENTICAL tab, session, and mission IDs!
    let build_host_overview = |prefix: &str| {
        let mut ov = empty_overview();
        ov.sessions.insert(
            "shared-chat".into(),
            make_remote_session(
                &format!("{prefix} Chat"),
                SessionKind::Chat,
                Status::Working,
                None,
            ),
        );
        ov.sessions.insert(
            "shared-m-slot".into(),
            make_remote_session(
                &format!("{prefix} Worker"),
                SessionKind::Chat,
                Status::Working,
                None,
            ),
        );
        ov.sessions.insert(
            "shared-s1".into(),
            make_remote_session(
                &format!("{prefix} Split 1"),
                SessionKind::Chat,
                Status::Working,
                None,
            ),
        );
        ov.sessions.insert(
            "shared-s2".into(),
            make_remote_session(
                &format!("{prefix} Split 2"),
                SessionKind::Chat,
                Status::Working,
                None,
            ),
        );
        ov.sessions.insert(
            "shared-wt-s".into(),
            make_remote_session(
                &format!("{prefix} Wt Chat"),
                SessionKind::Chat,
                Status::Working,
                None,
            ),
        );
        ov.tabs.push(make_remote_tab(
            "shared-tab",
            &format!("{prefix} Chat"),
            "shared-chat",
            None,
            false,
        ));
        ov.tabs.push(Tab {
            id: "shared-split".into(),
            name: format!("{prefix} Split"),
            project: None,
            pinned: false,
            panes: Pane::Split {
                split: SplitDirection::Row,
                sizes: [0.5, 0.5],
                a: Box::new(Pane::Leaf {
                    session: Some("shared-s1".into()),
                }),
                b: Box::new(Pane::Leaf {
                    session: Some("shared-s2".into()),
                }),
            },
            shells: Vec::new(),
            has_local_files: false,
        });
        ov.tabs.push(make_remote_tab(
            "shared-wt-tab",
            &format!("{prefix} Wt Chat"),
            "shared-wt-s",
            None,
            false,
        ));
        ov.missions.push(make_remote_mission(
            "shared-mission",
            &format!("{prefix} Mission"),
            "shared-m-slot",
            None,
            Some("shared-chat"),
            false,
        ));
        ov
    };

    let ov_a = build_host_overview("Alpha");
    let mut ov_b = build_host_overview("Beta");
    fake.set_per_computer_overview("host-a", ov_a.clone());
    fake.set_per_computer_overview("host-b", ov_b.clone());
    clients.update(&mut cx, |c, cx| {
        c.refresh(cx);
        c.connections.insert("host-a".into(), Connection::Connected);
        c.overviews.insert("host-a".into(), ov_a);
        c.connections.insert("host-b".into(), Connection::Connected);
        c.overviews.insert("host-b".into(), ov_b.clone());
        cx.notify();
    });

    let window = add_window(&mut cx, &store, temp.path(), "all-hosts-archive-cross-host");
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    wait_for_computers(&mut visual, &clients, &["self", "host-a", "host-b"]);

    // Focus host-a's shared-tab inside All Hosts.
    window
        .update(&mut visual, |root, window, cx| {
            root.choose_all_hosts(window, cx);
            root.open_remote_tab_from_all_hosts(
                "host-a",
                "shared-tab".into(),
                "shared-chat".into(),
                window,
                cx,
            );
        })
        .unwrap();
    wait_until(
        &mut visual,
        "host-a worktree archive discovered",
        |visual| {
            window
                .read_with(visual, |root, cx| {
                    root.remote_client.computer_id() == Some("host-a")
                        && root.front_page_client(cx).supports_worktree_archive()
                })
                .unwrap()
        },
    );
    refresh_and_render(&mut visual);

    let archive_label = crate::i18n::text("ui.archive");
    let archive_all_label = crate::i18n::text("ui.archive_all");

    // 1. Archive inactive host-b's `shared-tab` (linked mission + clean worktree preview) while
    //    host-a's identically-named `shared-tab` is focused!
    fake.clear_action_requests();
    fake.queue_result(
        "worktreeArchivePreview",
        Ok(serde_json::json!({
            "linkedMissions": ["shared-mission"],
            "candidates": [{
                "mainCheckout": r"C:\Users\dev\beta-repo",
                "path": r"C:\Users\dev\beta-repo\.worktrees\feat-beta",
                "branch": "feat/beta",
                "commit": "abc1234",
                "uncommitted": 0
            }]
        })),
    );
    let beta_tab_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:host-b:shared-tab").unwrap();
    let beta_items = right_click_menu_items(&mut visual, window, beta_tab_bounds);
    select_open_menu_item(&mut visual, &beta_items, archive_label);
    wait_until(
        &mut visual,
        "host-b verified worktree preview opened",
        |visual| {
            window
                .read_with(visual, |root, _| {
                    root.panes.close_confirm.as_ref().is_some_and(|confirm| {
                        confirm.remote_preview.as_ref().is_some_and(|rp| {
                            rp.status
                                == crate::surfaces::panes::RemoteArchivePreviewStatus::Verified
                        })
                    })
                })
                .unwrap()
        },
    );
    refresh_and_render(&mut visual);

    assert!(visual
        .debug_bounds("CONFIRM_LINKED_MISSION shared-mission")
        .is_some());
    assert!(visual
        .debug_bounds("CONFIRM_WORKTREE_CLEAN feat/beta true")
        .is_some());
    // Preview went ONLY to host-b, never host-a; focused workspace stays on host-a!
    assert!(fake
        .action_requests_for("host-b")
        .iter()
        .any(|req| req["type"] == "worktreeArchivePreview"));
    assert!(
        !fake
            .action_requests_for("host-a")
            .iter()
            .any(|req| matches!(
                req["type"].as_str(),
                Some("worktreeArchivePreview" | "archive" | "worktreeRemove")
            )),
        "host-a must receive ZERO archive/preview/worktreeRemove requests"
    );
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("host-a"));
            let confirm = root.panes.close_confirm.as_ref().unwrap();
            assert_eq!(
                root.confirm_remote_computer_id(confirm).as_deref(),
                Some("host-b")
            );
            assert_eq!(
                root.remote_session_for("host-b", "shared-chat", cx)
                    .map(|s| s.label(None)),
                Some("Beta Chat".into())
            );
            let linked =
                root.remote_linked_missions_for_chats("host-b", &["shared-chat".into()], cx);
            assert_eq!(linked.len(), 1);
            assert_eq!(linked[0].title, "Beta Mission");
        })
        .unwrap();

    // Disconnecting active workspace host-a does NOT drop host-b's open archive dialog.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host-a", "state": "reconnecting"}),
    );
    wait_until(&mut visual, "host-a reconnecting applied", |visual| {
        clients.read_with(visual, |c, _| {
            c.connection("host-a") == Connection::Reconnecting
        })
    });
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.panes.has_close_confirm(),
                "disconnecting unrelated active host-a must keep host-b's confirm dialog"
            );
        })
        .unwrap();
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host-a", "state": "connected"}),
    );
    wait_until(&mut visual, "host-a reconnected", |visual| {
        clients.read_with(visual, |c, _| {
            c.connection("host-a") == Connection::Connected
        })
    });

    // Transient disconnect of host-b marks host-b's dialog stale and blocks Confirm until reconnect.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host-b", "state": "reconnecting"}),
    );
    wait_until(
        &mut visual,
        "host-b dialog marked stale on disconnect",
        |visual| {
            window
                .read_with(visual, |root, _| {
                    root.panes
                        .close_confirm
                        .as_ref()
                        .and_then(|c| c.remote_preview.as_ref())
                        .is_some_and(|rp| rp.stale)
                })
                .unwrap()
        },
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.confirm_terminal_close(window, cx);
            assert!(
                root.panes.has_close_confirm(),
                "confirm while host-b is disconnected must stay blocked"
            );
        })
        .unwrap();
    assert!(fake
        .action_requests_for("host-b")
        .iter()
        .all(|req| req["type"] != "archive"));

    // Reconnect host-b -> Confirm refreshes against host-b, executes archive + worktreeRemove on host-b ONLY!
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host-b", "state": "connected"}),
    );
    wait_until(
        &mut visual,
        "host-b rediscovered after reconnect",
        |visual| {
            window
                .read_with(visual, |root, cx| {
                    root.remote_front_page_client_for("host-b", cx)
                        .is_some_and(|c| c.valid() && c.features_discovered())
                })
                .unwrap()
        },
    );
    fake.queue_result(
        "worktreeArchivePreview",
        Ok(serde_json::json!({
            "linkedMissions": ["shared-mission"],
            "candidates": [{
                "mainCheckout": r"C:\Users\dev\beta-repo",
                "path": r"C:\Users\dev\beta-repo\.worktrees\feat-beta",
                "branch": "feat/beta",
                "commit": "abc1234",
                "uncommitted": 0
            }]
        })),
    );
    fake.queue_result(
        "archive",
        Ok(serde_json::json!({"archivedMissions": ["shared-mission"]})),
    );
    fake.queue_result("worktreeRemove", Ok(serde_json::json!({})));
    visual.simulate_keystrokes("enter");
    wait_until(
        &mut visual,
        "host-b archive and worktreeRemove completed",
        |_| {
            let reqs = fake.action_requests_for("host-b");
            reqs.iter()
                .any(|req| req["type"] == "archive" && req["target"]["id"] == "shared-chat")
                && reqs.iter().any(|req| req["type"] == "worktreeRemove")
        },
    );
    assert!(
        !fake
            .action_requests_for("host-a")
            .iter()
            .any(|req| matches!(
                req["type"].as_str(),
                Some("archive" | "close" | "layout" | "worktreeArchivePreview" | "worktreeRemove")
            )),
        "host-a must still have ZERO archive/preview/worktreeRemove requests"
    );
    window
        .read_with(&visual, |root, _| {
            assert!(root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("host-a"));
            assert!(!root.panes.has_close_confirm());
        })
        .unwrap();

    // 2. Pending TabStart reservation on inactive host-b's `shared-split` blocks archiving host-b;
    //    once released, a colliding `shared-split` reservation on active host-a does NOT block host-b.
    fake.clear_action_requests();
    let pending_tabs = window
        .read_with(&visual, |root, cx| {
            root.app_store.read(cx).launcher_tabs_pending.clone()
        })
        .unwrap();
    let host_b_guard = crate::surfaces::start_chat::launcher::TabStart::reserve(
        pending_tabs.clone(),
        "remote:host-b:shared-split".into(),
    )
    .expect("reserve host-b shared-split");
    let beta_split_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:host-b:shared-split").unwrap();
    let beta_split_items = right_click_menu_items(&mut visual, window, beta_split_bounds);
    select_open_menu_item(&mut visual, &beta_split_items, archive_all_label);
    refresh_and_render(&mut visual);
    visual.run_until_parked();
    assert!(
        fake.action_requests_for("host-b").is_empty(),
        "pending TabStart on host-b's shared-split must block preview/archive writes"
    );
    window
        .read_with(&visual, |root, _| {
            assert!(!root.panes.has_close_confirm());
        })
        .unwrap();
    drop(host_b_guard);

    let host_a_guard = crate::surfaces::start_chat::launcher::TabStart::reserve(
        pending_tabs.clone(),
        "remote:host-a:shared-split".into(),
    )
    .expect("reserve colliding host-a shared-split");
    fake.queue_result(
        "worktreeArchivePreview",
        Ok(serde_json::json!({"linkedMissions": [], "candidates": []})),
    );
    let beta_split_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:host-b:shared-split").unwrap();
    let beta_split_items = right_click_menu_items(&mut visual, window, beta_split_bounds);
    select_open_menu_item(&mut visual, &beta_split_items, archive_all_label);
    wait_until(&mut visual, "host-b split archived", |_| {
        let reqs = fake.action_requests_for("host-b");
        reqs.iter()
            .any(|req| req["type"] == "archive" && req["target"]["id"] == "shared-s1")
            && reqs
                .iter()
                .any(|req| req["type"] == "archive" && req["target"]["id"] == "shared-s2")
    });
    drop(host_a_guard);
    assert!(
        !fake
            .action_requests_for("host-a")
            .iter()
            .any(|req| matches!(
                req["type"].as_str(),
                Some("archive" | "close" | "layout" | "worktreeArchivePreview")
            )),
        "Archive all on host-b must never touch host-a"
    );

    // 3a. A TabStart reservation acquired on host-b while its confirm dialog is open blocks execution on Confirm.
    fake.clear_action_requests();
    fake.queue_result(
        "worktreeArchivePreview",
        Ok(serde_json::json!({
            "linkedMissions": [],
            "candidates": [{
                "mainCheckout": r"C:\Users\dev\beta-repo",
                "path": r"C:\Users\dev\beta-repo\.worktrees\feat-wt",
                "branch": "feat/wt",
                "commit": "def5678",
                "uncommitted": 0
            }]
        })),
    );
    let beta_wt_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:host-b:shared-wt-tab").unwrap();
    let beta_wt_items = right_click_menu_items(&mut visual, window, beta_wt_bounds);
    select_open_menu_item(&mut visual, &beta_wt_items, archive_label);
    wait_until(
        &mut visual,
        "host-b wt confirm opened for TabStart check",
        |visual| {
            window
                .read_with(visual, |root, _| root.panes.has_close_confirm())
                .unwrap()
        },
    );
    let late_host_b_guard = crate::surfaces::start_chat::launcher::TabStart::reserve(
        pending_tabs.clone(),
        "remote:host-b:shared-wt-tab".into(),
    )
    .expect("reserve host-b shared-wt-tab while confirm open");
    window
        .update(&mut visual, |root, window, cx| {
            root.confirm_terminal_close(window, cx);
        })
        .unwrap();
    refresh_and_render(&mut visual);
    visual.run_until_parked();
    assert!(
        fake.action_requests_for("host-b")
            .iter()
            .all(|req| req["type"] != "archive" && req["type"] != "worktreeRemove"),
        "TabStart reservation acquired while confirm is open must block archive/worktreeRemove"
    );
    drop(late_host_b_guard);

    // 3b. Target disappearing from host-b's overview while confirm dialog is open cancels cleanly with zero writes.
    fake.clear_action_requests();
    fake.queue_result(
        "worktreeArchivePreview",
        Ok(serde_json::json!({
            "linkedMissions": [],
            "candidates": [{
                "mainCheckout": r"C:\Users\dev\beta-repo",
                "path": r"C:\Users\dev\beta-repo\.worktrees\feat-wt",
                "branch": "feat/wt",
                "commit": "def5678",
                "uncommitted": 0
            }]
        })),
    );
    let beta_wt_bounds =
        bounds_of(&mut visual, "ALL_HOSTS_TITLE:remote:host-b:shared-wt-tab").unwrap();
    let beta_wt_items = right_click_menu_items(&mut visual, window, beta_wt_bounds);
    select_open_menu_item(&mut visual, &beta_wt_items, archive_label);
    wait_until(&mut visual, "host-b wt confirm opened", |visual| {
        window
            .read_with(visual, |root, _| root.panes.has_close_confirm())
            .unwrap()
    });
    ov_b.sessions.remove("shared-wt-s");
    ov_b.tabs.retain(|t| t.id != "shared-wt-tab");
    fake.set_per_computer_overview("host-b", ov_b.clone());
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer": "host-b", "overview": ov_b}),
    );
    wait_until(
        &mut visual,
        "host-b confirm cancelled when tab vanished",
        |visual| {
            window
                .read_with(visual, |root, _| !root.panes.has_close_confirm())
                .unwrap()
        },
    );
    assert!(fake
        .action_requests_for("host-b")
        .iter()
        .all(|req| req["type"] != "archive" && req["type"] != "worktreeRemove"));
    assert!(fake.action_requests_for("host-a").is_empty());
}
