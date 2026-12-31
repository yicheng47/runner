use crate::{
    db, event_bus, events, ops, repo, runtime_status, session, shell_path, windows, AppCore,
};
use anyhow::{Context as _, Result};
pub use runner_core::daemon_process::NativePaths;
use std::sync::{Arc, RwLock};
use std::time::Instant;

pub fn boot_core(
    paths: &NativePaths,
    model_runtimes: Vec<crate::model::Runtime>,
) -> Result<AppCore> {
    boot(paths, model_runtimes, true)
}

pub fn boot(
    paths: &NativePaths,
    model_runtimes: Vec<crate::model::Runtime>,
    background: bool,
) -> Result<AppCore> {
    boot_inner(
        paths,
        model_runtimes,
        background || cfg!(target_os = "linux"),
        background,
    )
}

/// Fixture boot helper that runs startup CLI installation and stale MCP cleanup
/// without spawning long-lived discovery/report background workers.
#[cfg(any(test, feature = "test-support"))]
pub fn boot_with_cli_setup(
    paths: &NativePaths,
    model_runtimes: Vec<crate::model::Runtime>,
) -> Result<AppCore> {
    boot_inner(paths, model_runtimes, true, false)
}

fn boot_inner(
    paths: &NativePaths,
    model_runtimes: Vec<crate::model::Runtime>,
    cli_setup: bool,
    background: bool,
) -> Result<AppCore> {
    std::fs::create_dir_all(&paths.app_data_dir)
        .with_context(|| format!("create {}", paths.app_data_dir.display()))?;
    let fresh_remote_profile_before_db =
        crate::remote::is_fresh_profile_before_db(&paths.app_data_dir);
    // Mission shims exec `$APPDATA/bin/runner`, so the CLI must be in place
    // before any session spawns. Best-effort: a copy failure is reported and
    // the app keeps running (#480).
    if cli_setup {
        if let Err(error) = runner_core::cli_install::install_runner_cli(&paths.app_data_dir) {
            eprintln!("Runner bundled agent CLI install failed: {error}");
        }
        if let Err(error) = runner_core::cli_install::remove_stale_mcp_cli(&paths.app_data_dir) {
            eprintln!("Runner stale MCP bridge cleanup failed: {error}");
        }
    }
    let pool = Arc::new(
        db::open_pool(&paths.app_data_dir.join("runner.db")).context("open Runner database")?,
    );
    let login_shell_lkg = match db::login_shell_env_lkg(&pool) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            eprintln!("runtime discovery LKG read failed: {error}");
            None
        }
    };
    let runtime_shell_env = Arc::new(RwLock::new(
        login_shell_lkg
            .as_ref()
            .map(|snapshot| snapshot.env.clone())
            .unwrap_or_default(),
    ));
    let runtime_discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(
        login_shell_lkg
            .as_ref()
            .map(|snapshot| snapshot.shell.clone())
            .filter(|shell| !shell.is_empty()),
        login_shell_lkg
            .as_ref()
            .map(|snapshot| snapshot.captured_at.clone()),
    )));
    let runtime: Arc<dyn session::runtime::SessionRuntime> =
        Arc::new(session::pty_runtime::PtyRuntime::new());
    let sessions = session::SessionManager::new(
        Arc::clone(&runtime_shell_env),
        Arc::clone(&runtime_discovery),
        runtime,
    );
    let window_registry = Arc::new(windows::WindowRegistry::new());
    let event_channel = events::EventChannel::new();
    let files = Arc::new(crate::files::FilesService::new(
        Arc::clone(&runtime_shell_env),
        event_channel.clone(),
    ));
    let wsl = Arc::new(crate::wsl::WslService::new());
    wsl.set_events(event_channel.clone());
    files.set_wsl(Arc::clone(&wsl));
    files.set_app_data_dir(paths.app_data_dir.clone());
    sessions.set_runtime_events(event_channel.clone());
    sessions.set_path_lookup(files.path_lookup());
    sessions.set_wsl(Arc::clone(&wsl));

    let uploads = Arc::new(crate::companion::uploads::UploadStore::new(
        &paths.app_data_dir,
    ));
    sessions.set_uploads(Arc::clone(&uploads));

    let core = AppCore {
        remote: Default::default(),
        db: Arc::clone(&pool),
        app_data_dir: paths.app_data_dir.clone(),
        fresh_remote_profile_before_db,
        sessions,
        runtime_shell_env: Arc::clone(&runtime_shell_env),
        runtime_discovery: Arc::clone(&runtime_discovery),
        wsl,
        usage: Arc::new(crate::usage::UsageService::default()),
        telemetry: Arc::new(crate::telemetry::TelemetryService::default()),
        claude_accounts: Default::default(),
        buses: event_bus::BusRegistry::new(),
        routers: crate::router::RouterRegistry::new(),
        mission_roster_locks: Default::default(),
        mission_question_locks: Default::default(),
        mission_grid_hint: Arc::new(std::sync::Mutex::new(None)),
        windows: window_registry,
        events: event_channel.clone(),
        files,
        uploads,
        session_event_observer: Default::default(),
        reports: Default::default(),
        app_version: runner_core::version::display_version(),
    };
    session::manager::terminal::restore_palette(&core);

    if let Err(error) = core.sessions.start_runtime_watchers(
        &core.app_data_dir,
        Arc::clone(&core.db),
        Arc::new(core.session_events()),
    ) {
        eprintln!("Runner session watcher startup failed: {error}");
    }

    match pool.get() {
        Ok(conn) => {
            if let Err(error) = ops::mission::roster::convert_all(&conn, &core.app_data_dir) {
                log::warn!("mission roster conversion failed: {error}");
            }
        }
        Err(error) => log::warn!("mission roster conversion database unavailable: {error}"),
    }
    // Before the routers read the logs and the reports baseline (#1187).
    match ops::mission::interrupt::mark_on_boot(&core) {
        Ok(restarts) => core.reports.restarted(restarts),
        Err(error) => log::warn!("marking interrupted mission members failed: {error}"),
    }
    super::block_on(ops::mission::mount_all_running_mission_routers(&core));
    session::pty_runtime::cleanup_stale_running_rows_on_startup(&pool)
        .context("clean up stale PTY sessions")?;
    match pool.get() {
        Ok(conn) => match repo::node::clear_unread_on_startup(&conn, chrono::Utc::now()) {
            Ok(cleared) if cleared > 0 => {
                eprintln!(
                    "Runner startup cleanup: cleared {cleared} stale unread tab completion(s)"
                );
            }
            Ok(_) => {}
            Err(error) => eprintln!("Runner tab unread startup cleanup failed: {error}"),
        },
        Err(error) => eprintln!("Runner tab unread startup cleanup failed: {error}"),
    }
    session::pty_runtime::cleanup_orphan_processes_on_startup(&pool)
        .context("clean up orphan PTY processes")?;
    {
        let mut conn = pool.get().context("get shell cleanup connection")?;
        for id in ops::session::retire_chat_drawers(&mut conn).context("retire chat drawers")? {
            core.uploads.remove_session_uploads(&id);
        }
        for id in ops::session::close_exited_shells(&mut conn).context("close exited shells")? {
            core.uploads.remove_session_uploads(&id);
        }
    }
    core.usage.set_enabled(model_runtimes);
    core.usage.restore(&pool, &core.wsl);
    if background {
        runtime_status::start_background_discovery(
            event_channel,
            Arc::clone(&pool),
            runtime_shell_env,
            runtime_discovery,
            false,
            core.usage.model_runtimes(),
        );
        #[cfg(not(test))]
        core.usage.start_scheduler(core.clone());
        #[cfg(not(test))]
        core.telemetry.start_scheduler(core.clone());
        ops::mission::report::Reports::start(core.clone());
    }
    Ok(core)
}

pub fn stop_running_sessions_on_quit(core: &AppCore) -> Result<()> {
    let ids = {
        let mut conn = core.db.get().context("get database connection")?;
        repo::session::mark_running_for_resume_on_launch(&mut conn)
            .context("stamp sessions for resume on launch")?
    };
    let n = ids.len();
    let started = Instant::now();
    let result = core.sessions.kill_many(&ids);
    if n > 0 {
        let elapsed = started.elapsed();
        log::info!("quit teardown: stopped {n} sessions in {elapsed:?}");
    }
    result.map_err(|error| anyhow::anyhow!("failed to stop sessions on quit: {error}"))
}
