use super::*;
use crate::repo::session::SessionRowDb;

pub(crate) struct TerminalLaunch {
    pub command: String,
    pub project_id: Option<String>,
    pub cwd: Option<String>,
    pub size: Option<(u16, u16)>,
}

impl SessionManager {
    pub(crate) fn spawn_terminal(
        self: &Arc<Self>,
        launch: TerminalLaunch,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        after_row_insert: impl FnOnce(),
    ) -> Result<SpawnedSession> {
        let cwd = spawn_spec::resolve_spawn_cwd(launch.cwd.as_deref(), None);
        let cwd = self.check_direct_cwd(cwd.as_deref())?;
        let initial_size = launch.size.unwrap_or(DEFAULT_PTY_SIZE);
        let definition = crate::session::launch_definition::login_shell(launch.command);
        let mut row = SessionRowDb::new_running(ulid::Ulid::new().to_string());
        let process =
            self.terminal_process(&row.id, &definition, cwd, initial_size, app_data_dir)?;
        let started_at = Utc::now();
        row.project_id = launch.project_id;
        row.cwd = Some(cwd.to_owned());
        row.started_at = Some(started_at);
        row.last_cols = Some(initial_size.0);
        row.last_rows = Some(initial_size.1);
        row.agent_runtime = Some(Runtime::Shell.key().into());
        row.agent_command = Some(definition.command.clone());
        row.launch_definition = Some(definition);
        crate::repo::session::insert(&*pool.get()?, &row)?;
        after_row_insert();
        Self::check_direct_row(&pool, &row.id)?;

        let (started, _spawning) =
            self.spawn_direct_process(process, None, Runtime::Shell.key(), app_data_dir, &pool)?;
        self.publish_process(
            started.into_published(),
            started_at.to_rfc3339(),
            InitialActivity::Direct(StatusSource::Spawn),
            None,
            None,
            false,
            &pool,
            &events,
        );
        Ok(terminal_session(row.id))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn restore_terminal(
        self: &Arc<Self>,
        row: &SessionRowDb,
        initial_size: (u16, u16),
        size_source: &str,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        options: LaunchResumeOptions<'_>,
    ) -> Result<SpawnedSession> {
        self.check_resume_allowed(options.permit, options.launch_deadline)?;
        let definition = row
            .launch_definition
            .as_ref()
            .ok_or_else(|| Error::msg(format!("session {} has no launch definition", row.id)))?;
        Self::validate_wsl_runtime_allowlist(Runtime::Shell.key(), &definition.execution_target)?;
        let (cwd, notice) =
            self.shell_resume_cwd_with_deadline(row, &pool, options.launch_deadline)?;
        let mut process =
            self.terminal_process(&row.id, definition, &cwd, initial_size, app_data_dir)?;
        process.wsl_deadline = options.wsl_deadline;
        let started_at = Utc::now();
        let (started, _publication) = self.spawn_resumed_process(
            process,
            row,
            app_data_dir,
            &pool,
            Runtime::Shell.key(),
            size_source,
            options,
            Some(|| {
                let conn = pool.get()?;
                if options.requires_eligibility_recheck() {
                    Self::verify_resume_eligibility_in_conn(&conn, &row.id, false, options)?;
                }
                if crate::repo::session::resume_in_place(
                    &conn,
                    &row.id,
                    started_at,
                    None,
                    true,
                    initial_size,
                    None,
                )? == 0
                {
                    return Err(Error::msg(format!(
                        "session {} is no longer resumable",
                        row.id
                    )));
                }
                Ok(())
            }),
        )?;
        self.publish_process(
            started.into_published(),
            started_at.to_rfc3339(),
            InitialActivity::Direct(StatusSource::Resume),
            notice.as_deref(),
            None,
            options.automatic_resume,
            &pool,
            &events,
        );
        Ok(terminal_session(row.id.clone()))
    }

    pub(super) fn terminal_process(
        &self,
        session_id: &str,
        definition: &crate::model::LaunchDefinition,
        cwd: &str,
        size: (u16, u16),
        app_data_dir: &Path,
    ) -> Result<PreparedProcess> {
        if definition.command.trim().is_empty() {
            return Err(Error::msg("unknown runtime: shell"));
        }
        let shell_env = self.shell_env.read().unwrap().clone();
        let mut spec = self.native_process(SpawnSpec {
            session_id: session_id.to_owned(),
            agent_runtime: Some(Runtime::Shell),
            command: definition.command.clone(),
            args: definition.args.clone(),
            cwd: Some(PathBuf::from(cwd)),
            env: spawn_spec::process_env(
                shell_env.vars,
                &definition.env,
                BTreeMap::new(),
                &[],
                cfg!(windows),
            ),
            bundled_bin_dir: Some(app_data_dir.join("bin")),
            shell_path: shell_env.path,
            initial_size: Some(size),
            ..Default::default()
        });
        crate::shell_integration::inject(&mut spec, app_data_dir, |name| std::env::var(name).ok());
        Ok(PreparedProcess {
            spec,
            command: definition.command.clone(),
            prompt_file: None,
            wsl_deadline: None,
            wsl_staging_guard: None,
        })
    }
}

fn terminal_session(id: String) -> SpawnedSession {
    SpawnedSession {
        id,
        mission_id: None,
        role_id: None,
        handle: Runtime::Shell.key().into(),
        pid: None,
    }
}

fn resolve_shell_resume_cwd(
    recorded_cwd: Option<&str>,
    project_cwd: Option<&str>,
    home: Option<&Path>,
) -> Result<(String, Option<Vec<u8>>)> {
    let recorded_path = recorded_cwd
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty())
        .map(Path::new);
    let resolved = recorded_path
        .and_then(|cwd| cwd.ancestors().find(|candidate| candidate.is_dir()))
        .or_else(|| {
            project_cwd
                .map(str::trim)
                .filter(|cwd| !cwd.is_empty())
                .map(Path::new)
                .filter(|cwd| cwd.is_dir())
        })
        .or_else(|| home.filter(|home| home.is_dir()))
        .ok_or_else(|| Error::msg("shell session has no existing working directory fallback"))?;
    let resolved = resolved.to_string_lossy().into_owned();
    let notice = recorded_path
        .filter(|recorded| *recorded != Path::new(&resolved))
        .map(|recorded| {
            let recorded = display_terminal_path(recorded, home);
            let resolved = display_terminal_path(Path::new(&resolved), home);
            format!(
                "\x1b[33mrunner: {recorded} no longer exists\r\n        opened {resolved} instead\x1b[0m\r\n"
            )
            .into_bytes()
        });
    Ok((resolved, notice))
}

fn display_terminal_path(path: &Path, home: Option<&Path>) -> String {
    let Some(home) = home else {
        return path.to_string_lossy().into_owned();
    };
    if path == home {
        return "~".into();
    }
    match path.strip_prefix(home) {
        Ok(relative) => format!("~/{}", relative.to_string_lossy()),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

impl SessionManager {
    pub(super) fn shell_resume_cwd_with_deadline(
        &self,
        snap: &SessionRowDb,
        pool: &DbPool,
        deadline: Option<Instant>,
    ) -> Result<(String, Option<Vec<u8>>)> {
        let project_cwd = match snap.project_id.as_deref() {
            Some(project_id) => {
                let conn = pool.get()?;
                crate::repo::project::get(&conn, project_id)?.and_then(|project| project.cwd)
            }
            None => None,
        };
        let home = runner_core::app_paths::home_dir();
        let target = [snap.cwd.as_deref(), project_cwd.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|cwd| !cwd.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.clone());
        let recorded = snap.cwd.clone();
        let resolve = move || {
            resolve_shell_resume_cwd(recorded.as_deref(), project_cwd.as_deref(), home.as_deref())
        };
        match target {
            Some(target) => self
                .path_lookup()
                .run_with_deadline(&target, deadline, move |_| resolve()),
            None => resolve(),
        }
    }
}
