use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use rusqlite::Connection;

use crate::db;
use crate::event_bus::BusRegistry;
use crate::events::EventChannel;
use crate::router::RouterRegistry;
use crate::session::runtime::{
    OutputStream, RuntimeError, RuntimeResult, RuntimeSession, SessionRuntime, SessionStatus,
    SpawnSpec,
};
use crate::session::SessionManager;
use crate::shell_path::LoginShellEnv;
use crate::windows::WindowRegistry;
use crate::AppCore;

struct InertRuntime;

impl SessionRuntime for InertRuntime {
    fn spawn(&self, _spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
        Err(RuntimeError::Msg("unused test runtime".into()))
    }

    fn stop(&self, _session: &RuntimeSession) -> RuntimeResult<()> {
        Err(RuntimeError::Msg("unused test runtime".into()))
    }

    fn send_bytes(&self, _session: &RuntimeSession, _bytes: &[u8]) -> RuntimeResult<()> {
        Err(RuntimeError::Msg("unused test runtime".into()))
    }

    fn send_key(&self, _session: &RuntimeSession, _key: &str) -> RuntimeResult<()> {
        Err(RuntimeError::Msg("unused test runtime".into()))
    }

    fn resize(
        &self,
        _session: &RuntimeSession,
        _cols: u16,
        _rows: u16,
        _pixel_width: u16,
        _pixel_height: u16,
    ) -> RuntimeResult<()> {
        Err(RuntimeError::Msg("unused test runtime".into()))
    }

    fn status(&self, _session: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
        Err(RuntimeError::Msg("unused test runtime".into()))
    }
}

pub(crate) fn test_core_in_with_runtime(
    app_data_dir: PathBuf,
    runtime: Arc<dyn SessionRuntime>,
) -> AppCore {
    let runtime_shell_env = Arc::new(std::sync::RwLock::new(isolated_shell_env(None)));
    let runtime_discovery = Arc::new(std::sync::RwLock::new(
        crate::shell_path::DiscoveryState::startup(None, None),
    ));
    let events = EventChannel::new();
    let files = Arc::new(crate::files::FilesService::new(
        Arc::new(std::sync::RwLock::new(LoginShellEnv::default())),
        events.clone(),
    ));
    let sessions = SessionManager::new(
        Arc::clone(&runtime_shell_env),
        Arc::clone(&runtime_discovery),
        runtime,
    );
    let wsl = Arc::new(crate::wsl::WslService::without_host_discovery());
    wsl.set_events(events.clone());
    files.set_wsl(Arc::clone(&wsl));
    files.set_app_data_dir(app_data_dir.clone());
    sessions.set_runtime_events(events.clone());
    sessions.set_path_lookup(files.path_lookup());
    sessions.set_wsl(Arc::clone(&wsl));
    let uploads = Arc::new(crate::companion::uploads::UploadStore::new(&app_data_dir));
    sessions.set_uploads(Arc::clone(&uploads));
    AppCore {
        remote: Default::default(),
        db: Arc::new(db::open_in_memory().unwrap()),
        app_data_dir,
        fresh_remote_profile_before_db: false,
        sessions,
        files,
        uploads,
        runtime_shell_env,
        runtime_discovery,
        wsl,
        usage: Arc::new(crate::usage::UsageService::default()),
        telemetry: Arc::new(crate::telemetry::TelemetryService::without_network()),
        claude_accounts: Arc::new(
            crate::runtimes::claude_code::accounts::AccountService::without_authentication(),
        ),
        buses: BusRegistry::new(),
        routers: RouterRegistry::new(),
        mission_roster_locks: Default::default(),
        mission_question_locks: Default::default(),
        mission_grid_hint: Arc::new(std::sync::Mutex::new(None)),
        windows: Arc::new(WindowRegistry::new()),
        events,
        session_event_observer: Default::default(),
        reports: Default::default(),
        app_version: "0.0.0-test".into(),
    }
}

pub(crate) fn test_core_in(app_data_dir: PathBuf) -> AppCore {
    test_core_in_with_runtime(app_data_dir, Arc::new(InertRuntime))
}

pub(crate) fn test_core_with_runtime(runtime: Arc<dyn SessionRuntime>) -> AppCore {
    test_core_in_with_runtime(PathBuf::new(), runtime)
}

pub(crate) fn test_core() -> AppCore {
    test_core_in(PathBuf::new())
}

pub(crate) fn isolate_shell_env(env: &mut LoginShellEnv) {
    env.vars.insert(
        crate::runtime_status::TEST_ISOLATE_PATH_ENV.into(),
        "1".into(),
    );
}

pub(crate) fn isolated_shell_env(path: Option<&std::path::Path>) -> LoginShellEnv {
    let mut env = LoginShellEnv {
        path: path.map(|path| path.display().to_string()),
        vars: Default::default(),
    };
    isolate_shell_env(&mut env);
    env
}

pub(crate) fn isolate_runtime_path(core: &AppCore, path: Option<&std::path::Path>) {
    {
        let mut env = core.runtime_shell_env.write().unwrap();
        env.path = path.map(|path| path.display().to_string());
        isolate_shell_env(&mut env);
    }
    core.runtime_discovery.write().unwrap().checking = false;
}

pub(crate) fn insert_test_role(
    conn: &Connection,
    id: &str,
    handle: &str,
    runtime: &str,
    command: &str,
) {
    let now = Utc::now();
    crate::repo::role::insert(
        conn,
        &crate::repo::role::RoleRow {
            id: id.into(),
            handle: handle.into(),
            display_name: handle.into(),
            runtime: runtime.into(),
            command: command.into(),
            args_json: Some(Vec::new()),
            working_dir: None,
            system_prompt: None,
            env_json: Some(Default::default()),
            model: None,
            effort: None,
            codex_speed: None,
            created_at: now,
            updated_at: now,
        },
    )
    .unwrap();
}

pub(crate) fn insert_test_slot(
    conn: &Connection,
    id: &str,
    crew_id: &str,
    role_id: &str,
    slot_handle: &str,
    position: i64,
    lead: bool,
) {
    crate::repo::slot::insert(
        conn,
        &crate::repo::slot::SlotRow {
            id: id.into(),
            crew_id: crew_id.into(),
            role_id: role_id.into(),
            slot_handle: slot_handle.into(),
            position,
            lead,
            runtime_override: None,
            model_override: None,
            effort_override: None,
            codex_speed_override: None,
            added_at: Utc::now(),
        },
    )
    .unwrap();
}

/// Turn foreign-key enforcement off on `conn`, so a delete test proves the
/// code does its dependent work itself instead of leaning on the schema.
pub(crate) fn foreign_keys_off(conn: &Connection) {
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    assert_eq!(
        row_count(conn, "SELECT foreign_keys FROM pragma_foreign_keys"),
        0
    );
}

pub(crate) fn row_count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

pub(crate) fn test_session_row(
    id: &str,
    status: crate::model::SessionStatus,
) -> crate::repo::session::SessionRowDb {
    let mut row = crate::repo::session::SessionRowDb::new_running(id.into());
    row.status = status;
    row.started_at = Some(Utc::now());
    row
}

pub(crate) fn insert_session_row(
    conn: &Connection,
    row: &crate::repo::session::SessionRowDb,
) -> rusqlite::Result<()> {
    let mut row = row.clone();
    if row.launch_definition.is_none() {
        let role = row
            .role_id
            .as_deref()
            .and_then(|id| crate::repo::role::get(conn, id).unwrap());
        let effective = if let Some(role) = role {
            crate::session::manager::resolve_runtime_override(
                &role,
                row.agent_runtime.as_deref(),
                None,
                None,
            )
            .unwrap()
            .unwrap_or(role)
        } else {
            crate::session::manager::runtime_direct_role(
                row.agent_runtime.as_deref().unwrap_or("test"),
                row.agent_command.as_deref().or(Some("test-agent")),
                None,
                None,
            )
            .unwrap()
        };
        row.agent_runtime = Some(effective.runtime.clone());
        row.launch_definition = Some(crate::session::launch_definition::from_effective(
            &effective,
        ));
    }
    crate::repo::session::insert(conn, &row)
}

pub(crate) fn session_definition(runtime: &str, command: &str) -> crate::model::LaunchDefinition {
    crate::session::launch_definition::from_effective(
        &crate::session::manager::runtime_direct_role(runtime, Some(command), None, None).unwrap(),
    )
}
