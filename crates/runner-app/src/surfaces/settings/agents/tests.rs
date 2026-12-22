use super::*;
use gpui::px;
use runner_core::protocol::runtime::ShellDiscoveryStatus;

#[test]
fn tabs_follow_catalog_support() {
    for runtime in [Runtime::Codex, Runtime::ClaudeCode] {
        assert!(supports_tab(runtime, AgentTab::General));
        assert!(supports_tab(runtime, AgentTab::Skills));
        assert!(supports_tab(runtime, AgentTab::Mcp));
    }
    assert!(supports_tab(Runtime::Pi, AgentTab::Skills));
    assert!(!supports_tab(Runtime::Pi, AgentTab::Mcp));
    assert!(!supports_tab(Runtime::Shell, AgentTab::Skills));
    assert!(!supports_tab(Runtime::Shell, AgentTab::Mcp));
}

#[test]
fn no_shell_description_reports_missing_login_shell() {
    let shell = ShellDiscoveryStatus {
        shell: None,
        outcome: Some(DiscoveryOutcome::NoShell),
        duration_ms: None,
        checking: false,
        using_last_known_good: false,
        last_known_good_captured_at: None,
    };
    assert_eq!(
        shell_description(Some(&shell)),
        "No supported login shell was configured; set an executable override below."
    );
}

#[test]
fn windows_registry_description_does_not_claim_a_shell_probe() {
    let shell = ShellDiscoveryStatus {
        shell: None,
        outcome: Some(DiscoveryOutcome::WindowsRegistry),
        duration_ms: Some(25),
        checking: false,
        using_last_known_good: false,
        last_known_good_captured_at: None,
    };
    assert_eq!(
        shell_description(Some(&shell)),
        "PATH refreshed from the Windows registry in 0.0 s. Spawned agents inherit it."
    );
}

#[test]
fn windows_registry_error_description_does_not_claim_a_shell_failure() {
    let shell = ShellDiscoveryStatus {
        shell: None,
        outcome: Some(DiscoveryOutcome::WindowsRegistryError),
        duration_ms: Some(25),
        checking: false,
        using_last_known_good: true,
        last_known_good_captured_at: Some("saved".into()),
    };
    assert_eq!(
        shell_description(Some(&shell)),
        "Could not read Windows PATH from the registry; refresh or set an override below."
    );
}

fn runtime(state: RuntimeRowState) -> RuntimeExecutableStatus {
    RuntimeExecutableStatus {
        install_command: None,
        can_install: false,
        install_missing_tool: None,
        launch_options: Default::default(),
        name: Runtime::Codex,
        display_name: "Codex".into(),
        command: "codex".into(),
        default_model: None,
        default_effort: None,
        detected_path: None,
        override_path: None,
        effective_command: None,
        effective_source: None,
        state,
        invalid_reason: None,
        installed_version: None,
        available_version: None,
        min_version: Some("0.149.0".into()),
        below_minimum: false,
        sign_in: Default::default(),
        execution_preference: Default::default(),
        wsl_supported: true,
        wsl: None,
    }
}

#[test]
fn wsl_usage_uses_linux_detection_even_without_a_windows_install() {
    use crate::surfaces::app_shell::usage_installed_from_status;
    let mut row = runtime(RuntimeRowState::NotFound);
    row.execution_preference = runner_core::wsl_paths::ExecutionPreference::Wsl2;
    row.wsl = Some(runner_core::protocol::runtime::WslRuntimeProbe {
        runtime: Runtime::Codex,
        probed: true,
        detected_path: Some("/usr/bin/codex".into()),
        installed_version: None,
        min_version: None,
        below_minimum: false,
        default_model: None,
        default_effort: None,
        error: None,
    });
    assert_eq!(
        usage_installed_from_status(&status(row.clone(), false)),
        vec![Runtime::Codex]
    );
    row.effective_source = Some(runner_core::protocol::RuntimeCommandSource::Detected);
    row.wsl = None;
    assert!(usage_installed_from_status(&status(row.clone(), false)).is_empty());
    row.execution_preference = Default::default();
    assert_eq!(
        usage_installed_from_status(&status(row, false)),
        vec![Runtime::Codex]
    );
}

fn status(runtime: RuntimeExecutableStatus, checking: bool) -> RuntimeStatusResponse {
    RuntimeStatusResponse {
        shell: ShellDiscoveryStatus {
            shell: Some("/bin/zsh".into()),
            outcome: Some(DiscoveryOutcome::Ok),
            duration_ms: Some(25),
            checking,
            using_last_known_good: false,
            last_known_good_captured_at: None,
        },
        npm_available: true,
        runtimes: vec![runtime],
        wsl: None,
    }
}

#[test]
fn partitions_all_six_states_in_catalog_order() {
    let rows = [
        RuntimeRowState::NotFound,
        RuntimeRowState::Detected,
        RuntimeRowState::InvalidOverride,
        RuntimeRowState::Override,
        RuntimeRowState::Checking,
        RuntimeRowState::ProbeTimedOut,
    ]
    .map(runtime);
    let (installed, not_installed) = partition_runtimes(&rows, &[], None);
    assert_eq!(
        installed.iter().map(|row| row.state).collect::<Vec<_>>(),
        [
            RuntimeRowState::Detected,
            RuntimeRowState::Override,
            RuntimeRowState::Checking,
            RuntimeRowState::ProbeTimedOut,
        ]
    );
    assert_eq!(
        not_installed
            .iter()
            .map(|row| row.state)
            .collect::<Vec<_>>(),
        [RuntimeRowState::NotFound, RuntimeRowState::InvalidOverride]
    );
}

#[test]
fn partition_tracks_probe_and_override_transitions_without_stored_state() {
    let mut rows = [runtime(RuntimeRowState::NotFound)];
    for (state, installed_count) in [
        (RuntimeRowState::NotFound, 0),
        (RuntimeRowState::Checking, 1),
        (RuntimeRowState::Detected, 1),
        (RuntimeRowState::Checking, 1),
        (RuntimeRowState::ProbeTimedOut, 1),
        (RuntimeRowState::NotFound, 0),
        (RuntimeRowState::Override, 1),
        (RuntimeRowState::InvalidOverride, 0),
        (RuntimeRowState::NotFound, 0),
    ] {
        rows[0].state = state;
        let (installed, not_installed) = partition_runtimes(&rows, &[], None);
        assert_eq!(installed.len(), installed_count, "{state:?}");
        assert_eq!(not_installed.len(), 1 - installed_count, "{state:?}");
        assert_eq!(
            runtime_presentation(&rows[0], None, None, false).spinning,
            state == RuntimeRowState::Checking,
        );
    }
}

#[test]
fn derives_every_runtime_row_state() {
    let cases = [
        (RuntimeRowState::Detected, None, "Detected"),
        (RuntimeRowState::Override, None, "Override"),
        (RuntimeRowState::NotFound, None, "Not found"),
        (RuntimeRowState::Checking, None, "Checking…"),
        (
            RuntimeRowState::ProbeTimedOut,
            Some(DiscoveryOutcome::Timeout),
            "Probe timed out",
        ),
        (RuntimeRowState::InvalidOverride, None, "Invalid"),
    ];
    for (state, outcome, badge) in cases {
        assert_eq!(
            runtime_presentation(&runtime(state), outcome, None, false).badge,
            badge
        );
    }
    assert_eq!(
        runtime_presentation(
            &runtime(RuntimeRowState::Detected),
            None,
            Some("Not executable"),
            false,
        )
        .badge,
        "Invalid"
    );
    assert_eq!(
        runtime_presentation(
            &runtime(RuntimeRowState::ProbeTimedOut),
            Some(DiscoveryOutcome::WindowsRegistryError),
            None,
            false,
        )
        .caption
        .as_deref(),
        Some("Windows PATH refresh failed. Refresh or set an explicit executable path.")
    );
}

fn versioned(
    state: RuntimeRowState,
    installed: Option<&str>,
    available: Option<&str>,
) -> RuntimeExecutableStatus {
    let mut row = runtime(state);
    row.detected_path = Some("/Users/jason/.nvm/bin/codex".into());
    row.installed_version = installed.map(str::to_owned);
    row.available_version = available.map(str::to_owned);
    row
}

#[test]
fn caption_leads_with_the_version_and_the_update_arrow() {
    let caption = |row: &RuntimeExecutableStatus, validation: Option<&str>| {
        runtime_presentation(row, Some(DiscoveryOutcome::Ok), validation, false).caption
    };
    assert_eq!(
        caption(
            &versioned(RuntimeRowState::Detected, Some("0.153.4"), None),
            None
        )
        .as_deref(),
        Some("0.153.4 · Detected: /Users/jason/.nvm/bin/codex")
    );
    assert_eq!(
        caption(
            &versioned(RuntimeRowState::Detected, Some("0.153.4"), Some("0.155.0")),
            None
        )
        .as_deref(),
        Some("0.153.4 → 0.155.0 · Detected: /Users/jason/.nvm/bin/codex")
    );
    assert_eq!(
        caption(
            &versioned(RuntimeRowState::Override, Some("0.155.1"), None),
            None
        )
        .as_deref(),
        Some("0.155.1 · Detected: /Users/jason/.nvm/bin/codex")
    );
    assert_eq!(
        caption(&versioned(RuntimeRowState::Detected, None, None), None),
        None
    );
    assert_eq!(
        caption(
            &versioned(RuntimeRowState::Detected, Some("0.153.4"), None),
            Some("Not an executable file.")
        )
        .as_deref(),
        Some("Not an executable file.")
    );
}

#[test]
fn update_button_shows_only_with_a_newer_version_and_allows_running_sessions() {
    let current = versioned(RuntimeRowState::Detected, Some("0.155.0"), None);
    assert_eq!(update_action(&current, 3), None);
    assert_eq!(
        update_action(&versioned(RuntimeRowState::Detected, None, None), 0),
        None
    );
    let mut cursor = versioned(RuntimeRowState::Detected, Some("0.1.0"), None);
    cursor.name = Runtime::Cursor;
    cursor.display_name = "Cursor".into();
    assert_eq!(update_action(&cursor, 0), None);

    let mut trae = versioned(RuntimeRowState::Detected, Some("0.217.0"), None);
    trae.name = Runtime::Trae;
    trae.display_name = "TRAE CLI 2.0".into();
    assert_eq!(update_action(&trae, 0), None);
    let mut trae_newer = versioned(RuntimeRowState::Detected, Some("0.217.0"), Some("0.218.0"));
    trae_newer.name = Runtime::Trae;
    trae_newer.display_name = "TRAE CLI 2.0".into();
    assert_eq!(
        update_action(&trae_newer, 0),
        Some(UpdateAction { caption: None })
    );

    let stale = versioned(RuntimeRowState::Detected, Some("0.153.4"), Some("0.155.0"));
    assert_eq!(
        update_action(&stale, 0),
        Some(UpdateAction { caption: None })
    );
    assert_eq!(
        update_action(&stale, 1),
        Some(UpdateAction {
            caption: Some("1 running Codex session keeps 0.153.4 until it relaunches.".into()),
        })
    );
    assert_eq!(
        update_action(&stale, 3),
        Some(UpdateAction {
            caption: Some("3 running Codex sessions keep 0.153.4 until they relaunch.".into()),
        })
    );

    // Non-npm self-updatable runtimes below minimum (Antigravity 1.5.27, Grok 1.0.88,
    // OpenCode 2.0.29, TRAE CLI 2.0 0.200.19) still offer Update in Settings -> Agents,
    // while withheld OpenCode v1 (1.19.5) does not.
    for (runtime, display_name, installed) in [
        (Runtime::Antigravity, "Antigravity CLI", "1.5.27"),
        (Runtime::Grok, "Grok", "1.0.88"),
        (Runtime::OpenCode, "OpenCode v2", "2.0.29"),
        (Runtime::Trae, "TRAE CLI 2.0", "0.200.19"),
    ] {
        let mut old = versioned(RuntimeRowState::Detected, Some(installed), None);
        old.name = runtime;
        old.display_name = display_name.into();
        old.below_minimum = true;
        assert_eq!(update_action(&old, 0), Some(UpdateAction { caption: None }));
    }
    let mut agy_optional = versioned(RuntimeRowState::Detected, Some("1.5.28"), Some("1.6.1"));
    agy_optional.name = Runtime::Antigravity;
    agy_optional.display_name = "Antigravity CLI".into();
    agy_optional.min_version = Some("1.5.28".into());
    agy_optional.below_minimum = false;
    assert_eq!(
        update_action(&agy_optional, 0),
        Some(UpdateAction { caption: None })
    );
    assert_eq!(
        version_caption(&agy_optional).as_deref(),
        Some("1.5.28 → 1.6.1")
    );
    for withheld in ["1.19.5", "2.0.0-rc.1"] {
        let mut opencode_v1 = versioned(RuntimeRowState::Detected, Some(withheld), None);
        opencode_v1.name = Runtime::OpenCode;
        opencode_v1.display_name = "OpenCode v2".into();
        opencode_v1.below_minimum = true;
        assert_eq!(update_action(&opencode_v1, 0), None);
    }
}

#[test]
fn update_button_sits_before_the_toggle_only_while_an_update_exists() {
    let mut cx = gpui::TestAppContext::single();
    let mut stale = versioned(RuntimeRowState::Detected, Some("0.153.4"), Some("0.155.0"));
    stale.effective_source = Some(RuntimeCommandSource::Detected);
    let (_temp, pane) = test_pane(vec![stale], false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    let update = window.debug_bounds("AGENT_UPDATE_codex").unwrap();
    let toggle = window.debug_bounds("AGENT_TOGGLE_codex").unwrap();
    assert!(update.right() <= toggle.left());
    assert!(update.top() < toggle.bottom() && update.bottom() > toggle.top());
    assert!(window.debug_bounds("AGENT_UPDATE_CAPTION_codex").is_none());

    open_test_page(pane, Runtime::Codex, &mut window);
    pane.update(&mut window, |pane, _, cx| {
        pane.live_sessions.insert(Runtime::Codex, 2);
        cx.notify();
    })
    .unwrap();
    window.run_until_parked();
    assert!(window.debug_bounds("AGENT_UPDATE_CAPTION_codex").is_some());

    // A fresh window: gpui keeps debug bounds of elements no longer drawn.
    let mut cx = gpui::TestAppContext::single();
    let mut current = versioned(RuntimeRowState::Detected, Some("0.155.0"), None);
    current.effective_source = Some(RuntimeCommandSource::Detected);
    let (_temp, pane) = test_pane(vec![current], false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENT_TOGGLE_codex").is_some());
    assert!(window.debug_bounds("AGENT_UPDATE_codex").is_none());

    // Antigravity shows Update both when below 1.5.28 (even without available_version)
    // and when a newer manifest version is available.
    for (installed, available, below_minimum) in
        [("1.5.27", None, true), ("1.5.28", Some("1.6.1"), false)]
    {
        let mut cx = gpui::TestAppContext::single();
        let mut agy = versioned(RuntimeRowState::Detected, Some(installed), available);
        agy.name = Runtime::Antigravity;
        agy.display_name = "Antigravity CLI".into();
        agy.command = "agy".into();
        agy.min_version = Some("1.5.28".into());
        agy.below_minimum = below_minimum;
        agy.effective_source = Some(RuntimeCommandSource::Detected);
        let (_temp, pane) = test_pane(vec![agy], false, &mut cx);
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        assert!(
            window.debug_bounds("AGENT_UPDATE_antigravity").is_some(),
            "installed={installed} available={available:?} below_minimum={below_minimum}"
        );
    }
}

#[test]
fn update_task_row_shows_only_caption_unless_failed_and_omits_output_buttons() {
    use runner_core::protocol::{RuntimeTaskKind, RuntimeUpdateState, RuntimeUpdateTask};

    let mut stale = versioned(RuntimeRowState::Detected, Some("0.153.4"), Some("0.155.0"));
    stale.effective_source = Some(RuntimeCommandSource::Detected);
    let make_task = |state: RuntimeUpdateState| RuntimeUpdateTask {
        install_command: None,
        id: "task-codex-1".into(),
        runtime: Runtime::Codex,
        kind: RuntimeTaskKind::Update,
        state,
        from_version: Some("0.153.4".into()),
        to_version: Some("0.155.0".into()),
        installed_version: (state == RuntimeUpdateState::Succeeded).then(|| "0.155.0".into()),
        step: String::new(),
        message: None,
        exit_code: None,
        running_sessions: 0,
    };

    // Active, succeeded, and may-need-input states render only the vertically centered caption
    // (no Retry/Reinstall button and no Show output / Answer button).
    for state in [
        RuntimeUpdateState::Running,
        RuntimeUpdateState::Succeeded,
        RuntimeUpdateState::MayNeedInput,
    ] {
        let mut cx = gpui::TestAppContext::single();
        let (_temp, pane) = test_pane(vec![stale.clone()], false, &mut cx);
        pane.update(&mut cx, |pane, _, cx| {
            pane.tasks = vec![make_task(state)];
            cx.notify();
        })
        .unwrap();
        cx.run_until_parked();
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        let card = window.debug_bounds("AGENT_CARD_codex").unwrap();
        let toggle = window.debug_bounds("AGENT_TOGGLE_codex").unwrap();
        let update = window.debug_bounds("AGENT_UPDATE_codex").unwrap();
        let caption = window.debug_bounds("AGENT_TASK_CAPTION_codex").unwrap();
        assert!(
            window.debug_bounds("AGENT_TASK_RETRY_codex").is_none(),
            "{state:?} should not show Retry/Reinstall"
        );
        assert!(
            (update.size.width - caption.size.width).abs() <= px(0.5)
                && (update.size.height - caption.size.height).abs() <= px(0.5),
            "{state:?} update container {update:?} should collapse to caption only {caption:?}"
        );
        assert!(
            (caption.center().y - toggle.center().y).abs() <= px(1.)
                && (caption.center().y - card.center().y).abs() <= px(1.),
            "{state:?} caption {caption:?} should center vertically against toggle {toggle:?} and card {card:?}"
        );

        // Detail page header also renders only the centered caption without output/answer buttons.
        open_test_page(pane, Runtime::Codex, &mut window);
        let detail_toggle = window.debug_bounds("AGENT_TOGGLE_codex").unwrap();
        let detail_update = window.debug_bounds("AGENT_UPDATE_codex").unwrap();
        let detail_caption = window.debug_bounds("AGENT_TASK_CAPTION_codex").unwrap();
        assert!(window.debug_bounds("AGENT_TASK_RETRY_codex").is_none());
        assert!(
            (detail_update.size.height - detail_caption.size.height).abs() <= px(0.5),
            "{state:?} detail header update {detail_update:?} should collapse to caption {detail_caption:?}"
        );
        assert!(
            (detail_caption.center().y - detail_toggle.center().y).abs() <= px(1.),
            "{state:?} detail caption {detail_caption:?} should center against toggle {detail_toggle:?}"
        );
    }

    // Failed and BrokenAfterStop keep only Retry / Reinstall alongside the caption (still no
    // Show output / Answer button).
    for state in [
        RuntimeUpdateState::Failed,
        RuntimeUpdateState::BrokenAfterStop,
    ] {
        let mut cx = gpui::TestAppContext::single();
        let (_temp, pane) = test_pane(vec![stale.clone()], false, &mut cx);
        pane.update(&mut cx, |pane, _, cx| {
            pane.tasks = vec![make_task(state)];
            cx.notify();
        })
        .unwrap();
        cx.run_until_parked();
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        let update = window.debug_bounds("AGENT_UPDATE_codex").unwrap();
        let caption = window.debug_bounds("AGENT_TASK_CAPTION_codex").unwrap();
        let retry = window.debug_bounds("AGENT_TASK_RETRY_codex").unwrap();
        assert!(retry.top() >= caption.bottom());
        assert!(
            (update.size.width - caption.size.width.max(retry.size.width)).abs() <= px(1.),
            "{state:?} button row should hold only Retry/Reinstall, got update={update:?}, caption={caption:?}, retry={retry:?}"
        );
        assert!(
            (update.size.height - (caption.size.height + retry.size.height + px(4.))).abs()
                <= px(1.),
            "{state:?} update height {update:?} should match caption + gap + retry"
        );
    }
}

#[test]
fn formats_known_partial_and_unknown_runtime_defaults() {
    let mut runtime = runtime(RuntimeRowState::Detected);
    runtime.default_model = Some("claude-fable-5[1m]".into());
    runtime.default_effort = Some("xhigh".into());
    assert_eq!(
        runtime_default_value(runtime.default_model.as_deref()),
        "claude-fable-5[1m]"
    );
    assert_eq!(
        runtime_default_effort_value(runtime.default_effort.as_deref()),
        "xhigh"
    );

    runtime.default_effort = None;
    assert_eq!(
        runtime_default_effort_value(runtime.default_effort.as_deref()),
        "runtime default"
    );
}

fn test_store(path: &std::path::Path, cx: &mut gpui::TestAppContext) -> Entity<AppStore> {
    use runner_daemon::{db, session, shell_path};
    use std::sync::{Arc, RwLock};
    let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let runtime_discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&path.join("runner.db")).unwrap()),
        path.into(),
        session::SessionManager::new(
            runtime_shell_env.clone(),
            runtime_discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        runtime_shell_env,
        runtime_discovery,
    );
    cx.new(|cx| {
        AppStore::new(
            core,
            None,
            None,
            path.join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    })
}

fn test_pane(
    rows: Vec<RuntimeExecutableStatus>,
    checking: bool,
    cx: &mut gpui::TestAppContext,
) -> (tempfile::TempDir, gpui::WindowHandle<AgentsPane>) {
    test_pane_with_settings(rows, checking, AppSettings::default(), cx)
}

fn test_catalog() -> Vec<RuntimeCatalogEntry> {
    runner_core::protocol::runtime_metadata::runtime_list()
        .into_iter()
        .map(|entry| RuntimeCatalogEntry {
            installed_version: None,
            available_version: None,
            min_version: None,
            below_minimum: false,
            name: entry.name,
            capabilities: runner_core::protocol::runtime::RuntimeCatalogEntry::for_runtime(
                entry.name,
            )
            .map(|entry| entry.capabilities)
            .unwrap_or_default(),
            display_name: entry.display_name,
            command: entry.command,
            native_fork: entry.native_fork,
            description: "Test agent description".into(),
            install_url: "https://example.com/install".into(),
            default_enabled: true,
            available: false,
            default_model: None,
            default_effort: None,
            models: Vec::new(),
            efforts: Vec::new(),
            wsl_distro: None,
        })
        .collect()
}

fn test_pane_with_settings(
    rows: Vec<RuntimeExecutableStatus>,
    checking: bool,
    settings: AppSettings,
    cx: &mut gpui::TestAppContext,
) -> (tempfile::TempDir, gpui::WindowHandle<AgentsPane>) {
    let temp = tempfile::tempdir().unwrap();
    let store = test_store(temp.path(), cx);
    store.update(cx, |store, _| store.settings = settings);
    let pane = cx.add_window(|window, cx| {
        window.resize(gpui::size(px(1200.), px(1200.)));
        let mut pane = AgentsPane::new(WeakEntity::new_invalid(), store, window, cx);
        pane.catalog = test_catalog();
        let mut snapshot = status(runtime(RuntimeRowState::NotFound), checking);
        snapshot.runtimes = rows;
        pane.apply_status(snapshot, cx);
        pane
    });
    cx.run_until_parked();
    (temp, pane)
}

fn open_test_page(
    pane: gpui::WindowHandle<AgentsPane>,
    runtime: Runtime,
    window: &mut gpui::VisualTestContext,
) {
    let row = window
        .debug_bounds(Box::leak(format!("AGENT_CARD_{runtime}").into_boxed_str()))
        .unwrap();
    window.simulate_click(
        gpui::point(row.left() + px(24.), row.center().y),
        gpui::Modifiers::default(),
    );
    window.run_until_parked();
    pane.read_with(window, |pane, _| {
        assert_eq!(pane.selected_runtime, Some(runtime))
    })
    .unwrap();
}

#[test]
fn all_installed_collapses_not_installed_to_one_line() {
    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![runtime(RuntimeRowState::Detected)], false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENTS_INSTALLED_EMPTY").is_none());
    assert!(window.debug_bounds("AGENTS_NOT_INSTALLED_HEADER").is_none());
    let empty = window.debug_bounds("AGENTS_NOT_INSTALLED_EMPTY").unwrap();
    assert!(empty.size.height <= px(18.));
    let installed = window.debug_bounds("AGENTS_INSTALLED").unwrap();
    let card = window.debug_bounds("AGENT_CARD_codex").unwrap();
    assert!(installed.top() <= card.top() && installed.bottom() >= card.bottom());
    assert!(empty.top() >= installed.bottom());
}

#[test]
fn checking_does_not_claim_all_agents_are_installed() {
    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![runtime(RuntimeRowState::Checking)], true, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENTS_NOT_INSTALLED_EMPTY").is_none());
    assert!(window.debug_bounds("AGENTS_NOT_INSTALLED_HEADER").is_none());
    let installed = window.debug_bounds("AGENTS_INSTALLED").unwrap();
    let card = window.debug_bounds("AGENT_CARD_codex").unwrap();
    assert!(installed.top() <= card.top() && installed.bottom() >= card.bottom());
    assert!(window.debug_bounds("AGENT_BADGE_codex").is_some());
}

#[test]
fn none_installed_invites_installation_above_all_missing_cards() {
    let mut cx = gpui::TestAppContext::single();
    let rows = runner_core::protocol::runtime_metadata::runtime_list()
        .into_iter()
        .map(|entry| {
            let mut row = runtime(RuntimeRowState::NotFound);
            row.name = entry.name;
            row.display_name = entry.display_name;
            row.command = entry.command;
            row
        })
        .collect();
    let (_temp, pane) = test_pane(rows, false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    let invitation = window.debug_bounds("AGENTS_INSTALLED_EMPTY").unwrap();
    let header = window.debug_bounds("AGENTS_NOT_INSTALLED_HEADER").unwrap();
    assert!(invitation.bottom() < header.top());
    assert!(window.debug_bounds("AGENTS_NOT_INSTALLED_EMPTY").is_none());
    let mut previous_bottom = header.bottom();
    for selector in [
        "AGENT_CARD_codex",
        "AGENT_CARD_claude-code",
        "AGENT_CARD_antigravity",
        "AGENT_CARD_pi",
        "AGENT_CARD_copilot",
        "AGENT_CARD_trae",
    ] {
        let card = window.debug_bounds(selector).unwrap();
        assert!(card.top() >= previous_bottom, "{selector}");
        previous_bottom = card.bottom();
    }
}

#[test]
fn install_box_follows_the_description_before_executable_and_omits_empty_guides() {
    let mut cx = gpui::TestAppContext::single();
    let rows = runner_core::protocol::runtime_metadata::runtime_list()
        .into_iter()
        .filter(|entry| matches!(entry.name, Runtime::Codex | Runtime::Trae))
        .map(|entry| {
            let mut row = runtime(RuntimeRowState::NotFound);
            row.name = entry.name;
            row.display_name = entry.display_name;
            row.command = entry.command;
            row
        })
        .collect();
    let (_temp, pane) = test_pane(rows, false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    open_test_page(pane, Runtime::Codex, &mut window);
    let description = window.debug_bounds("AGENT_DESCRIPTION_codex").unwrap();
    let install = window.debug_bounds("AGENT_INSTALL_codex").unwrap();
    assert!(install.top() >= description.bottom());
    assert!(install.bottom() <= window.debug_bounds("AGENT_EXECUTABLE_codex").unwrap().top());
    assert!(window.debug_bounds("AGENT_GUIDE_codex").is_some());
    assert!(window.debug_bounds("AGENT_COPY_codex").is_some());
    assert!(window.debug_bounds("AGENT_ROW_INSTALL_codex").is_none());
    pane.update(&mut window, |pane, _, cx| {
        pane.open_runtime(Runtime::Trae, cx);
    })
    .unwrap();
    window.run_until_parked();
    assert!(window.debug_bounds("AGENT_PAGE_trae").is_some());
    assert!(window.debug_bounds("AGENT_DESCRIPTION_trae").is_some());
    assert!(window.debug_bounds("AGENT_INSTALL_trae").is_some());

    pane.update(&mut window, |pane, _, cx| {
        let entry = pane
            .catalog
            .iter_mut()
            .find(|entry| entry.name == Runtime::Trae)
            .unwrap();
        entry.description.clear();
        entry.install_url.clear();
        cx.notify();
    })
    .unwrap();
    window.run_until_parked();
    assert!(window.debug_bounds("AGENT_PAGE_trae").is_some());
    assert!(window.debug_bounds("AGENT_DESCRIPTION_trae").is_none());
    assert!(window.debug_bounds("AGENT_INSTALL_trae").is_none());
}

#[test]
fn invalid_override_keeps_validation_and_moves_after_a_valid_override() {
    let mut row = runtime(RuntimeRowState::InvalidOverride);
    row.override_path = Some("/missing/codex".into());
    row.invalid_reason = Some("Codex executable does not exist: /missing/codex".into());
    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![row], false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    open_test_page(pane, Runtime::Codex, &mut window);
    assert!(window.debug_bounds("AGENT_VALIDATION_codex").is_some());
    assert!(window.debug_bounds("AGENT_RESET_codex").is_some());
    assert!(window.debug_bounds("AGENT_INSTALL_codex").is_some());
    assert!(window.debug_bounds("AGENT_MODEL_LINE_codex").is_none());
    assert!(window.debug_bounds("AGENT_TOGGLE_codex").is_none());
    assert!(window.debug_bounds("AGENT_SET_DEFAULT_codex").is_none());
    assert!(window.debug_bounds("AGENT_BADGE_codex").is_none());
    pane.update(&mut window, |pane, _, cx| {
        let mut row = runtime(RuntimeRowState::Override);
        row.override_path = Some("/valid/codex".into());
        row.effective_source = Some(RuntimeCommandSource::Override);
        pane.apply_status(status(row, false), cx);
        assert!(pane.validation.is_empty());
        cx.notify();
    })
    .unwrap();
    window.run_until_parked();
    assert!(window.debug_bounds("AGENT_MODEL_LINE_codex").is_some());
    assert!(window.debug_bounds("AGENT_TOGGLE_codex").is_some());
    assert!(window.debug_bounds("AGENT_SET_DEFAULT_codex").is_some());
    assert!(window.debug_bounds("AGENT_BADGE_codex").is_none());
    pane.read_with(&window, |pane, _| {
        assert_eq!(pane.selected_runtime, Some(Runtime::Codex))
    })
    .unwrap();
    pane.update(&mut window, |pane, _, cx| {
        pane.apply_status(status(runtime(RuntimeRowState::NotFound), false), cx);
        cx.notify();
    })
    .unwrap();
    window.run_until_parked();
    assert!(window.debug_bounds("AGENT_PAGE_codex").is_some());
}

#[test]
fn compact_rows_and_agent_defaults_fit_at_two_rem_sizes() {
    for rem in [16., 20.8] {
        let mut cx = gpui::TestAppContext::single();
        let mut claude = runtime(RuntimeRowState::Detected);
        claude.name = Runtime::ClaudeCode;
        claude.display_name = "Claude Code".into();
        claude.default_model = Some("claude-fable-5[1m]".into());
        claude.default_effort = Some("xhigh".into());
        let (_temp, pane) = test_pane(
            vec![claude, runtime(RuntimeRowState::NotFound)],
            false,
            &mut cx,
        );
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        pane.update(&mut window, |_, window, _| {
            window.set_rem_size(px(rem));
            window.refresh();
        })
        .unwrap();
        window.run_until_parked();
        let row = window.debug_bounds("AGENT_CARD_claude-code").unwrap();
        assert!((row.size.height - px(64. * rem / 16.)).abs() <= px(1.));
        assert!(window
            .debug_bounds("AGENT_MODEL_LINE_claude-code")
            .is_none());
        open_test_page(pane, Runtime::ClaudeCode, &mut window);
        let page = window.debug_bounds("AGENT_PAGE_claude-code").unwrap();
        let model = window.debug_bounds("AGENT_MODEL_LINE_claude-code").unwrap();
        assert!(model.bottom() <= page.bottom());
        assert!(window.debug_bounds("AGENT_MCP_LINE_claude-code").is_none());
        assert!(window.debug_bounds("AGENT_MODEL_LINE_codex").is_none());
    }
}

#[test]
fn every_runtime_row_opens_its_page_and_breadcrumb_returns() {
    for installed in [false, true] {
        let mut cx = gpui::TestAppContext::single();
        let rows: Vec<_> = runner_core::protocol::runtime_metadata::runtime_list()
            .into_iter()
            .map(|entry| {
                let mut row = runtime(if installed {
                    RuntimeRowState::Detected
                } else {
                    RuntimeRowState::NotFound
                });
                row.name = entry.name;
                row.display_name = entry.display_name;
                row.command = entry.command;
                row
            })
            .collect();
        let names: Vec<_> = rows.iter().map(|row| row.name).collect();
        let (_temp, pane) = test_pane(rows, false, &mut cx);
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        for name in names {
            open_test_page(pane, name, &mut window);
            assert!(window
                .debug_bounds(Box::leak(format!("AGENT_PAGE_{name}").into_boxed_str()))
                .is_some());
            let back = window.debug_bounds("AGENTS_BREADCRUMB").unwrap();
            window.simulate_click(back.center(), gpui::Modifiers::default());
            window.run_until_parked();
            pane.read_with(&window, |pane, _| assert_eq!(pane.selected_runtime, None))
                .unwrap();
        }
    }
}

#[test]
fn list_toggle_changes_preference_without_opening_the_agent() {
    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![runtime(RuntimeRowState::Detected)], false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    let toggle = window.debug_bounds("AGENT_TOGGLE_codex").unwrap();
    window.simulate_click(toggle.center(), gpui::Modifiers::default());
    window.run_until_parked();
    pane.read_with(&window, |pane, cx| {
        assert_eq!(pane.selected_runtime, None);
        assert!(pane
            .app_store
            .read(cx)
            .settings
            .disabled_agents
            .contains("codex"));
    })
    .unwrap();
}

#[test]
fn hides_runtime_defaults_when_the_runtime_is_not_found() {
    assert!(runtime_defaults_visible(&runtime(
        RuntimeRowState::Detected
    )));
    assert!(runtime_defaults_visible(&runtime(
        RuntimeRowState::Checking
    )));
    assert!(!runtime_defaults_visible(&runtime(
        RuntimeRowState::NotFound
    )));
    assert!(!runtime_defaults_visible(&runtime(
        RuntimeRowState::InvalidOverride
    )));
}

#[test]
fn default_eligibility_requires_enabled_sources() {
    let catalog = test_catalog();
    let mut settings = AppSettings::default();
    settings.disabled_agents.insert("codex".into());
    for state in [
        RuntimeRowState::Detected,
        RuntimeRowState::Override,
        RuntimeRowState::Checking,
        RuntimeRowState::ProbeTimedOut,
        RuntimeRowState::NotFound,
        RuntimeRowState::InvalidOverride,
    ] {
        let mut row = runtime(state);
        assert!(!runtime_default_eligible(
            &row,
            &catalog,
            &AppSettings::default()
        ));
        row.effective_source = Some(RuntimeCommandSource::Detected);
        assert!(runtime_default_eligible(
            &row,
            &catalog,
            &AppSettings::default()
        ));
        assert!(!runtime_default_eligible(&row, &catalog, &settings));
    }
}

#[test]
fn card_actions_pin_and_switch_persisted_default() {
    let mut codex = runtime(RuntimeRowState::Detected);
    codex.effective_source = Some(RuntimeCommandSource::Detected);
    let mut claude = codex.clone();
    claude.name = Runtime::ClaudeCode;
    claude.display_name = "Claude Code".into();
    let mut cx = gpui::TestAppContext::single();
    let (temp, pane) = test_pane(vec![codex, claude], false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENT_DEFAULT_codex").is_none());
    assert!(window.debug_bounds("AGENT_ENABLED_codex").is_none());
    assert!(window.debug_bounds("AGENT_BADGE_codex").is_none());
    assert!(window.debug_bounds("AGENT_BADGE_claude-code").is_none());
    open_test_page(pane, Runtime::Codex, &mut window);
    for (selector, expected) in [
        ("AGENT_SET_DEFAULT_codex", "codex"),
        ("AGENT_SET_DEFAULT_claude-code", "claude-code"),
    ] {
        let runtime = if expected == "codex" {
            Runtime::Codex
        } else {
            Runtime::ClaudeCode
        };
        pane.update(&mut window, |pane, _, cx| pane.open_runtime(runtime, cx))
            .unwrap();
        window.run_until_parked();
        let button = window.debug_bounds(selector).unwrap();
        window.simulate_click(button.center(), gpui::Modifiers::default());
        window.run_until_parked();
        pane.update(&mut window, |pane, _, cx| {
            assert_eq!(pane.app_store.read(cx).settings.default_runtime, expected);
        })
        .unwrap();
        assert_eq!(
            AppSettings::load(&temp.path().join("settings.json"))
                .unwrap()
                .default_runtime,
            expected
        );
        let (marker_selector, identity_selector) = if expected == "codex" {
            ("AGENT_DEFAULT_codex", "AGENT_IDENTITY_codex")
        } else {
            ("AGENT_DEFAULT_claude-code", "AGENT_IDENTITY_claude-code")
        };
        let marker = window.debug_bounds(marker_selector).unwrap();
        let identity = window.debug_bounds(identity_selector).unwrap();
        assert!(
            identity.left() <= marker.left()
                && identity.right() >= marker.right()
                && identity.top() <= marker.top()
                && identity.bottom() >= marker.bottom()
        );
    }
}

#[test]
fn checking_disables_default_action_and_preserves_explicit_marker() {
    for explicit in [false, true] {
        let mut row = runtime(RuntimeRowState::Checking);
        row.effective_source = Some(RuntimeCommandSource::Detected);
        let mut cx = gpui::TestAppContext::single();
        let (_temp, pane) = test_pane_with_settings(
            vec![row],
            true,
            AppSettings {
                default_runtime: if explicit { "codex" } else { "" }.into(),
                ..AppSettings::default()
            },
            &mut cx,
        );
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        open_test_page(pane, Runtime::Codex, &mut window);
        assert!(window.debug_bounds("AGENT_BADGE_codex").is_some());
        if explicit {
            assert!(window.debug_bounds("AGENT_DEFAULT_codex").is_some());
            assert!(window.debug_bounds("AGENT_SET_DEFAULT_codex").is_none());
        } else {
            let button = window.debug_bounds("AGENT_SET_DEFAULT_codex").unwrap();
            window.simulate_click(button.center(), gpui::Modifiers::default());
            window.run_until_parked();
        }
        pane.update(&mut window, |pane, _, cx| {
            assert_eq!(
                pane.app_store.read(cx).settings.default_runtime,
                if explicit { "codex" } else { "" }
            );
            pane.apply_status(status(runtime(RuntimeRowState::NotFound), false), cx);
            assert!(pane.app_store.read(cx).settings.default_runtime.is_empty());
        })
        .unwrap();
    }
}

#[test]
fn unavailable_or_disabled_agents_have_no_default_action() {
    for (state, source, disabled) in [
        (RuntimeRowState::NotFound, None, false),
        (
            RuntimeRowState::InvalidOverride,
            Some(RuntimeCommandSource::Detected),
            false,
        ),
        (RuntimeRowState::Checking, None, false),
        (
            RuntimeRowState::ProbeTimedOut,
            Some(RuntimeCommandSource::Catalog),
            false,
        ),
        (
            RuntimeRowState::Detected,
            Some(RuntimeCommandSource::Detected),
            true,
        ),
    ] {
        let mut row = runtime(state);
        row.effective_source = source;
        let mut settings = AppSettings::default();
        if disabled {
            settings.disabled_agents.insert("codex".into());
        }
        let mut cx = gpui::TestAppContext::single();
        let (_temp, pane) = test_pane_with_settings(
            vec![row],
            state == RuntimeRowState::Checking,
            settings,
            &mut cx,
        );
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        open_test_page(pane, Runtime::Codex, &mut window);
        assert!(
            window.debug_bounds("AGENT_SET_DEFAULT_codex").is_none(),
            "{state:?}"
        );
        assert!(
            window.debug_bounds("AGENT_DEFAULT_codex").is_none(),
            "{state:?}"
        );
    }
}

#[test]
fn installed_header_wraps_without_overlapping_actions() {
    let mut row = runtime(RuntimeRowState::Override);
    row.name = Runtime::Copilot;
    row.display_name = "GitHub Copilot CLI".into();
    row.effective_source = Some(RuntimeCommandSource::Override);
    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![row], false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    open_test_page(pane, Runtime::Copilot, &mut window);
    for rem in [16., 20.8] {
        for width in [320., 480., 760.] {
            pane.update(&mut window, |_, window, _| {
                window.set_rem_size(px(rem));
                window.refresh();
            })
            .unwrap();
            window.simulate_resize(gpui::size(px(width), px(1200.)));
            window.run_until_parked();
            let header = window.debug_bounds("AGENT_HEADER_copilot").unwrap();
            let identity = window.debug_bounds("AGENT_IDENTITY_copilot").unwrap();
            let actions = window.debug_bounds("AGENT_ACTIONS_copilot").unwrap();
            assert!(header.left() >= px(0.) && header.right() <= px(width));
            if width == 320. {
                assert!(identity.size.height > px(26. * rem / 16.));
                assert!(identity.bottom() <= actions.top());
            }
            for bounds in [identity, actions] {
                assert!(
                    header.left() <= bounds.left()
                        && header.right() >= bounds.right()
                        && header.top() <= bounds.top()
                        && header.bottom() >= bounds.bottom(),
                    "width {width}, rem {rem}: {header:?} {bounds:?}"
                );
            }
            assert!(
                identity.right() <= actions.left() || identity.bottom() <= actions.top(),
                "width {width}, rem {rem}: {identity:?} {actions:?}"
            );
            let button = window.debug_bounds("AGENT_SET_DEFAULT_copilot").unwrap();
            let toggle = window.debug_bounds("AGENT_TOGGLE_copilot").unwrap();
            assert!(
                identity.left() <= button.left()
                    && identity.right() >= button.right()
                    && identity.top() <= button.top()
                    && identity.bottom() >= button.bottom()
            );
            assert!(button.right() < toggle.left() || button.bottom() <= toggle.top());
        }
    }
}

#[test]
fn agent_preferences_persist_explicit_enable_disable_and_clear_default() {
    let mut settings = AppSettings {
        default_runtime: "codex".into(),
        ..AppSettings::default()
    };
    assert!(update_agent_enabled_preferences(
        &mut settings,
        Runtime::Codex,
        false
    ));
    assert!(settings.disabled_agents.contains(Runtime::Codex.key()));
    assert!(!settings.enabled_agents.contains(Runtime::Codex.key()));
    assert!(settings.default_runtime.is_empty());
    assert!(update_agent_enabled_preferences(
        &mut settings,
        Runtime::Codex,
        true
    ));
    assert!(!settings.disabled_agents.contains(Runtime::Codex.key()));
    assert!(settings.enabled_agents.contains(Runtime::Codex.key()));
    assert!(update_default_runtime(&mut settings, Some(Runtime::Codex)));
    assert_eq!(settings.default_runtime, "codex");
    assert!(!update_default_runtime(&mut settings, Some(Runtime::Codex)));
}

#[test]
fn unavailable_default_waits_for_discovery_then_clears() {
    let catalog = vec![RuntimeCatalogEntry {
        installed_version: None,
        available_version: None,
        min_version: None,
        below_minimum: false,
        name: Runtime::Codex,
        capabilities: runner_core::protocol::runtime::RuntimeCatalogEntry::for_runtime(
            Runtime::Codex,
        )
        .map(|entry| entry.capabilities)
        .unwrap_or_default(),
        display_name: "Codex".into(),
        command: "codex".into(),
        native_fork: true,
        description: String::new(),
        install_url: String::new(),
        default_enabled: true,
        available: false,
        default_model: None,
        default_effort: None,
        models: Vec::new(),
        efforts: Vec::new(),
        wsl_distro: None,
    }];
    let mut settings = AppSettings {
        default_runtime: "codex".into(),
        ..AppSettings::default()
    };
    assert!(!reconcile_default_runtime(
        &mut settings,
        &status(runtime(RuntimeRowState::Checking), true),
        &catalog,
    ));
    assert!(reconcile_default_runtime(
        &mut settings,
        &status(runtime(RuntimeRowState::NotFound), false),
        &catalog,
    ));
    assert!(settings.default_runtime.is_empty());
}

#[cfg(debug_assertions)]
#[test]
fn mounted_agents_placeholders_follow_locale_without_reloading_drafts() {
    use crate::i18n::{self, Language, Locale};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    i18n::testing::with_locale(Locale::English, || {
        for (state, path, english, chinese) in [
            (
                RuntimeRowState::Checking,
                None,
                "Auto — detecting…",
                "自动 — 正在检测…",
            ),
            (
                RuntimeRowState::Detected,
                Some("/tmp/{path}/codex"),
                "Auto — /tmp/{path}/codex",
                "自动 — /tmp/{path}/codex",
            ),
            (
                RuntimeRowState::NotFound,
                None,
                "Auto — codex not found on PATH",
                "自动 — PATH 中未找到 codex",
            ),
        ] {
            let mut cx = gpui::TestAppContext::single();
            let mut row = runtime(state);
            row.detected_path = path.map(str::to_owned);
            let (_temp, pane) = test_pane_with_settings(
                vec![row],
                false,
                AppSettings {
                    language: Language::English,
                    ..AppSettings::default()
                },
                &mut cx,
            );
            let (store, field) = pane
                .read_with(&cx, |pane, _| {
                    (
                        pane.app_store.clone(),
                        pane.overrides[&Runtime::Codex].clone(),
                    )
                })
                .unwrap();
            let peer = cx.add_window(|window, cx| {
                AgentsPane::new(WeakEntity::new_invalid(), store.clone(), window, cx)
            });
            field.update(&mut cx, |field, cx| {
                field.set_text("/tmp/draft {count} 中文", cx);
                field.select_all(cx);
            });
            let caret = field.read_with(&cx, |field, _| field.caret_offset());
            let mut visual = gpui::VisualTestContext::from_window(pane.into(), &cx);
            open_test_page(pane, Runtime::Codex, &mut visual);
            for (language, expected) in [
                (Language::SimplifiedChinese, chinese),
                (Language::English, english),
            ] {
                peer.update(&mut visual, |root, _, cx| {
                    root.app_store.update(cx, |store, cx| {
                        store.update_settings(
                            |settings| {
                                settings.language = language;
                                true
                            },
                            false,
                            cx,
                        )
                    })
                })
                .unwrap();
                visual.run_until_parked();
                field.read_with(&visual, |field, _| {
                    assert_eq!(field.placeholder(), expected);
                    assert_eq!(field.text(), "/tmp/draft {count} 中文");
                    assert_eq!(field.caret_offset(), caret);
                });
                pane.read_with(&visual, |pane, _| {
                    assert_eq!(
                        pane.overrides[&Runtime::Codex].entity_id(),
                        field.entity_id()
                    )
                })
                .unwrap();
            }
        }
    });
}

#[cfg(debug_assertions)]
#[test]
fn chinese_agent_defaults_translate_effort_and_keep_model_names_literal() {
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let mut row = runtime(RuntimeRowState::Detected);
        row.default_model = Some("xhigh".into());
        row.default_effort = Some("xhigh".into());
        assert_eq!(runtime_default_value(row.default_model.as_deref()), "xhigh");
        assert_eq!(
            runtime_default_effort_value(row.default_effort.as_deref()),
            "极高"
        );
        assert_eq!(runtime_default_effort_value(None), "运行时默认");
        let mut cx = gpui::TestAppContext::single();
        let (_temp, pane) = test_pane(vec![row], false, &mut cx);
        let mut visual = gpui::VisualTestContext::from_window(pane.into(), &cx);
        open_test_page(pane, Runtime::Codex, &mut visual);
        assert!(visual.debug_bounds("AGENT_PROPERTY_VALUE 极高").is_some());
        assert!(visual.debug_bounds("AGENT_PROPERTY_VALUE xhigh").is_some());
    });
}

#[test]
fn override_validation_preserves_backend_copy() {
    let error = OverrideValidationError {
        code: "not_executable".into(),
        message: "Codex executable is not executable: /tmp/codex".into(),
    };
    assert_eq!(
        override_validation_error_message(&error),
        "Codex executable is not executable: /tmp/codex"
    );
}
#[test]
fn launch_card_switches_follow_the_runtime_table() {
    for name in [
        Runtime::Codex,
        Runtime::ClaudeCode,
        Runtime::Pi,
        Runtime::Antigravity,
        Runtime::Copilot,
        Runtime::Cursor,
    ] {
        let mut cx = gpui::TestAppContext::single();
        let mut row = runtime(RuntimeRowState::Detected);
        row.name = name;
        let (_temp, pane) = test_pane(vec![row], false, &mut cx);
        pane.update(&mut cx, |pane, _, cx| {
            pane.selected_runtime = Some(name);
            pane.launch_previews.insert(
                (name, false),
                runner_core::protocol::runtime::RuntimeCommandPreview {
                    lines: vec![runner_core::protocol::runtime::RuntimeCommandLine {
                        command: "chat command".into(),
                        note: runner_core::protocol::runtime::RuntimeCommandNote::None,
                        option: None,
                    }],
                    custom_flags_warning: None,
                },
            );
            cx.notify();
        })
        .unwrap();
        cx.run_until_parked();
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        assert!(window
            .debug_bounds(Box::leak(format!("AGENT_LAUNCH_{name}").into_boxed_str()))
            .is_some());
        for option in [
            runner_core::protocol::runtime::RuntimeLaunchOption::Bypass,
            runner_core::protocol::runtime::RuntimeLaunchOption::RemotePluginCatalog,
            runner_core::protocol::runtime::RuntimeLaunchOption::TuiWorkspace,
            runner_core::protocol::runtime::RuntimeLaunchOption::StatusHooks,
        ] {
            let expected_in_launch = option
                != runner_core::protocol::runtime::RuntimeLaunchOption::StatusHooks
                && option.supported(name);
            assert_eq!(
                window
                    .debug_bounds(Box::leak(
                        format!("AGENT_LAUNCH_SWITCH_{name}_{option:?}").into_boxed_str()
                    ))
                    .is_some(),
                expected_in_launch,
                "{name:?} {option:?}"
            );
        }
        assert!(window
            .debug_bounds(Box::leak(
                format!("AGENT_LAUNCH_COMMAND_{name}").into_boxed_str()
            ))
            .is_some());
    }
}

#[test]
fn launch_copy_shows_feedback_and_ignores_unavailable_previews() {
    use gpui::Focusable as _;
    use runner_core::protocol::runtime::{
        RuntimeCommandLine, RuntimeCommandNote, RuntimeCommandPreview,
    };
    use std::time::Duration;

    let mut cx = gpui::TestAppContext::single();
    let mut codex = runtime(RuntimeRowState::Detected);
    codex.name = Runtime::Codex;
    let mut claude = runtime(RuntimeRowState::Detected);
    claude.name = Runtime::ClaudeCode;
    claude.display_name = "Claude Code".into();
    let (_temp, pane) = test_pane(vec![codex, claude], false, &mut cx);
    pane.update(&mut cx, |pane, _, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("initial".into()));
        pane.selected_runtime = Some(Runtime::Codex);
        cx.notify();
    })
    .unwrap();
    cx.run_until_parked();
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);

    let copy = window.debug_bounds("AGENT_LAUNCH_COPY").unwrap();
    window.simulate_click(copy.center(), gpui::Modifiers::default());
    window.run_until_parked();
    pane.read_with(&window, |pane, cx| {
        assert!(!pane.launch_copy.read(cx).is_copied());
        assert_eq!(pane.launch_copy.read(cx).value(), None);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("initial")
        );
    })
    .unwrap();

    pane.update(&mut window, |pane, _, cx| {
        pane.launch_previews.insert(
            (Runtime::Codex, false),
            RuntimeCommandPreview {
                lines: vec![
                    RuntimeCommandLine {
                        command: "codex -m <model>".into(),
                        note: RuntimeCommandNote::FromChat,
                        option: None,
                    },
                    RuntimeCommandLine {
                        command: "<first message>".into(),
                        note: RuntimeCommandNote::FirstTurn,
                        option: None,
                    },
                ],
                custom_flags_warning: None,
            },
        );
        pane.launch_previews.insert(
            (Runtime::Codex, true),
            RuntimeCommandPreview {
                lines: vec![RuntimeCommandLine {
                    command: "codex --ask-for-approval never --sandbox danger-full-access".into(),
                    note: RuntimeCommandNote::AlwaysInMissions,
                    option: None,
                }],
                custom_flags_warning: None,
            },
        );
        cx.notify();
    })
    .unwrap();
    window.run_until_parked();

    let copy = window.debug_bounds("AGENT_LAUNCH_COPY").unwrap();
    window.simulate_click(copy.center(), gpui::Modifiers::default());
    window.run_until_parked();
    pane.read_with(&window, |pane, cx| {
        assert!(pane.launch_copy.read(cx).is_copied());
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("codex -m <model>\n<first message>")
        );
    })
    .unwrap();

    window
        .executor()
        .advance_clock(Duration::from_millis(1_499));
    window.run_until_parked();
    pane.read_with(&window, |pane, cx| {
        assert!(pane.launch_copy.read(cx).is_copied());
    })
    .unwrap();
    window.executor().advance_clock(Duration::from_millis(1));
    window.run_until_parked();
    pane.read_with(&window, |pane, cx| {
        assert!(!pane.launch_copy.read(cx).is_copied());
    })
    .unwrap();

    window.simulate_click(copy.center(), gpui::Modifiers::default());
    window.run_until_parked();
    let mission_tab = window
        .debug_bounds("AGENT_LAUNCH_TAB_codex_mission")
        .unwrap();
    window.simulate_click(mission_tab.center(), gpui::Modifiers::default());
    window.run_until_parked();
    pane.read_with(&window, |pane, cx| {
        assert!(!pane.launch_copy.read(cx).is_copied());
        assert_eq!(
            pane.launch_copy.read(cx).value(),
            Some("codex --ask-for-approval never --sandbox danger-full-access")
        );
    })
    .unwrap();

    pane.update(&mut window, |pane, win, cx| {
        let focus = pane.launch_copy.read(cx).focus_handle(cx);
        focus.focus(win, cx);
    })
    .unwrap();
    window.run_until_parked();
    window.simulate_keystrokes("space");
    window.run_until_parked();
    pane.read_with(&window, |pane, cx| {
        assert!(pane.launch_copy.read(cx).is_copied());
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("codex --ask-for-approval never --sandbox danger-full-access")
        );
    })
    .unwrap();

    pane.update(&mut window, |pane, _, cx| {
        pane.selected_runtime = Some(Runtime::ClaudeCode);
        pane.sync_launch_copy(true, cx);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("marker".into()));
        cx.notify();
    })
    .unwrap();
    window.run_until_parked();
    let copy = window.debug_bounds("AGENT_LAUNCH_COPY").unwrap();
    window.simulate_click(copy.center(), gpui::Modifiers::default());
    window.run_until_parked();
    pane.read_with(&window, |pane, cx| {
        assert!(!pane.launch_copy.read(cx).is_copied());
        assert_eq!(pane.launch_copy.read(cx).value(), None);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("marker")
        );
    })
    .unwrap();
}

#[test]
fn antigravity_launch_card_renders_bypass_switch_and_preview_note() {
    use runner_core::protocol::runtime::{
        RuntimeCommandLine, RuntimeCommandNote, RuntimeCommandPreview, RuntimeLaunchOption,
    };

    assert_eq!(
        super::launch::preview_note(&RuntimeCommandNote::AntigravityBypass),
        "Bypass permissions"
    );
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        assert_eq!(
            super::launch::preview_note(&RuntimeCommandNote::AntigravityBypass),
            "跳过权限确认"
        );
    });

    let mut cx = gpui::TestAppContext::single();
    let mut agy = runtime(RuntimeRowState::Detected);
    agy.name = Runtime::Antigravity;
    agy.display_name = "Antigravity CLI".into();
    agy.launch_options.bypass = true;
    let (_temp, pane) = test_pane(vec![agy], false, &mut cx);
    pane.update(&mut cx, |pane, _, cx| {
        pane.selected_runtime = Some(Runtime::Antigravity);
        pane.launch_previews.insert(
            (Runtime::Antigravity, false),
            RuntimeCommandPreview {
                lines: vec![
                    RuntimeCommandLine {
                        command: "agy".into(),
                        note: RuntimeCommandNote::None,
                        option: None,
                    },
                    RuntimeCommandLine {
                        command: "  --dangerously-skip-permissions".into(),
                        note: RuntimeCommandNote::AntigravityBypass,
                        option: Some(RuntimeLaunchOption::Bypass),
                    },
                ],
                custom_flags_warning: None,
            },
        );
        pane.launch_previews.insert(
            (Runtime::Antigravity, true),
            RuntimeCommandPreview {
                lines: vec![
                    RuntimeCommandLine {
                        command: "agy".into(),
                        note: RuntimeCommandNote::None,
                        option: None,
                    },
                    RuntimeCommandLine {
                        command: "  --dangerously-skip-permissions".into(),
                        note: RuntimeCommandNote::AlwaysInMissions,
                        option: None,
                    },
                ],
                custom_flags_warning: None,
            },
        );
        cx.notify();
    })
    .unwrap();
    cx.run_until_parked();
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window
        .debug_bounds("AGENT_LAUNCH_SWITCH_antigravity_Bypass")
        .is_some());
    assert!(window
        .debug_bounds("AGENT_LAUNCH_SWITCH_antigravity_RemotePluginCatalog")
        .is_none());
    assert!(window
        .debug_bounds("AGENT_LAUNCH_SWITCH_antigravity_TuiWorkspace")
        .is_none());
    assert!(window
        .debug_bounds("AGENT_LAUNCH_SWITCH_antigravity_StatusHooks")
        .is_none());
    pane.read_with(&window, |pane, cx| {
        assert_eq!(
            pane.launch_copy.read(cx).value(),
            Some("agy\n  --dangerously-skip-permissions")
        );
    })
    .unwrap();
}

#[test]
fn custom_flags_renders_for_agents_with_and_without_switches_and_matches_copy() {
    use runner_core::protocol::runtime::{
        RuntimeCommandLine, RuntimeCommandNote, RuntimeCommandPreview,
    };

    for runtime_name in [Runtime::Codex, Runtime::Cursor, Runtime::Trae] {
        let mut cx = gpui::TestAppContext::single();
        let mut row = runtime(RuntimeRowState::Detected);
        row.name = runtime_name;
        let (_temp, pane) = test_pane(vec![row], false, &mut cx);
        pane.update(&mut cx, |pane, _, cx| {
            pane.selected_runtime = Some(runtime_name);
            pane.launch_previews.insert(
                (runtime_name, false),
                RuntimeCommandPreview {
                    lines: vec![
                        RuntimeCommandLine {
                            command: runtime_name.key().into(),
                            note: RuntimeCommandNote::None,
                            option: None,
                        },
                        RuntimeCommandLine {
                            command: "  --search".into(),
                            note: RuntimeCommandNote::CustomFlags,
                            option: None,
                        },
                    ],
                    custom_flags_warning: None,
                },
            );
            pane.sync_launch_copy(false, cx);
            cx.notify();
        })
        .unwrap();
        cx.run_until_parked();

        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        let row_bounds = window
            .debug_bounds(Box::leak(
                format!("AGENT_CUSTOM_FLAGS_ROW_{runtime_name}").into_boxed_str(),
            ))
            .expect("custom flags row should render");
        assert!(window
            .debug_bounds(Box::leak(
                format!("AGENT_CUSTOM_FLAGS_{runtime_name}").into_boxed_str(),
            ))
            .is_some());
        assert!(window
            .debug_bounds(Box::leak(
                format!("AGENT_CUSTOM_FLAGS_MESSAGE_{runtime_name}").into_boxed_str(),
            ))
            .is_none());
        if runtime_name == Runtime::Codex {
            assert!(
                window
                    .debug_bounds("AGENT_LAUNCH_SWITCH_codex_StatusHooks")
                    .is_none(),
                "Codex must not show a Status hooks switch once OSC 7501 owns its status"
            );
            let catalog_bounds = window
                .debug_bounds("AGENT_LAUNCH_SWITCH_codex_RemotePluginCatalog")
                .unwrap();
            let tui_workspace_bounds = window
                .debug_bounds("AGENT_LAUNCH_SWITCH_codex_TuiWorkspace")
                .unwrap();
            assert!(
                tui_workspace_bounds.top() >= catalog_bounds.bottom(),
                "TUI workspace switch should sit below Remote plugin catalog"
            );
            assert!(
                row_bounds.top() > tui_workspace_bounds.bottom(),
                "custom flags should sit below the switches"
            );
        }
        let preview_bounds = window
            .debug_bounds(Box::leak(
                format!("AGENT_LAUNCH_COMMAND_{runtime_name}").into_boxed_str(),
            ))
            .unwrap();
        assert!(
            row_bounds.bottom() <= preview_bounds.top() + px(1.),
            "custom flags should sit above Command preview"
        );
        pane.read_with(&window, |pane, cx| {
            assert_eq!(
                pane.launch_copy.read(cx).value(),
                Some(format!("{}\n  --search", runtime_name.key()).as_str())
            );
        })
        .unwrap();
    }

    for (locale, expected_note, expected_caption, expected_description) in [
        (
            crate::i18n::Locale::English,
            "Custom flags",
            "Missions always start in Bypass. A role's own arguments come after custom flags. Changes take effect when a session next starts.",
            "Added to every Claude Code launch, including role sessions, resumes and forks. Quote a value that contains spaces, as in a shell.",
        ),
        (
            crate::i18n::Locale::SimplifiedChinese,
            "自定义参数",
            "任务始终以 Bypass 模式启动。角色自身的参数位于自定义参数之后。更改在会话下次启动时生效。",
            "添加到每次启动 Claude Code 的命令中，包括角色会话、恢复和分叉。包含空格的参数值请像在 shell 中一样加引号。",
        ),
    ] {
        crate::i18n::testing::with_locale(locale, || {
            assert_eq!(
                super::launch::preview_note(&RuntimeCommandNote::CustomFlags).as_ref(),
                expected_note
            );
            assert_eq!(crate::i18n::text("ui.launch_caption"), expected_caption);
            let description = super::launch::custom_flags_description("Claude Code");
            assert!(!description.contains("{agent}"), "{description}");
            assert_eq!(description, expected_description);
        });
    }
}

#[test]
fn custom_flags_placeholders_are_accepted_for_every_agent() {
    let mut cx = gpui::TestAppContext::single();
    let temp = tempfile::tempdir().unwrap();
    let store = test_store(temp.path(), &mut cx);
    let client = store.read_with(&cx, |store, _| store.client.clone());
    for entry in runner_core::protocol::runtime_metadata::runtime_list() {
        let placeholder = custom_flags_placeholder(entry.name);
        let result = client
            .runtime_set_custom_flags(entry.name, placeholder)
            .unwrap();
        assert!(
            result.is_ok(),
            "placeholder for {} was refused: {result:?}",
            entry.name
        );
    }
}

#[test]
fn custom_flags_enter_blur_refusal_and_escape_flow() {
    use gpui::Focusable as _;
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let mut cx = gpui::TestAppContext::single();
        let (_temp, pane) = test_pane(vec![runtime(RuntimeRowState::Detected)], false, &mut cx);
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        window.update(|win, _| win.activate_window());
        open_test_page(pane, Runtime::Codex, &mut window);
        window.run_until_parked();

        // Save valid custom flags on Enter and verify preview + Copy update.
        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
                field.reset("--search", field_cx);
            });
        })
        .unwrap();
        window.simulate_keystrokes("enter");
        window.run_until_parked();
        pane.read_with(&window, |pane, cx| {
            assert_eq!(pane.saved_custom_flags(Runtime::Codex), "--search");
            assert_eq!(
                pane.custom_flags[&Runtime::Codex].read(cx).text(),
                "--search"
            );
            assert!(!pane.custom_flags_validation.contains_key(&Runtime::Codex));
            let preview = pane
                .launch_previews
                .get(&(Runtime::Codex, false))
                .expect("chat preview should refresh");
            assert!(preview.lines.iter().any(|line| {
                line.command == "  --search"
                    && line.note == runner_core::protocol::runtime::RuntimeCommandNote::CustomFlags
            }));
            assert!(pane
                .launch_copy
                .read(cx)
                .value()
                .is_some_and(|text| text.contains("  --search")));
        })
        .unwrap();

        // Refused input on blur keeps draft + red error, leaving saved flags & preview intact.
        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
                field.reset("--model gpt-5", field_cx);
            });
        })
        .unwrap();
        window.run_until_parked();
        pane.update(&mut window, |pane, win, cx| {
            pane.launch_copy.read(cx).focus_handle(cx).focus(win, cx);
        })
        .unwrap();
        window.run_until_parked();
        pane.read_with(&window, |pane, cx| {
            assert_eq!(pane.saved_custom_flags(Runtime::Codex), "--search");
            assert_eq!(
                pane.custom_flags[&Runtime::Codex].read(cx).text(),
                "--model gpt-5"
            );
            let validation = pane
                .custom_flags_validation
                .get(&Runtime::Codex)
                .expect("error validation should be set");
            assert!(validation.is_error());
            assert_eq!(
                validation.message().as_deref(),
                Some("Runner already sets --model.")
            );
            let preview = &pane.launch_previews[&(Runtime::Codex, false)];
            assert!(preview
                .lines
                .iter()
                .any(|line| line.command == "  --search"));
            assert!(!preview
                .lines
                .iter()
                .any(|line| line.command.contains("gpt-5")));
        })
        .unwrap();
        assert!(window
            .debug_bounds("AGENT_CUSTOM_FLAGS_MESSAGE_codex")
            .is_some());

        // Escape restores saved flags and clears the refused draft & error.
        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
            });
        })
        .unwrap();
        window.simulate_keystrokes("escape");
        window.run_until_parked();
        pane.read_with(&window, |pane, cx| {
            assert_eq!(
                pane.custom_flags[&Runtime::Codex].read(cx).text(),
                "--search"
            );
            assert!(!pane.custom_flags_validation.contains_key(&Runtime::Codex));
        })
        .unwrap();
    });
}

#[test]
fn custom_flags_reopen_discards_refused_draft_while_staying_keeps_it() {
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let mut cx = gpui::TestAppContext::single();
        let codex = runtime(RuntimeRowState::Detected);
        let mut claude = runtime(RuntimeRowState::Detected);
        claude.name = Runtime::ClaudeCode;
        claude.display_name = "Claude Code".into();
        let (_temp, pane) = test_pane(vec![codex, claude], false, &mut cx);
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        window.update(|win, _| win.activate_window());
        open_test_page(pane, Runtime::Codex, &mut window);
        window.run_until_parked();

        // Save `--search`.
        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
                field.reset("--search", field_cx);
            });
        })
        .unwrap();
        window.simulate_keystrokes("enter");
        window.run_until_parked();

        // Submit refused `--model gpt-x`; staying on the page + background refresh keeps draft & error.
        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
                field.reset("--model gpt-x", field_cx);
            });
        })
        .unwrap();
        window.simulate_keystrokes("enter");
        window.run_until_parked();
        pane.update(&mut window, |pane, _, cx| {
            pane.refresh(cx);
        })
        .unwrap();
        window.run_until_parked();
        pane.read_with(&window, |pane, cx| {
            assert_eq!(pane.saved_custom_flags(Runtime::Codex), "--search");
            assert_eq!(
                pane.custom_flags[&Runtime::Codex].read(cx).text(),
                "--model gpt-x"
            );
            assert!(pane
                .custom_flags_validation
                .get(&Runtime::Codex)
                .is_some_and(|v| v.is_error()));
        })
        .unwrap();

        // Navigating back to the agent list and reopening Codex restores saved `--search` with no error.
        pane.update(&mut window, |pane, _, cx| {
            pane.show_list(cx);
        })
        .unwrap();
        window.run_until_parked();
        open_test_page(pane, Runtime::Codex, &mut window);
        window.run_until_parked();
        pane.read_with(&window, |pane, cx| {
            assert_eq!(
                pane.custom_flags[&Runtime::Codex].read(cx).text(),
                "--search"
            );
            assert!(!pane.custom_flags_validation.contains_key(&Runtime::Codex));
        })
        .unwrap();

        // Refusing again and switching directly to another agent then back also restores saved flags.
        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
                field.reset("--model gpt-x", field_cx);
            });
        })
        .unwrap();
        window.simulate_keystrokes("enter");
        window.run_until_parked();
        pane.update(&mut window, |pane, _, cx| {
            pane.open_runtime(Runtime::ClaudeCode, cx);
        })
        .unwrap();
        window.run_until_parked();
        pane.update(&mut window, |pane, _, cx| {
            pane.open_runtime(Runtime::Codex, cx);
        })
        .unwrap();
        window.run_until_parked();
        pane.read_with(&window, |pane, cx| {
            assert_eq!(
                pane.custom_flags[&Runtime::Codex].read(cx).text(),
                "--search"
            );
            assert!(!pane.custom_flags_validation.contains_key(&Runtime::Codex));
        })
        .unwrap();
    });
}

#[test]
fn custom_flags_breadcrumb_click_saves_focused_valid_edit() {
    use gpui::Focusable as _;
    use runner_core::protocol::runtime::RuntimeCommandNote;

    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let mut cx = gpui::TestAppContext::single();
        let codex = runtime(RuntimeRowState::Detected);
        let (_temp, pane) = test_pane(vec![codex], false, &mut cx);
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        window.update(|win, _| win.activate_window());
        open_test_page(pane, Runtime::Codex, &mut window);
        window.run_until_parked();

        // Save initial `--search`.
        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
                field.reset("--search", field_cx);
            });
        })
        .unwrap();
        window.simulate_keystrokes("enter");
        window.run_until_parked();
        pane.update(&mut window, |pane, win, cx| {
            pane.launch_copy.read(cx).focus_handle(cx).focus(win, cx);
        })
        .unwrap();
        window.run_until_parked();

        // Focus and enter a valid dirty edit without pressing Enter or blurring first.
        let edited = r#"--add-dir "/tmp/extra dir""#;
        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
                field.reset(edited, field_cx);
            });
        })
        .unwrap();
        window.run_until_parked();
        pane.read_with(&window, |pane, _| {
            assert!(pane.custom_flags_focused.contains(&Runtime::Codex));
        })
        .unwrap();

        // Real click on the Agents breadcrumb leaves the page and commits the valid edit.
        let breadcrumb = window
            .debug_bounds("AGENTS_BREADCRUMB")
            .expect("breadcrumb should render");
        window.simulate_click(breadcrumb.center(), gpui::Modifiers::default());
        window.run_until_parked();
        pane.read_with(&window, |pane, _| {
            assert_eq!(pane.selected_runtime, None);
            assert_eq!(pane.saved_custom_flags(Runtime::Codex), edited);
        })
        .unwrap();

        // Reopen Codex and confirm both saved value and command preview reflect the committed edit.
        open_test_page(pane, Runtime::Codex, &mut window);
        window.run_until_parked();
        pane.read_with(&window, |pane, cx| {
            assert_eq!(pane.custom_flags[&Runtime::Codex].read(cx).text(), edited);
            assert!(!pane.custom_flags_validation.contains_key(&Runtime::Codex));
            let preview = pane
                .launch_previews
                .get(&(Runtime::Codex, false))
                .expect("chat preview should be loaded");
            assert!(preview.lines.iter().any(|line| {
                line.note == RuntimeCommandNote::CustomFlags
                    && line.command.contains("--add-dir")
                    && line.command.contains("/tmp/extra dir")
            }));
            assert!(pane
                .launch_copy
                .read(cx)
                .value()
                .is_some_and(|text| text.contains("--add-dir")));
        })
        .unwrap();

        // Unsubmitted invalid edit on breadcrumb click is refused and discarded on reopen.
        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
                field.reset("--model gpt-x", field_cx);
            });
        })
        .unwrap();
        window.run_until_parked();
        let breadcrumb = window
            .debug_bounds("AGENTS_BREADCRUMB")
            .expect("breadcrumb should render");
        window.simulate_click(breadcrumb.center(), gpui::Modifiers::default());
        window.run_until_parked();
        open_test_page(pane, Runtime::Codex, &mut window);
        window.run_until_parked();
        pane.read_with(&window, |pane, cx| {
            assert_eq!(pane.saved_custom_flags(Runtime::Codex), edited);
            assert_eq!(pane.custom_flags[&Runtime::Codex].read(cx).text(), edited);
            assert!(!pane.custom_flags_validation.contains_key(&Runtime::Codex));
        })
        .unwrap();
    });
}

#[cfg(unix)]
#[test]
fn custom_flags_warning_saves_keeps_normal_border_and_recomputes_on_reload() {
    use std::os::unix::fs::PermissionsExt as _;

    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let mut cx = gpui::TestAppContext::single();
        let (temp, pane) = test_pane(vec![runtime(RuntimeRowState::Detected)], false, &mut cx);
        let script = temp.path().join("fake-codex.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"codex-cli 0.50.0\"; exit 0; fi\necho \"Usage: codex [OPTIONS]\"\necho \"  --search  Enable search\"\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let client = pane
            .read_with(&cx, |pane, cx| pane.app_store.read(cx).client.clone())
            .unwrap();
        let status = client
            .runtime_set_override(Runtime::Codex, &script.to_string_lossy())
            .unwrap()
            .unwrap();
        pane.update(&mut cx, |pane, _, cx| {
            pane.apply_status(status, cx);
        })
        .unwrap();

        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        window.update(|win, _| win.activate_window());
        open_test_page(pane, Runtime::Codex, &mut window);
        window.run_until_parked();

        pane.update(&mut window, |pane, win, cx| {
            let field = pane.custom_flags[&Runtime::Codex].clone();
            field.update(cx, |field, field_cx| {
                field.focus_handle().focus(win, field_cx);
                field.reset("--bogus", field_cx);
            });
        })
        .unwrap();
        window.simulate_keystrokes("enter");
        window.run_until_parked();

        pane.read_with(&window, |pane, cx| {
            assert_eq!(pane.saved_custom_flags(Runtime::Codex), "--bogus");
            let validation = pane
                .custom_flags_validation
                .get(&Runtime::Codex)
                .expect("amber warning should show");
            assert!(validation.is_warning());
            assert!(!validation.is_error());
            assert_eq!(
                validation.message().as_deref(),
                Some("codex --help doesn't list --bogus.")
            );
            assert!(!pane.custom_flags[&Runtime::Codex]
                .read(cx)
                .validation()
                .is_error());
            assert!(pane.launch_previews[&(Runtime::Codex, false)]
                .lines
                .iter()
                .any(|line| line.command == "  --bogus"));
        })
        .unwrap();
        assert!(window
            .debug_bounds("AGENT_CUSTOM_FLAGS_MESSAGE_codex")
            .is_some());

        // Reloading after the agent's `--help` gains `--bogus` recomputes and clears the warning.
        std::fs::write(
            &script,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"codex-cli 0.51.0\"; exit 0; fi\necho \"Usage: codex [OPTIONS]\"\necho \"  --search  Enable search\"\necho \"  --bogus   Newly added flag\"\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let _ = client
            .runtime_set_override(Runtime::Codex, &script.to_string_lossy())
            .unwrap()
            .unwrap();
        pane.update(&mut window, |pane, _, cx| {
            pane.refresh(cx);
        })
        .unwrap();
        window.run_until_parked();

        pane.read_with(&window, |pane, _| {
            assert_eq!(pane.saved_custom_flags(Runtime::Codex), "--bogus");
            assert!(!pane.custom_flags_validation.contains_key(&Runtime::Codex));
        })
        .unwrap();
    });
}

#[test]
fn not_found_opencode_below_minimum_shows_detected_v1_in_presentation_and_not_installed_page() {
    let mut row = runtime(RuntimeRowState::NotFound);
    row.name = Runtime::OpenCode;
    row.display_name = "OpenCode v2".into();
    row.command = "opencode".into();
    row.detected_path = Some("/tmp/bin/opencode".into());
    row.installed_version = Some("1.19.5".into());
    row.min_version = Some("2.0.0".into());
    row.below_minimum = true;

    let presentation = runtime_presentation(&row, Some(DiscoveryOutcome::Ok), None, false);
    assert_eq!(
        presentation.caption.as_deref(),
        Some("OpenCode 1.19.5 was found at /tmp/bin/opencode. Runner only supports OpenCode v2 (2.0.0 or newer).")
    );
    assert_eq!(
        presentation.auto_path.resolve().as_ref(),
        "Auto — OpenCode 1.19.5 found at /tmp/bin/opencode; Runner only supports OpenCode v2 (2.0.0 or newer)"
    );

    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![row], false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENTS_NOT_INSTALLED_HEADER").is_some());
    assert!(window.debug_bounds("AGENT_CARD_opencode").is_some());
    open_test_page(pane, Runtime::OpenCode, &mut window);
    assert!(window
        .debug_bounds("AGENT_UNSUPPORTED_CAPTION_opencode")
        .is_some());
    pane.read_with(&window, |pane, cx| {
        let placeholder = pane.overrides[&Runtime::OpenCode]
            .read(cx)
            .placeholder()
            .to_string();
        assert!(placeholder.contains("OpenCode 1.19.5"), "{placeholder}");
        assert!(
            placeholder.contains("OpenCode v2 (2.0.0 or newer)"),
            "{placeholder}"
        );
    })
    .unwrap();
}

#[test]
fn settings_agents_renders_open_setup_and_not_installed_install_states() {
    use runner_core::protocol::{RuntimeTaskKind, RuntimeUpdateState, RuntimeUpdateTask};

    let mut codex_missing = runtime(RuntimeRowState::NotFound);
    codex_missing.can_install = true;
    codex_missing.install_command = Some("irm https://chatgpt.com/codex/install.ps1 | iex".into());
    let mut agy_missing = runtime(RuntimeRowState::NotFound);
    agy_missing.name = Runtime::Antigravity;
    agy_missing.display_name = "Antigravity CLI".into();
    agy_missing.command = "agy".into();
    agy_missing.install_command =
        Some("irm https://antigravity.google/cli/install.ps1 | iex".into());
    agy_missing.can_install = true;
    agy_missing.min_version = Some("1.5.28".into());
    let mut trae_missing = runtime(RuntimeRowState::NotFound);
    trae_missing.name = Runtime::Trae;
    trae_missing.display_name = "TRAE CLI 2.0".into();
    trae_missing.command = "traecli".into();
    trae_missing.min_version = Some("0.217.0".into());

    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(
        vec![
            codex_missing.clone(),
            agy_missing.clone(),
            trae_missing.clone(),
        ],
        false,
        &mut cx,
    );
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENTS_OPEN_SETUP").is_some());
    assert!(window.debug_bounds("AGENT_INSTALL_ROW_codex").is_some());
    assert!(window.debug_bounds("AGENT_ROW_INSTALL_codex").is_some());
    assert!(window
        .debug_bounds("AGENT_ROW_INSTALL_antigravity")
        .is_some());
    assert!(window.debug_bounds("AGENT_COPY_trae").is_some());
    assert!(window.debug_bounds("AGENT_GUIDE_trae").is_some());
    assert!(window.debug_bounds("AGENT_ROW_INSTALL_trae").is_none());
    let copy = window.debug_bounds("AGENT_COPY_codex").unwrap();
    window.simulate_click(copy.center(), Default::default());
    window.run_until_parked();
    assert_eq!(
        window.read_from_clipboard().and_then(|item| item.text()),
        codex_missing.install_command
    );
    assert!(window.debug_bounds("AGENT_PAGE_codex").is_none());
    open_test_page(pane, Runtime::Codex, &mut window);
    assert!(window.debug_bounds("AGENT_ROW_INSTALL_codex").is_some());
    assert!(window.debug_bounds("AGENT_COPY_codex").is_some());
    assert!(window.debug_bounds("AGENT_GUIDE_codex").is_some());

    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![codex_missing.clone()], false, &mut cx);
    pane.update(&mut cx, |pane, _, cx| {
        let mut snap = status(codex_missing.clone(), false);
        snap.runtimes[0].can_install = false;
        snap.runtimes[0].install_missing_tool = Some("PowerShell".into());
        pane.apply_status(snap, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENT_COPY_codex").is_some());
    assert!(window.debug_bounds("AGENT_GUIDE_codex").is_some());
    assert!(window.debug_bounds("AGENT_ROW_INSTALL_codex").is_none());

    let make_install = |state: RuntimeUpdateState| RuntimeUpdateTask {
        install_command: None,
        id: "install-codex-1".into(),
        runtime: Runtime::Codex,
        kind: RuntimeTaskKind::Install,
        state,
        from_version: None,
        to_version: None,
        installed_version: None,
        step: String::new(),
        message: None,
        exit_code: None,
        running_sessions: 0,
    };

    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![codex_missing.clone()], false, &mut cx);
    pane.update(&mut cx, |pane, _, cx| {
        pane.tasks = vec![make_install(RuntimeUpdateState::Running)];
        cx.notify();
    })
    .unwrap();
    cx.run_until_parked();
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENT_INSTALL_ROW_codex").is_some());
    assert!(window.debug_bounds("AGENT_TASK_CAPTION_codex").is_some());
    assert!(window.debug_bounds("AGENT_ROW_INSTALL_codex").is_none());
    assert!(window.debug_bounds("AGENT_INSTALL_ANSWER_codex").is_none());
    assert!(window.debug_bounds("AGENT_INSTALL_OUTPUT_codex").is_some());
    assert!(window.debug_bounds("AGENT_INSTALL_STOP_codex").is_some());
    open_test_page(pane, Runtime::Codex, &mut window);
    assert!(window.debug_bounds("AGENT_INSTALL_OUTPUT_codex").is_some());
    assert!(window.debug_bounds("AGENT_INSTALL_STOP_codex").is_some());
    assert!(window.debug_bounds("AGENT_TASK_RETRY_codex").is_none());

    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![codex_missing.clone()], false, &mut cx);
    pane.update(&mut cx, |pane, _, cx| {
        pane.tasks = vec![make_install(RuntimeUpdateState::MayNeedInput)];
        cx.notify();
    })
    .unwrap();
    cx.run_until_parked();
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENT_INSTALL_ROW_codex").is_some());
    assert!(window.debug_bounds("AGENT_TASK_CAPTION_codex").is_some());
    assert!(window.debug_bounds("AGENT_INSTALL_ANSWER_codex").is_some());
    assert!(window.debug_bounds("AGENT_INSTALL_OUTPUT_codex").is_none());
    assert!(window.debug_bounds("AGENT_INSTALL_STOP_codex").is_some());
    open_test_page(pane, Runtime::Codex, &mut window);
    assert!(window.debug_bounds("AGENT_INSTALL_ANSWER_codex").is_some());
    assert!(window.debug_bounds("AGENT_INSTALL_OUTPUT_codex").is_none());

    let mut cx = gpui::TestAppContext::single();
    let mut partial = codex_missing;
    partial.state = RuntimeRowState::Detected;
    let (_temp, pane) = test_pane(vec![partial], false, &mut cx);
    pane.update(&mut cx, |pane, _, cx| {
        pane.tasks = vec![make_install(RuntimeUpdateState::Failed)];
        cx.notify();
    })
    .unwrap();
    cx.run_until_parked();
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    assert!(window.debug_bounds("AGENT_INSTALL_ROW_codex").is_some());
    assert!(window.debug_bounds("AGENT_TASK_CAPTION_codex").is_some());
    assert!(window.debug_bounds("AGENTS_INSTALLED_EMPTY").is_some());
    assert!(window.debug_bounds("AGENT_TASK_RETRY_codex").is_some());
    assert!(window.debug_bounds("AGENT_COPY_codex").is_some());
    assert!(window.debug_bounds("AGENT_GUIDE_codex").is_some());

    // A failed Windows task must not expose its retry button in WSL.
    open_test_page(pane, Runtime::Codex, &mut window);
    pane.update(&mut window, |pane, _, cx| {
        let mut snap = pane.status.clone().unwrap();
        snap.wsl = Some(WslStatusSnapshot {
            available: true,
            distro: Some("Ubuntu".into()),
            state: WslDistroState::Running,
            ..Default::default()
        });
        let row = &mut snap.runtimes[0];
        row.execution_preference = ExecutionPreference::Wsl2;
        row.wsl = Some(runner_core::protocol::runtime::WslRuntimeProbe {
            runtime: Runtime::Codex,
            probed: true,
            detected_path: None,
            installed_version: None,
            min_version: None,
            below_minimum: false,
            default_model: None,
            default_effort: None,
            error: None,
        });
        pane.apply_status(snap, cx);
    })
    .unwrap();
    window.run_until_parked();
    assert!(window.debug_bounds("AGENT_WSL_INSTALL_codex").is_some());
    assert!(window.debug_bounds("AGENT_WSL_GUIDE_codex").is_some());
    assert!(window.debug_bounds("AGENT_WSL_REFRESH_codex").is_some());
    assert!(window.debug_bounds("AGENT_TASK_RETRY_codex").is_none());
    assert!(window.debug_bounds("AGENT_COPY_codex").is_none());
    pane.update(&mut window, |pane, _, cx| {
        let mut snap = pane.status.clone().unwrap();
        snap.runtimes[0].wsl.as_mut().unwrap().probed = false;
        pane.apply_status(snap, cx);
    })
    .unwrap();
    window.run_until_parked();
    assert!(window.debug_bounds("AGENT_WSL_INSTALL_codex").is_none());
}

#[test]
fn osc7501_runtimes_hide_status_hooks_switch_while_copilot_moves_it_to_hooks() {
    for runtime_name in Runtime::SETUP_ORDER {
        let mut cx = gpui::TestAppContext::single();
        let mut row = runtime(RuntimeRowState::Detected);
        row.name = runtime_name;
        row.display_name = runtime_name.display_name().into();
        let (_temp, pane) = test_pane(vec![row], false, &mut cx);
        pane.update(&mut cx, |pane, _, cx| {
            pane.selected_runtime = Some(runtime_name);
            cx.notify();
        })
        .unwrap();
        cx.run_until_parked();
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        assert!(
            window
                .debug_bounds(Box::leak(
                    format!("AGENT_LAUNCH_SWITCH_{runtime_name}_StatusHooks").into_boxed_str()
                ))
                .is_none(),
            "{runtime_name:?} must never render StatusHooks in Launch"
        );
        assert_eq!(
            window
                .debug_bounds(Box::leak(
                    format!("AGENT_HOOKS_SWITCH_{runtime_name}_StatusHooks").into_boxed_str()
                ))
                .is_some(),
            runtime_name == Runtime::Copilot,
            "{runtime_name:?} StatusHooks switch visibility in Hooks mismatch"
        );
    }
}

#[test]
fn codex_tui_workspace_switch_toggles_preview_and_copy_in_both_locales() {
    use runner_core::protocol::runtime::{RuntimeCommandNote, RuntimeLaunchOption};

    for (locale, expected_title, expected_note) in [
        (
            crate::i18n::Locale::English,
            "TUI workspace",
            "TUI workspace off",
        ),
        (
            crate::i18n::Locale::SimplifiedChinese,
            "TUI 工作区",
            "TUI 工作区已关闭",
        ),
    ] {
        crate::i18n::testing::with_locale(locale, || {
            assert_eq!(crate::i18n::text("ui.launch_tui_workspace"), expected_title);
            assert_eq!(
                super::launch::preview_note(&RuntimeCommandNote::TuiWorkspaceOff).as_ref(),
                expected_note
            );
            let description = crate::i18n::text("ui.launch_tui_workspace_description");
            assert!(!description.is_empty());
            assert!(
                !description.contains('⌘'),
                "description must stay platform-neutral: {description}"
            );
        });
    }

    let mut cx = gpui::TestAppContext::single();
    let (_temp, pane) = test_pane(vec![runtime(RuntimeRowState::Detected)], false, &mut cx);
    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    open_test_page(pane, Runtime::Codex, &mut window);
    window.run_until_parked();

    let switch_row = window
        .debug_bounds("AGENT_LAUNCH_SWITCH_codex_TuiWorkspace")
        .expect("Codex Launch card should render TUI workspace switch");
    pane.read_with(&window, |pane, _| {
        for mission in [false, true] {
            let preview = pane
                .launch_previews
                .get(&(Runtime::Codex, mission))
                .expect("Codex preview should load");
            let line = preview
                .lines
                .iter()
                .find(|line| line.command.contains("-c features.tui_workspace=false"))
                .expect("default Codex preview should show -c features.tui_workspace=false");
            assert_eq!(line.note, RuntimeCommandNote::TuiWorkspaceOff);
            assert_eq!(line.option, Some(RuntimeLaunchOption::TuiWorkspace));
        }
    })
    .unwrap();

    // Toggle TUI workspace On -> flag disappears from both Chat and Mission previews.
    let toggle_center = gpui::point(switch_row.right() - px(36.), switch_row.center().y);
    window.simulate_click(toggle_center, gpui::Modifiers::default());
    window.run_until_parked();
    pane.read_with(&window, |pane, _| {
        let codex = pane
            .status
            .as_ref()
            .unwrap()
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Codex)
            .unwrap();
        assert!(codex.launch_options.tui_workspace);
        for mission in [false, true] {
            let preview = &pane.launch_previews[&(Runtime::Codex, mission)];
            assert!(
                preview
                    .lines
                    .iter()
                    .all(|line| !line.command.contains("features.tui_workspace=false")),
                "TUI workspace On should remove flag (mission={mission}): {:?}",
                preview.lines
            );
        }
    })
    .unwrap();

    // Toggle back Off -> flag and note return to both previews.
    let switch_row = window
        .debug_bounds("AGENT_LAUNCH_SWITCH_codex_TuiWorkspace")
        .expect("TUI workspace switch should remain rendered after toggling on");
    let toggle_center = gpui::point(switch_row.right() - px(36.), switch_row.center().y);
    window.simulate_click(toggle_center, gpui::Modifiers::default());
    window.run_until_parked();
    pane.read_with(&window, |pane, _| {
        let codex = pane
            .status
            .as_ref()
            .unwrap()
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Codex)
            .unwrap();
        assert!(!codex.launch_options.tui_workspace);
        for mission in [false, true] {
            let preview = &pane.launch_previews[&(Runtime::Codex, mission)];
            assert!(preview.lines.iter().any(|line| {
                line.command.contains("-c features.tui_workspace=false")
                    && line.note == RuntimeCommandNote::TuiWorkspaceOff
                    && line.option == Some(RuntimeLaunchOption::TuiWorkspace)
            }));
        }
    })
    .unwrap();
}

#[test]
fn hooks_section_renders_for_every_agent_in_order_installed_and_not_installed() {
    use super::hooks::{
        hooks_spec, hooks_spec_for_platform, HooksCaption, HooksContent, StatusSource,
    };

    assert!(hooks_spec(Runtime::Shell).is_none());

    // Grok installs Unix-only hooks; verify both platform branches explicitly on every OS.
    let grok_unix = hooks_spec_for_platform(Runtime::Grok, false).unwrap();
    assert_eq!(grok_unix.count, 2);
    assert_eq!(grok_unix.status_source, StatusSource::Osc7501);
    match grok_unix.content {
        HooksContent::Injected {
            mechanism_code,
            rows,
            caption,
            ..
        } => {
            assert_eq!(mechanism_code, "hooks/runner-status.json · runnerd IPC");
            assert_eq!(rows.len(), 2);
            assert_eq!(caption, HooksCaption::GrokConfig);
        }
        other => panic!("Grok on Unix should have injected hooks: {other:?}"),
    }
    let grok_win = hooks_spec_for_platform(Runtime::Grok, true).unwrap();
    assert_eq!(grok_win.count, 0);
    assert_eq!(grok_win.status_source, StatusSource::Osc7501);
    assert!(matches!(grok_win.content, HooksContent::Zero(_)));

    let grok_expected = if cfg!(windows) {
        (0, None)
    } else {
        (2, Some(2))
    };
    let expected = [
        (Runtime::Codex, 2, StatusSource::Osc7501, Some(2)),
        (Runtime::ClaudeCode, 2, StatusSource::Osc7501, Some(2)),
        (
            Runtime::Grok,
            grok_expected.0,
            StatusSource::Osc7501,
            grok_expected.1,
        ),
        (Runtime::Pi, 5, StatusSource::Osc7501, Some(5)),
        (Runtime::OpenCode, 1, StatusSource::Osc7501, Some(1)),
        (Runtime::Copilot, 13, StatusSource::HooksPlugin, Some(2)),
        (Runtime::Antigravity, 0, StatusSource::Osc7501, None),
        (Runtime::Trae, 0, StatusSource::Osc7501, None),
        (Runtime::Cursor, 0, StatusSource::TerminalActivity, None),
        (Runtime::Omp, 0, StatusSource::Osc7501, None),
    ];
    assert_eq!(expected.len(), Runtime::SETUP_ORDER.len());

    for (runtime_name, count, source, expected_rows) in expected {
        let spec = hooks_spec(runtime_name).expect("every agent runtime must declare Hooks");
        assert_eq!(spec.count, count, "{runtime_name:?}");
        assert_eq!(spec.status_source, source, "{runtime_name:?}");
        match (spec.content, expected_rows) {
            (HooksContent::Injected { rows, .. }, Some(row_count)) => {
                assert_eq!(rows.len(), row_count, "{runtime_name:?}");
            }
            (HooksContent::Zero(_), None) => {}
            other => panic!("unexpected HooksContent for {runtime_name:?}: {other:?}"),
        }

        for state in [RuntimeRowState::Detected, RuntimeRowState::NotFound] {
            let mut cx = gpui::TestAppContext::single();
            let mut row = runtime(state);
            row.name = runtime_name;
            row.display_name = runtime_name.display_name().into();
            row.command = runtime_name.command().unwrap().into();
            let (_temp, pane) = test_pane(vec![row], false, &mut cx);
            pane.update(&mut cx, |pane, _, cx| {
                pane.selected_runtime = Some(runtime_name);
                cx.notify();
            })
            .unwrap();
            cx.run_until_parked();
            let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);

            let launch = window
                .debug_bounds(Box::leak(
                    format!("AGENT_LAUNCH_{runtime_name}").into_boxed_str(),
                ))
                .expect("Launch section should render");
            let hooks = window
                .debug_bounds(Box::leak(
                    format!("AGENT_HOOKS_{runtime_name}").into_boxed_str(),
                ))
                .expect("Hooks section should render");
            assert!(
                hooks.top() >= launch.bottom(),
                "{runtime_name:?} ({state:?}): Hooks {hooks:?} should sit below Launch {launch:?}"
            );
            assert!(window
                .debug_bounds(Box::leak(
                    format!("AGENT_HOOKS_STATUS_{runtime_name}").into_boxed_str()
                ))
                .is_some());

            if runtime_name == Runtime::ClaudeCode && state == RuntimeRowState::Detected {
                let accounts = window
                    .debug_bounds("CLAUDE_ACCOUNTS")
                    .expect("installed Claude Code should render Accounts");
                assert!(
                    hooks.bottom() <= accounts.top(),
                    "Claude Code Hooks {hooks:?} should sit above Accounts {accounts:?}"
                );
            }

            if let Some(row_count) = expected_rows {
                assert!(window
                    .debug_bounds(Box::leak(
                        format!("AGENT_HOOKS_MECHANISM_{runtime_name}").into_boxed_str()
                    ))
                    .is_some());
                assert!(window
                    .debug_bounds(Box::leak(
                        format!("AGENT_HOOKS_CAPTION_{runtime_name}").into_boxed_str()
                    ))
                    .is_some());
                assert!(window
                    .debug_bounds(Box::leak(
                        format!("AGENT_HOOKS_EMPTY_{runtime_name}").into_boxed_str()
                    ))
                    .is_none());
                for index in 0..row_count {
                    let item = window
                        .debug_bounds(Box::leak(
                            format!("AGENT_HOOKS_ROW_{runtime_name}_{index}").into_boxed_str(),
                        ))
                        .unwrap_or_else(|| panic!("missing hook row {index} for {runtime_name:?}"));
                    assert!(
                        item.top() >= hooks.top() && item.bottom() <= hooks.bottom(),
                        "{runtime_name:?} row {index}: {item:?} outside {hooks:?}"
                    );
                }
            } else {
                assert!(window
                    .debug_bounds(Box::leak(
                        format!("AGENT_HOOKS_EMPTY_{runtime_name}").into_boxed_str()
                    ))
                    .is_some());
                assert!(window
                    .debug_bounds(Box::leak(
                        format!("AGENT_HOOKS_MECHANISM_{runtime_name}").into_boxed_str()
                    ))
                    .is_none());
                assert!(window
                    .debug_bounds(Box::leak(
                        format!("AGENT_HOOKS_CAPTION_{runtime_name}").into_boxed_str()
                    ))
                    .is_none());
            }

            // Switching off General hides Hooks.
            if supports_tab(runtime_name, AgentTab::Skills) {
                let mut cx = gpui::TestAppContext::single();
                let mut row = runtime(state);
                row.name = runtime_name;
                row.display_name = runtime_name.display_name().into();
                row.command = runtime_name.command().unwrap().into();
                let (_temp, pane) = test_pane(vec![row], false, &mut cx);
                pane.update(&mut cx, |pane, _, cx| {
                    pane.selected_runtime = Some(runtime_name);
                    pane.tab = AgentTab::Skills;
                    cx.notify();
                })
                .unwrap();
                cx.run_until_parked();
                let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
                assert!(window
                    .debug_bounds(Box::leak(
                        format!("AGENT_HOOKS_{runtime_name}").into_boxed_str()
                    ))
                    .is_none());
            }
        }
    }
}

#[test]
fn copilot_hooks_status_switch_persists_and_refreshes_launch_command_preview() {
    use runner_core::protocol::runtime::{RuntimeCommandNote, RuntimeLaunchOption};

    let mut cx = gpui::TestAppContext::single();
    let mut copilot = runtime(RuntimeRowState::Detected);
    copilot.name = Runtime::Copilot;
    copilot.display_name = Runtime::Copilot.display_name().into();
    copilot.command = Runtime::Copilot.command().unwrap().into();
    let (temp, pane) = test_pane(vec![copilot], false, &mut cx);

    // Seed both Copilot plugin directories in the temp app data dir so
    // `runtime_command_preview` emits the real `--plugin-dir` lines.
    std::fs::create_dir_all(temp.path().join("copilot-hooks/hooks")).unwrap();
    std::fs::write(temp.path().join("copilot-hooks/plugin.json"), "{}").unwrap();
    std::fs::write(temp.path().join("copilot-hooks/hooks/hooks.json"), "{}").unwrap();
    std::fs::create_dir_all(temp.path().join("copilot-identity-hooks/hooks")).unwrap();
    std::fs::write(
        temp.path().join("copilot-identity-hooks/hooks/hooks.json"),
        "{}",
    )
    .unwrap();

    let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
    open_test_page(pane, Runtime::Copilot, &mut window);
    window.run_until_parked();

    assert!(window
        .debug_bounds("AGENT_LAUNCH_SWITCH_copilot_StatusHooks")
        .is_none());
    let hooks = window.debug_bounds("AGENT_HOOKS_copilot").unwrap();
    let mech = window
        .debug_bounds("AGENT_HOOKS_MECHANISM_copilot")
        .unwrap();
    let switch_row = window
        .debug_bounds("AGENT_HOOKS_SWITCH_copilot_StatusHooks")
        .expect("Copilot Hooks card should render Status hooks in chats switch");
    let first_row = window.debug_bounds("AGENT_HOOKS_ROW_copilot_0").unwrap();
    assert!(switch_row.top() >= mech.bottom() && switch_row.bottom() <= first_row.top() + px(1.));
    assert!(switch_row.top() >= hooks.top() && switch_row.bottom() <= hooks.bottom());

    // Default On: Chat preview uses status plugin (`StatusHooks`); Mission uses `AlwaysInMissions`.
    pane.read_with(&window, |pane, _| {
        let chat = pane
            .launch_previews
            .get(&(Runtime::Copilot, false))
            .expect("Copilot chat preview should load");
        assert!(
            chat.lines.iter().any(|line| {
                line.command.contains("--plugin-dir")
                    && line.command.contains("copilot-hooks")
                    && line.note == RuntimeCommandNote::StatusHooks
                    && line.option == Some(RuntimeLaunchOption::StatusHooks)
            }),
            "default Copilot chat preview should use status hooks plugin: {:?}",
            chat.lines
        );
        let mission = pane
            .launch_previews
            .get(&(Runtime::Copilot, true))
            .expect("Copilot mission preview should load");
        assert!(
            mission.lines.iter().any(|line| {
                line.command.contains("--plugin-dir")
                    && line.command.contains("copilot-hooks")
                    && line.note == RuntimeCommandNote::AlwaysInMissions
            }),
            "Copilot mission preview should always use full plugin: {:?}",
            mission.lines
        );
    })
    .unwrap();

    // Toggle Off -> persists and switches Chat preview to identity plugin while Mission stays full.
    let toggle_center = gpui::point(switch_row.right() - px(36.), switch_row.center().y);
    window.simulate_click(toggle_center, gpui::Modifiers::default());
    window.run_until_parked();

    pane.read_with(&window, |pane, _| {
        let row = pane
            .status
            .as_ref()
            .unwrap()
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Copilot)
            .unwrap();
        assert!(!row.launch_options.status_hooks);
        let chat = &pane.launch_previews[&(Runtime::Copilot, false)];
        assert!(
            chat.lines.iter().any(|line| {
                line.command.contains("--plugin-dir")
                    && line.command.contains("copilot-identity-hooks")
                    && line.note == RuntimeCommandNote::Identity
            }),
            "Copilot chat preview should switch to identity plugin when off: {:?}",
            chat.lines
        );
        let mission = &pane.launch_previews[&(Runtime::Copilot, true)];
        assert!(mission.lines.iter().any(|line| {
            line.command.contains("--plugin-dir")
                && line.command.contains("copilot-hooks")
                && line.note == RuntimeCommandNote::AlwaysInMissions
        }));
    })
    .unwrap();

    // Leaving and reopening via refresh keeps the persisted Off state.
    pane.update(&mut window, |pane, _, cx| {
        pane.show_list(cx);
        pane.refresh(cx);
    })
    .unwrap();
    window.run_until_parked();
    open_test_page(pane, Runtime::Copilot, &mut window);
    window.run_until_parked();
    pane.read_with(&window, |pane, _| {
        let row = pane
            .status
            .as_ref()
            .unwrap()
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Copilot)
            .unwrap();
        assert!(!row.launch_options.status_hooks);
    })
    .unwrap();

    // Toggle back On -> Chat preview returns to status hooks plugin.
    let switch_row = window
        .debug_bounds("AGENT_HOOKS_SWITCH_copilot_StatusHooks")
        .unwrap();
    let toggle_center = gpui::point(switch_row.right() - px(36.), switch_row.center().y);
    window.simulate_click(toggle_center, gpui::Modifiers::default());
    window.run_until_parked();

    pane.read_with(&window, |pane, _| {
        let row = pane
            .status
            .as_ref()
            .unwrap()
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Copilot)
            .unwrap();
        assert!(row.launch_options.status_hooks);
        let chat = &pane.launch_previews[&(Runtime::Copilot, false)];
        assert!(chat.lines.iter().any(|line| {
            line.command.contains("--plugin-dir")
                && line.command.contains("copilot-hooks")
                && line.note == RuntimeCommandNote::StatusHooks
                && line.option == Some(RuntimeLaunchOption::StatusHooks)
        }));
    })
    .unwrap();
}

#[test]
fn hooks_i18n_keys_and_captions_resolve_cleanly_in_english_and_chinese() {
    use super::hooks::{
        format_hooks_caption, hooks_spec, hooks_spec_for_platform, HookEventName, HooksCaption,
        HooksContent,
    };
    use crate::i18n::{self, Locale};

    let assert_resolved = |value: &str, context: &str| {
        assert!(!value.is_empty(), "{context}");
        assert!(
            !value.starts_with("ui."),
            "missing key: {context} -> {value}"
        );
        assert!(
            !value.starts_with("format."),
            "missing key: {context} -> {value}"
        );
        assert!(
            !value.contains("{agent}") && !value.contains("{shortcut}"),
            "unreplaced placeholder: {context} -> {value}"
        );
    };

    let copilot_optional_events = [
        "SessionEnd",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "PermissionRequest",
        "Notification",
        "Stop",
        "ErrorOccurred",
        "PreCompact",
        "SubagentStart",
        "SubagentStop",
    ];

    for locale in [Locale::English, Locale::SimplifiedChinese] {
        i18n::testing::with_locale(locale, || {
            assert_resolved(i18n::text("ui.hooks"), "ui.hooks");
            assert_resolved(
                i18n::text("ui.hooks_copilot_status_toggle"),
                "ui.hooks_copilot_status_toggle",
            );
            assert_resolved(
                i18n::text("ui.hooks_copilot_status_toggle_description"),
                "ui.hooks_copilot_status_toggle_description",
            );

            // Copilot lists all 12 optional subscribed events in both locales.
            let copilot_group = i18n::text("ui.hooks_copilot_status_group");
            for event in copilot_optional_events {
                assert!(
                    copilot_group.contains(event),
                    "{locale:?} Copilot group missing {event}: {copilot_group}"
                );
            }

            // Antigravity explicitly distinguishes its separate `--settings` chat-title callback.
            let agy_body = i18n::text("ui.hooks_antigravity_none_body");
            assert!(
                agy_body.contains("--settings") && agy_body.contains("runner hook title"),
                "{locale:?} Antigravity body should explain title callback: {agy_body}"
            );

            // Grok Unix caption documents the persistent file and RUNNER_HOOK_EXECUTABLE caveat.
            for shortcut in [Some("⌘T"), None] {
                let grok_caption = format_hooks_caption(HooksCaption::GrokConfig, "Grok", shortcut);
                assert!(
                    grok_caption.contains("hooks/runner-status.json")
                        && grok_caption.contains("RUNNER_HOOK_EXECUTABLE"),
                    "{locale:?} Grok caption should explain config persistence/reporting: {grok_caption}"
                );
            }

            for windows in [false, true] {
                for runtime_name in Runtime::SETUP_ORDER {
                    let spec = hooks_spec_for_platform(runtime_name, windows).unwrap();
                    assert_resolved(
                        i18n::text(spec.status_source.label_key()),
                        &format!("{locale:?} {runtime_name} windows={windows} status_source"),
                    );
                    match spec.content {
                        HooksContent::Injected {
                            mechanism_label_key,
                            mechanism_code,
                            rows,
                            caption,
                            ..
                        } => {
                            assert_resolved(
                                i18n::text(mechanism_label_key),
                                &format!("{locale:?} {runtime_name} windows={windows} mechanism"),
                            );
                            assert!(!mechanism_code.is_empty());
                            for row in rows {
                                let event = row.event.resolve();
                                assert_resolved(event, &format!("{locale:?} {runtime_name} event"));
                                if let HookEventName::Literal(raw) = row.event {
                                    assert_eq!(event, raw, "raw event must stay untranslated");
                                }
                                assert_resolved(
                                    i18n::text(row.scope.label_key()),
                                    &format!("{locale:?} {runtime_name} scope"),
                                );
                                assert_resolved(
                                    i18n::text(row.description_key),
                                    &format!("{locale:?} {runtime_name} description"),
                                );
                            }
                            for shortcut in [Some("⌘T"), Some("Ctrl+Shift+T"), None] {
                                let text = format_hooks_caption(
                                    caption,
                                    runtime_name.display_name(),
                                    shortcut,
                                );
                                assert_resolved(
                                    &text,
                                    &format!("{locale:?} {runtime_name} caption {shortcut:?}"),
                                );
                                assert!(text.contains(runtime_name.display_name()), "{text}");
                                if let Some(binding) = shortcut {
                                    assert!(text.contains(binding), "{text}");
                                } else {
                                    assert!(
                                        !text.contains("()") && !text.contains("（）"),
                                        "unbound caption should not leave empty parens: {text}"
                                    );
                                }
                            }
                        }
                        HooksContent::Zero(zero) => {
                            assert_resolved(
                                i18n::text(zero.title_key),
                                &format!("{locale:?} {runtime_name} windows={windows} zero title"),
                            );
                            assert_resolved(
                                i18n::text(zero.body_key),
                                &format!("{locale:?} {runtime_name} windows={windows} zero body"),
                            );
                        }
                    }
                }
            }
        });
    }

    // Confirm raw event names stay verbatim in Chinese while descriptive titles localize.
    i18n::testing::with_locale(Locale::SimplifiedChinese, || {
        assert_eq!(i18n::text("ui.hooks"), "钩子");
        assert_eq!(
            i18n::text("ui.hooks_opencode_root_poll_title"),
            "根会话 ID 轮询"
        );
        assert_eq!(
            i18n::text("ui.hooks_copilot_status_group_title"),
            "状态钩子（12 个事件）"
        );
        if let HooksContent::Injected { rows, .. } = hooks_spec(Runtime::Pi).unwrap().content {
            let names: Vec<_> = rows.iter().map(|row| row.event.resolve()).collect();
            assert_eq!(
                names,
                [
                    "session_start",
                    "input",
                    "editor_draft",
                    "ui_prompt_start / end",
                    "session_shutdown",
                ]
            );
        } else {
            panic!("pi should have injected hooks");
        }
    });
}

#[test]
fn hooks_section_paints_theme_safe_tokens_in_dark_and_light_modes() {
    use super::hooks::{accent_pill_colors, accent_text_on, composite_over};
    use crate::theme::contrast_ratio;
    use crate::theme_snapshot::{assert_border, assert_fill_color, assert_text, ThemeGuard};

    let _guard = ThemeGuard::new();

    // Every shipped light and dark theme must achieve WCAG AA (>= 4.5:1) normal-text
    // contrast for both the accent scope pill and the OSC 7501 status heading while
    // keeping each theme's accent hue.
    for variant in theme::ThemeVariant::ALL {
        theme::set_active_variant(variant);
        let accent = theme::accent();
        let (pill_fill, _pill_border, pill_text) = accent_pill_colors();
        let pill_surface = composite_over(pill_fill.to_rgb(), theme::panel().to_rgb());
        let pill_contrast = contrast_ratio(pill_text.to_rgb(), pill_surface);
        assert!(
            pill_contrast >= 4.5,
            "{variant:?}: accent pill contrast {pill_contrast:.2} < 4.5"
        );
        assert!(
            (pill_text.h - accent.h).abs() < 1e-4,
            "{variant:?}: accent pill shifted hue"
        );

        let status_text = accent_text_on(theme::bg().to_rgb());
        let status_contrast = contrast_ratio(status_text.to_rgb(), theme::bg().to_rgb());
        assert!(
            status_contrast >= 4.5,
            "{variant:?}: OSC 7501 status contrast {status_contrast:.2} < 4.5"
        );
        assert!(
            (status_text.h - accent.h).abs() < 1e-4,
            "{variant:?}: OSC 7501 status shifted hue"
        );

        if variant == theme::ThemeVariant::Carbon {
            assert_eq!(pill_text, accent);
            assert_eq!(status_text, accent);
        } else if variant == theme::ThemeVariant::RunnerLight {
            assert!(
                pill_text.l < accent.l && status_text.l < accent.l,
                "Runner Light must darken accent labels for contrast"
            );
        }
    }

    let mut rendered_pill_texts = Vec::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        let (pill_fill, pill_border, pill_text) = accent_pill_colors();
        let status_text = accent_text_on(theme::bg().to_rgb());
        rendered_pill_texts.push(pill_text);

        let mut cx = gpui::TestAppContext::single();
        let codex = runtime(RuntimeRowState::Detected);
        let (_temp, pane) = test_pane(vec![codex], false, &mut cx);
        pane.update(&mut cx, |pane, _, cx| {
            pane.selected_runtime = Some(Runtime::Codex);
            cx.notify();
        })
        .unwrap();
        cx.run_until_parked();
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);

        assert_fill_color(
            &mut window,
            "AGENT_HOOKS_MECH_SNAPSHOT",
            Some(theme::raised()),
        );
        assert_text(&mut window, "AGENT_HOOKS_STATUS_SNAPSHOT", status_text);
        assert_fill_color(
            &mut window,
            "AGENT_HOOKS_MUTED_PILL_SNAPSHOT",
            Some(theme::raised()),
        );
        assert_border(
            &mut window,
            "AGENT_HOOKS_MUTED_PILL_SNAPSHOT",
            theme::border(),
        );
        assert_text(
            &mut window,
            "AGENT_HOOKS_MUTED_PILL_SNAPSHOT",
            theme::muted(),
        );
        assert_fill_color(
            &mut window,
            "AGENT_HOOKS_ACCENT_PILL_SNAPSHOT",
            Some(pill_fill),
        );
        assert_border(&mut window, "AGENT_HOOKS_ACCENT_PILL_SNAPSHOT", pill_border);
        assert_text(&mut window, "AGENT_HOOKS_ACCENT_PILL_SNAPSHOT", pill_text);

        // Copilot's status source stays muted while its accent pill uses the contrast-safe text.
        let mut cx = gpui::TestAppContext::single();
        let mut copilot = runtime(RuntimeRowState::Detected);
        copilot.name = Runtime::Copilot;
        copilot.display_name = Runtime::Copilot.display_name().into();
        let (_temp, pane) = test_pane(vec![copilot], false, &mut cx);
        pane.update(&mut cx, |pane, _, cx| {
            pane.selected_runtime = Some(Runtime::Copilot);
            cx.notify();
        })
        .unwrap();
        cx.run_until_parked();
        let mut window = gpui::VisualTestContext::from_window(pane.into(), &cx);
        assert_text(&mut window, "AGENT_HOOKS_STATUS_SNAPSHOT", theme::muted());
        assert_text(&mut window, "AGENT_HOOKS_ACCENT_PILL_SNAPSHOT", pill_text);
    }
    assert_ne!(
        rendered_pill_texts[0], rendered_pill_texts[1],
        "Dark and Runner Light must resolve distinct accent label colors"
    );
}

#[test]
fn hooks_caption_follows_rebound_and_unassigned_new_terminal_shortcut() {
    use super::hooks::{format_hooks_caption, HooksCaption};
    use crate::keymap::{effective_binding, format_combo, KeyCombo, KeymapOverrides};

    let default_combo = effective_binding("new-terminal", &KeymapOverrides::default())
        .expect("new-terminal has a default shortcut");
    let expected_default = if cfg!(target_os = "macos") {
        "⌘T"
    } else {
        "Ctrl+Shift+T"
    };
    assert_eq!(format_combo(&default_combo), expected_default);
    let default_caption = format_hooks_caption(
        HooksCaption::Hooks,
        "Codex",
        Some(&format_combo(&default_combo)),
    );
    assert!(
        default_caption.contains(expected_default),
        "{default_caption}"
    );

    let mut rebound = KeymapOverrides::default();
    rebound.insert(
        "new-terminal".to_owned(),
        Some(KeyCombo {
            meta: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            alt: true,
            shift: false,
            code: "KeyT".into(),
            label: None,
            shift_optional: false,
        }),
    );
    let rebound_label = format_combo(&effective_binding("new-terminal", &rebound).unwrap());
    let rebound_caption = format_hooks_caption(HooksCaption::Hooks, "Codex", Some(&rebound_label));
    assert!(
        rebound_caption.contains(&rebound_label),
        "{rebound_caption}"
    );

    let mut unassigned = KeymapOverrides::default();
    unassigned.insert("new-terminal".to_owned(), None);
    assert_eq!(effective_binding("new-terminal", &unassigned), None);
    let unbound_caption = format_hooks_caption(HooksCaption::Hooks, "Codex", None);
    assert!(
        !unbound_caption.contains("()") && !unbound_caption.contains(expected_default),
        "{unbound_caption}"
    );
}

#[test]
fn declarative_runtime_zero_hooks_and_fallback_ui_render_localized_en_and_zh_hans() {
    use super::hooks::{hooks_spec_for_declarative, HooksContent, StatusSource};
    use crate::i18n::{testing::with_locale, Locale};
    use runner_core::protocol::runtime_declarative::{
        DeclarativeRuntimeSpec, FirstTurnDelivery, Osc7501Policy, ResumeStrategy,
        SystemPromptDelivery,
    };
    use runner_core::protocol::runtime_metadata::Permissions;

    static DEMO_PERMS: Permissions = Permissions::baseline(&[], None);
    static AUTO_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
        runtime: Runtime::Cursor,
        display_name: "Demo CLI",
        command: "demo",
        description: "Demo",
        install_url: "https://example.com/demo",
        default_enabled: false,
        default_args: &[],
        default_env: &[],
        strip_role_value_flags: &[],
        first_turn: FirstTurnDelivery::PtyPaste,
        system_prompt: SystemPromptDelivery::None,
        permissions: &DEMO_PERMS,
        mission_dir_flag: None,
        model_flag: Some("--model"),
        effort_flag: None,
        effort_lowercase: false,
        effort_needs_launch_model: false,
        static_models: &[],
        static_efforts: &[],
        resume: ResumeStrategy::None,
        skills_dirs: &[".agents/skills"],
        managed_skill_root: Some(".agents/skills"),
        osc_7501: Osc7501Policy {
            root_app: None,
            idle_completes: false,
            cancel_interrupt: false,
            suppress_child_tasks: false,
        },
        title_decorations: &["demo"],
        custom_flags_placeholder: "--verbose",
        icon: "",
        min_version: None,
        update_args: &[],
        installer: None,
        npm_package: None,
    };
    static PINNED_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
        osc_7501: Osc7501Policy {
            root_app: Some("demo"),
            ..AUTO_SPEC.osc_7501
        },
        icon: "demo.svg",
        ..AUTO_SPEC
    };

    let auto_hooks = hooks_spec_for_declarative(&AUTO_SPEC);
    assert_eq!(auto_hooks.count, 0);
    assert_eq!(auto_hooks.status_source, StatusSource::Osc7501Auto);
    assert!(auto_hooks.status_source.accent());
    let HooksContent::Zero(auto_zero) = auto_hooks.content else {
        panic!("declarative runtime must render a zero-hooks card");
    };
    assert_eq!(auto_zero.icon, "circle-check.svg");
    assert!(auto_zero.accent_icon);
    assert_eq!(auto_zero.title_key, "ui.hooks_none_title");
    assert_eq!(auto_zero.body_key, "ui.hooks_declarative_none_body");

    let pinned_hooks = hooks_spec_for_declarative(&PINNED_SPEC);
    assert_eq!(pinned_hooks.count, 0);
    assert_eq!(pinned_hooks.status_source, StatusSource::Osc7501);

    with_locale(Locale::English, || {
        assert_eq!(
            crate::i18n::text(auto_hooks.status_source.label_key()),
            "Status: Terminal (OSC 7501 / activity)"
        );
        assert_eq!(
            crate::i18n::text(pinned_hooks.status_source.label_key()),
            "Status: Terminal (OSC 7501)"
        );
        assert_eq!(crate::i18n::text(auto_zero.title_key), "No hooks injected");
        let body = crate::i18n::text(auto_zero.body_key);
        assert!(
            body.contains("OSC 7501") && body.contains("terminal activity"),
            "{body}"
        );
    });
    with_locale(Locale::SimplifiedChinese, || {
        let auto_label = crate::i18n::text(auto_hooks.status_source.label_key());
        assert!(
            auto_label.contains("OSC 7501") && auto_label.contains("活动"),
            "{auto_label}"
        );
        assert_eq!(crate::i18n::text(auto_zero.title_key), "未注入钩子");
        let body = crate::i18n::text(auto_zero.body_key);
        assert!(
            body.contains("OSC 7501") && body.contains("终端活动"),
            "{body}"
        );
    });

    let fallback_ui = crate::runtime_ui::runtime_ui_for_declarative(&AUTO_SPEC);
    assert_eq!(fallback_ui.icon, "message-square.svg");
    let custom_ui = crate::runtime_ui::runtime_ui_for_declarative(&PINNED_SPEC);
    assert_eq!(custom_ui.icon, "demo.svg");
}
