use super::*;
use runner_core::protocol::socket::{FORK_MATERIALIZE_TIMEOUT, FORK_REQUEST_TIMEOUT};

pub(super) fn run_headless_fork(
    spec: &SpawnSpec,
    plan: &router::runtime::ForkPlan,
    timeout: Duration,
) -> Result<String> {
    spec.agent_runtime
        .map(crate::runtimes::adapter)
        .unwrap_or(&crate::runtimes::NoAgent)
        .materialize_fork(spec, plan, timeout)
}

fn delete_failed_fork(pool: &DbPool, session_id: &str) -> Result<()> {
    let mut conn = pool.get()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    crate::repo::node::remove_session(&tx, session_id)?;
    crate::ops::session::delete_rows(&tx, &[session_id.to_owned()])?;
    tx.commit()?;
    Ok(())
}

impl SessionManager {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_fork(
        self: &Arc<Self>,
        source_session_id: &str,
        title: Option<String>,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
    ) -> Result<SpawnedSession> {
        self.spawn_fork_with_hooks(
            source_session_id,
            title,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            || {},
            || {},
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_fork_with_hooks(
        self: &Arc<Self>,
        source_session_id: &str,
        title: Option<String>,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        before_row_insert: impl FnOnce(),
        after_row_insert: impl FnOnce(),
    ) -> Result<SpawnedSession> {
        self.spawn_fork_with_hooks_and_start(
            source_session_id,
            title,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            Instant::now(),
            before_row_insert,
            after_row_insert,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_fork_with_hooks_and_start(
        self: &Arc<Self>,
        source_session_id: &str,
        title: Option<String>,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        fork_started_at: Instant,
        before_row_insert: impl FnOnce(),
        after_row_insert: impl FnOnce(),
    ) -> Result<SpawnedSession> {
        let fork_deadline = fork_started_at + FORK_REQUEST_TIMEOUT;
        let source = {
            let conn = pool.get()?;
            crate::repo::session::get_row(&conn, source_session_id)?
                .ok_or_else(|| Error::msg(format!("session not found: {source_session_id}")))?
        };
        if source.mission_id.is_some() {
            return Err(Error::msg("only direct chats can be forked"));
        }
        if source.archived_at.is_some() {
            return Err(Error::msg(format!(
                "session {source_session_id} is archived — un-archive before forking"
            )));
        }
        let source_key = source.agent_session_key.as_deref().ok_or_else(|| {
            Error::msg(format!(
                "session {source_session_id} has no captured agent session key"
            ))
        })?;

        let role_template = if let Some(role_id) = source.role_id.as_deref() {
            let conn = pool.get()?;
            Some(crate::ops::role::get(&conn, role_id)?)
        } else {
            None
        };
        let definition = source.launch_definition.as_ref().ok_or_else(|| {
            Error::msg(format!(
                "session {source_session_id} has no launch definition"
            ))
        })?;
        let effective_runtime = source.agent_runtime.as_deref().ok_or_else(|| {
            Error::msg(format!("session {source_session_id} has no agent_runtime"))
        })?;
        if !crate::runtimes::for_key(effective_runtime)
            .catalog()
            .is_some_and(|catalog| catalog.native_fork)
        {
            return Err(Error::msg(format!(
                "runtime {effective_runtime} does not support native fork"
            )));
        }
        let identity = match role_template {
            Some(role) => role,
            None => runtime_direct_role(effective_runtime, Some(&definition.command), None, None)?,
        };
        let execution_target = source.execution_target();
        Self::validate_wsl_runtime_allowlist(effective_runtime, &execution_target)?;
        let wsl_env = self.wsl().preflight_for_target_with_deadline(
            &pool,
            &execution_target,
            fork_deadline,
        )?;
        let role =
            crate::session::launch_definition::to_role(definition, effective_runtime, identity);
        let mut role = self.resolve_role_executable_for_target(
            &role,
            &pool,
            &execution_target,
            wsl_env.as_ref(),
            Some(fork_deadline),
        )?;

        role.args = crate::runtimes::for_key(&role.runtime)
            .permissions()
            .strip(&role.args);

        let resolved_cwd = spawn_spec::resolve_spawn_cwd_for_target(
            &execution_target,
            source.cwd.as_deref(),
            role.working_dir.as_deref(),
            wsl_env.as_ref().map(|e| e.linux_home.as_str()),
        );
        let Some(chat_cwd) = resolved_cwd.as_deref() else {
            return Err(Error::msg(
                "home directory is unavailable; select a working directory before forking a chat",
            ));
        };
        if !self.check_working_dir(Path::new(chat_cwd))? {
            return Err(Error::msg(format!(
                "working directory does not exist: {chat_cwd}"
            )));
        }
        // Verify WSL2 interop, sidecar, and cwd translation once BEFORE inserting
        // the forked row, seeding trust, or running headless `codex exec fork` (#988 SF-2).
        let wsl_verified = if execution_target.is_wsl() {
            self.verify_wsl_launch_prereqs(
                &execution_target,
                app_data_dir,
                chat_cwd,
                fork_deadline,
            )?
        } else {
            None
        };
        let source_label = source
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if source.role_id.is_some() {
                    format!("@{}", role.handle)
                } else {
                    role.display_name.clone()
                }
            });
        let adapter = crate::runtimes::for_key(&role.runtime);
        let mut fork_definition = definition.clone();
        fork_definition.execution_target = execution_target.clone();
        let mut plan = adapter
            .fork_plan(source_key, &source_label)
            .ok_or_else(|| {
                Error::msg(format!(
                    "could not build fork plan for runtime {}",
                    role.runtime
                ))
            })?;
        if !execution_target.is_wsl() {
            if let Some(accounts) = adapter.accounts() {
                let shell_env = self.shell_env.read().unwrap().vars.clone();
                accounts.prepare_fork(
                    &crate::runtimes::AccountForkContext {
                        pool: &pool,
                        shell_env: &shell_env,
                        source: definition,
                        source_key,
                        cwd: resolved_cwd.as_deref(),
                    },
                    &mut role,
                    &mut fork_definition,
                    &mut plan,
                )?;
            }
        }
        let mut direct_env = BTreeMap::new();
        if !Runtime::parse(&role.runtime).is_some_and(Runtime::is_shell) {
            direct_env.insert("RUNNER_HANDLE".into(), role.handle.clone());
        }
        let initial_size = Some(cols.zip(rows).unwrap_or(DEFAULT_PTY_SIZE));
        let session_id = ulid::Ulid::new().to_string();
        let wsl_generation = ulid::Ulid::new().to_string();
        let mut wsl_staging_guard = Self::wsl_staging_guard(
            &execution_target,
            wsl_env.as_ref(),
            app_data_dir,
            &session_id,
            Some(&wsl_generation),
        );
        let _pre_attachment = PreAttachmentState {
            manager: Arc::downgrade(self),
            session_id: session_id.clone(),
        };
        let started_at_dt = Utc::now();
        let started_at = started_at_dt.to_rfc3339();
        let mut spec = self.base_spawn_spec_for_target(
            session_id.clone(),
            &role,
            resolved_cwd.clone(),
            false,
            None,
            (!execution_target.is_wsl()).then(|| app_data_dir.join("bin")),
            initial_size,
            direct_env,
            None,
            wsl_env.as_ref(),
        );
        let wsl_target = self.build_wsl_target_context(
            &execution_target,
            wsl_env.as_ref(),
            Some((app_data_dir, &session_id, Some(&wsl_generation))),
            Some(Path::new(chat_cwd)),
            wsl_env.is_some().then_some(fork_deadline),
        )?;
        spec.execution_target = execution_target.clone();
        spec.wsl_target = wsl_target.clone();

        let launch_options = crate::db::runtime_launch_options(&pool)?
            .get(&role.runtime)
            .cloned()
            .unwrap_or_default();
        let custom_flags = crate::runtimes::custom_flags::parse_lossy(&launch_options.custom_flags);
        if !launch_options.remote_plugin_catalog {
            spec.env
                .insert(crate::runtimes::REMOTE_PLUGIN_ENV.into(), "false".into());
        }
        let direct_system_prompt = match &plan {
            router::runtime::ForkPlan::Direct(_) => {
                let use_native = match fork_definition.prompt_delivery {
                    crate::model::PromptDelivery::NativeFile => true,
                    crate::model::PromptDelivery::Legacy => role.runtime == Runtime::Pi.key(),
                    crate::model::PromptDelivery::FirstTurn => false,
                };
                let prompt = use_native
                    .then(|| {
                        router::prompt::compose_direct_first_turn(role.system_prompt.as_deref())
                    })
                    .flatten();
                if fork_definition.prompt_delivery == crate::model::PromptDelivery::NativeFile
                    && prompt.is_some()
                {
                    if let Some(conflict) = crate::runtimes::custom_flags::detect_prompt_conflict(
                        Runtime::parse(&role.runtime),
                        &custom_flags,
                        &role.args,
                        &spec.env,
                    ) {
                        return Err(crate::runtimes::custom_flags::pinned_resume_conflict_error(
                            source_session_id,
                            &conflict,
                        ));
                    }
                }
                prompt
            }
            router::runtime::ForkPlan::Headless { .. } => None,
        };
        let assigned_key = match &plan {
            router::runtime::ForkPlan::Direct(plan) => plan.assigned_key.clone(),
            router::runtime::ForkPlan::Headless { .. } => None,
        };
        before_row_insert();
        self.report_key(
            &session_id,
            PersistKey {
                key: assigned_key,
                generation: started_at.clone(),
                origin: KeyOrigin::Assigned,
            },
            |effect| {
                let conn = pool.get()?;
                let mut row = crate::repo::session::SessionRowDb::new_running(session_id.clone());
                row.project_id.clone_from(&source.project_id);
                row.role_id.clone_from(&source.role_id);
                row.cwd = resolved_cwd.clone();
                row.started_at = Some(started_at_dt);
                row.agent_session_key = effect.key.clone();
                row.title = title.and_then(|title| {
                    let title = title.trim();
                    (!title.is_empty()).then(|| title.to_string())
                });
                // The fork replays the inherited agent title at startup; that is not a new name.
                row.live_title.clone_from(&source.live_title);
                row.agent_runtime.clone_from(&source.agent_runtime);
                row.agent_command.clone_from(&source.agent_command);
                row.launch_definition = Some(fork_definition.clone());
                row.last_cols = initial_size.map(|(cols, _)| cols);
                row.last_rows = initial_size.map(|(_, rows)| rows);
                crate::repo::session::insert(&conn, &row)?;
                Ok(true)
            },
        )?;
        after_row_insert();
        events.updated(&SessionUpdatedEvent {
            session_id: session_id.clone(),
            mission_id: None,
        });
        events.fork_started(&super::SessionForkStartedEvent {
            source_session_id: source_session_id.to_owned(),
            session_id: session_id.clone(),
        });

        // Claude forks are direct TUI spawns, so they use the same launch gate
        // as a fresh chat. This is a no-op for Codex; its visible phase-2
        // process is an ordinary resume and remains deliberately ungated.
        let gate_started_at = Instant::now();
        self.enter_launch_gate(&session_id, &role.runtime);
        let gate_elapsed = gate_started_at.elapsed();
        if !Self::session_row_exists(&pool, &session_id) {
            return Err(Error::msg(format!(
                "forked session {session_id} row vanished before spawn — role deleted?"
            )));
        }

        match plan {
            router::runtime::ForkPlan::Direct(plan) => {
                let mut wsl_private_files: Vec<String> = Vec::new();
                let (prompt_file, wsl_prompt_path) = if let Some(wsl_env) = wsl_env.as_ref() {
                    let linux_path = match direct_system_prompt
                        .as_deref()
                        .map(|body| {
                            Self::stage_wsl_system_prompt(
                                &execution_target,
                                wsl_env,
                                app_data_dir,
                                &session_id,
                                &wsl_generation,
                                body,
                                Some(fork_deadline),
                            )
                        })
                        .transpose()
                    {
                        Ok(path) => path,
                        Err(error) => {
                            let _ = delete_failed_fork(&pool, &session_id);
                            events.updated(&SessionUpdatedEvent {
                                session_id: session_id.clone(),
                                mission_id: None,
                            });
                            return Err(error);
                        }
                    };
                    if let Some(ref p) = linux_path {
                        wsl_private_files.push(p.clone());
                    }
                    (None, linux_path.map(PathBuf::from))
                } else {
                    let file = match direct_system_prompt
                        .as_deref()
                        .map(|body| {
                            crate::session::system_prompt::write(app_data_dir, &session_id, body)
                        })
                        .transpose()
                    {
                        Ok(file) => file,
                        Err(error) => {
                            let _ = delete_failed_fork(&pool, &session_id);
                            events.updated(&SessionUpdatedEvent {
                                session_id: session_id.clone(),
                                mission_id: None,
                            });
                            return Err(error);
                        }
                    };
                    (file, None)
                };
                let prompt_arg_path = wsl_prompt_path.as_deref().or_else(|| {
                    prompt_file
                        .as_ref()
                        .and_then(crate::session::system_prompt::PromptFile::path)
                });
                let _ = self.apply_runtime_args_with_options(
                    &mut spec,
                    &role,
                    &plan,
                    app_data_dir,
                    prompt_arg_path,
                    None,
                    None,
                    Some(&pool),
                    &launch_options,
                );
                if !execution_target.is_wsl() {
                    if let Some(accounts) = adapter.accounts() {
                        if let Err(error) =
                            accounts.apply_spawn_spec(&pool, &fork_definition, &role, &mut spec)
                        {
                            let _ = delete_failed_fork(&pool, &session_id);
                            events.updated(&SessionUpdatedEvent {
                                session_id: session_id.clone(),
                                mission_id: None,
                            });
                            return Err(error);
                        }
                    }
                }
                if let Err(error) = self.seed_runtime_project_trust_for_target(
                    &session_id,
                    &role.runtime,
                    spec.cwd.as_deref(),
                    role.env.get("COPILOT_HOME").map(String::as_str),
                    crate::runtimes::claude_code::spawned_config_dir(&spec.env),
                    None,
                    &spec.env,
                    spec.wsl_target.as_ref(),
                ) {
                    let _ = delete_failed_fork(&pool, &session_id);
                    events.updated(&SessionUpdatedEvent {
                        session_id: session_id.clone(),
                        mission_id: None,
                    });
                    return Err(error);
                }
                let direct_spawn_started_at = Instant::now();
                let status_hooks_enabled = crate::runtimes::status_hooks_enabled(&spec.env);
                let initial_cell_size = spec.initial_cell_size;
                // Stage WSL2 shim/bootstrap/interop BEFORE taking `shutdown.read()` so
                // `wsl.exe` / 9P I/O never blocks daemon shutdown (#988).
                if let Some(wsl_env) = wsl_env.as_ref() {
                    if let Err(error) = self.prepare_wsl_spawn_spec(
                        &mut spec,
                        &execution_target,
                        wsl_env,
                        app_data_dir,
                        chat_cwd,
                        &role.env,
                        wsl_private_files,
                        wsl_verified,
                        Some(fork_deadline),
                    ) {
                        let _ = delete_failed_fork(&pool, &session_id);
                        events.updated(&SessionUpdatedEvent {
                            session_id: session_id.clone(),
                            mission_id: None,
                        });
                        return Err(error);
                    }
                    if self.wsl_deadline_expired(Some(fork_deadline)) {
                        let _ = delete_failed_fork(&pool, &session_id);
                        events.updated(&SessionUpdatedEvent {
                            session_id: session_id.clone(),
                            mission_id: None,
                        });
                        return Err(Error::wsl("WSL2 fork timed out before spawning."));
                    }
                }
                if self.is_shutting_down() {
                    let _ = delete_failed_fork(&pool, &session_id);
                    events.updated(&SessionUpdatedEvent {
                        session_id: session_id.clone(),
                        mission_id: None,
                    });
                    return Err(Error::msg("runnerd is stopping"));
                }
                if !adapter.prepare_capture(app_data_dir, &session_id)
                    && !adapter.disable_capture_args(app_data_dir, &session_id, &mut spec)
                {
                    let _ = delete_failed_fork(&pool, &session_id);
                    events.updated(&SessionUpdatedEvent {
                        session_id: session_id.clone(),
                        mission_id: None,
                    });
                    return Err(Error::msg(format!(
                        "cannot isolate {} launch log for {session_id} before spawning",
                        role.runtime
                    )));
                }
                if wsl_env.is_some() && self.wsl_deadline_expired(Some(fork_deadline)) {
                    let _ = delete_failed_fork(&pool, &session_id);
                    events.updated(&SessionUpdatedEvent {
                        session_id: session_id.clone(),
                        mission_id: None,
                    });
                    return Err(Error::wsl("WSL2 fork timed out before spawning."));
                }
                let spawning = self.shutdown.read().unwrap();
                if *spawning {
                    drop(spawning);
                    let _ = delete_failed_fork(&pool, &session_id);
                    events.updated(&SessionUpdatedEvent {
                        session_id: session_id.clone(),
                        mission_id: None,
                    });
                    return Err(Error::msg("runnerd is stopping"));
                }
                let (rt_session, output) = match self.spawn_runtime(spec) {
                    Ok(spawned) => {
                        if let Some(guard) = wsl_staging_guard.as_mut() {
                            guard.disarm();
                        }
                        spawned
                    }
                    Err(error) => {
                        log::info!(
                            "fork timing: session={session_id} runtime={} gate_ms={} materialize_ms=not-applicable direct_spawn_ms={} total_ms={} outcome=spawn-error",
                            role.runtime,
                            gate_elapsed.as_millis(),
                            direct_spawn_started_at.elapsed().as_millis(),
                            fork_started_at.elapsed().as_millis(),
                        );
                        if let Err(cleanup_error) = delete_failed_fork(&pool, &session_id) {
                            return Err(Error::msg(format!(
                                "spawn {}: {error}; failed to roll back forked session {session_id}: {cleanup_error}",
                                role.command,
                            )));
                        }
                        events.updated(&SessionUpdatedEvent {
                            session_id: session_id.clone(),
                            mission_id: None,
                        });
                        return Err(Error::msg(format!("spawn {}: {error}", role.command)));
                    }
                };

                if !Self::session_row_exists(&pool, &session_id) {
                    drop(spawning);
                    self.reject_late_spawn(
                        &session_id,
                        None,
                        source.role_id.clone(),
                        rt_session,
                        output,
                        None,
                        prompt_file.and_then(crate::session::system_prompt::PromptFile::into_path),
                        "vanished-fork",
                    );
                    let _ = delete_failed_fork(&pool, &session_id);
                    events.updated(&SessionUpdatedEvent {
                        session_id: session_id.clone(),
                        mission_id: None,
                    });
                    return Err(Error::msg(format!(
                        "forked session {session_id} row vanished mid-spawn — role deleted?"
                    )));
                }
                if wsl_env.is_some() && self.wsl_deadline_expired(Some(fork_deadline)) {
                    drop(spawning);
                    self.reject_late_spawn(
                        &session_id,
                        None,
                        source.role_id.clone(),
                        rt_session,
                        output,
                        None,
                        prompt_file.and_then(crate::session::system_prompt::PromptFile::into_path),
                        "wsl-deadline",
                    );
                    let _ = delete_failed_fork(&pool, &session_id);
                    events.updated(&SessionUpdatedEvent {
                        session_id: session_id.clone(),
                        mission_id: None,
                    });
                    return Err(Error::wsl("WSL2 fork timed out while spawning."));
                }

                let spawn_pid = self.runtime_pid(&rt_session);
                if let Ok(conn) = pool.get() {
                    let _ = crate::repo::session::record_process(
                        &conn,
                        &session_id,
                        spawn_pid,
                        &role.command,
                    );
                }

                self.install_handle(
                    &session_id,
                    SessionHandle {
                        // A report to the chat waits until the agent is ready (#748).
                        startup: (!Runtime::parse(&role.runtime).is_some_and(Runtime::is_shell))
                            .then(|| {
                                startup::StartupDelivery::for_trusted_reports(
                                    &role.runtime,
                                    false,
                                    super::super::clock::now(),
                                )
                                .with_status_hooks(status_hooks_enabled)
                            }),
                        pending_first_turn: None,
                        id: session_id.clone(),
                        mission_id: None,
                        role_id: source.role_id.clone(),
                        runtime_session: rt_session.clone(),
                        rollout_capture: None,
                        forwarder: None,
                        input: Default::default(),
                        stop: output.stop_flag(),
                        system_prompt_path: prompt_file
                            .and_then(crate::session::system_prompt::PromptFile::into_path),
                        started_at: None,
                    },
                    None,
                    initial_size,
                    initial_cell_size,
                    &pool,
                    &events,
                );
                self.publish_direct_activity(
                    &session_id,
                    SessionActivityState::Busy,
                    StatusSource::Fork,
                    events.as_ref(),
                );
                let resume_check = plan
                    .assigned_key
                    .clone()
                    .filter(|_| plan.resuming)
                    .map(|key| {
                        let runtime = role.runtime.clone();
                        let account_origin = if execution_target.is_wsl() {
                            None
                        } else {
                            adapter
                                .accounts()
                                .and_then(|accounts| accounts.conversation_origin(&fork_definition))
                        };
                        let cwd = resolved_cwd.clone();
                        let env = self.probe_env_for_target(
                            crate::runtimes::for_key(&runtime),
                            &role.env,
                            wsl_env.as_ref(),
                        );
                        let check_app_data_dir = app_data_dir.to_path_buf();
                        let wsl_target = wsl_target.clone();
                        Box::new(move || {
                            super::output::conversation_exists_for_target(
                                crate::runtimes::for_key(&runtime),
                                account_origin.as_deref(),
                                cwd.as_deref(),
                                &env,
                                Some(check_app_data_dir.as_path()),
                                &key,
                                wsl_target.as_ref(),
                            )
                        }) as super::output::ConversationCheck
                    });
                let forwarder = self.start_forwarder_thread(
                    session_id.clone(),
                    started_at,
                    None,
                    rt_session,
                    output,
                    Arc::clone(&pool),
                    Arc::clone(&events),
                    role.clone(),
                    resume_check,
                    source.role_id.is_some(),
                    None,
                );
                self.install_forwarder(&session_id, forwarder);
                if source.role_id.is_some() {
                    emit_role_activity(&pool, &role, events.as_ref());
                }
                log::info!(
                    "fork timing: session={session_id} runtime={} gate_ms={} materialize_ms=not-applicable direct_spawn_ms={} total_ms={} outcome=ok",
                    role.runtime,
                    gate_elapsed.as_millis(),
                    direct_spawn_started_at.elapsed().as_millis(),
                    fork_started_at.elapsed().as_millis(),
                );
                Ok(SpawnedSession {
                    id: session_id,
                    mission_id: None,
                    role_id: source.role_id,
                    handle: role.handle,
                    pid: None,
                })
            }
            headless @ router::runtime::ForkPlan::Headless { .. } => {
                if let Err(error) = self.seed_runtime_project_trust_for_target(
                    &session_id,
                    &role.runtime,
                    spec.cwd.as_deref(),
                    role.env.get("COPILOT_HOME").map(String::as_str),
                    crate::runtimes::claude_code::spawned_config_dir(&spec.env),
                    None,
                    &spec.env,
                    spec.wsl_target.as_ref(),
                ) {
                    let _ = delete_failed_fork(&pool, &session_id);
                    events.updated(&SessionUpdatedEvent {
                        session_id: session_id.clone(),
                        mission_id: None,
                    });
                    return Err(error);
                }
                let materialize_started_at = Instant::now();
                // Reserve a 15 s spawn margin inside `FORK_REQUEST_TIMEOUT` (150 s)
                // so boot + materialization + visible resume fit cleanly (#988 SF-10).
                let materialize_timeout = if wsl_env.is_some() {
                    let remaining = fork_deadline.saturating_duration_since(Instant::now());
                    match wsl_fork_materialize_budget(remaining) {
                        Some(budget) => budget,
                        None => {
                            let _ = delete_failed_fork(&pool, &session_id);
                            events.updated(&SessionUpdatedEvent {
                                session_id: session_id.clone(),
                                mission_id: None,
                            });
                            return Err(Error::wsl(
                                "WSL2 fork timed out before materialization; not enough budget remained to spawn.",
                            ));
                        }
                    }
                } else {
                    FORK_MATERIALIZE_TIMEOUT
                };
                let fork_key = match run_headless_fork(&spec, &headless, materialize_timeout) {
                    Ok(key) => key,
                    Err(error) => {
                        log::info!(
                            "fork timing: session={session_id} runtime={} gate_ms={} materialize_ms={} total_ms={} outcome=materialize-error",
                            role.runtime,
                            gate_elapsed.as_millis(),
                            materialize_started_at.elapsed().as_millis(),
                            fork_started_at.elapsed().as_millis(),
                        );
                        if let Err(cleanup_error) = delete_failed_fork(&pool, &session_id) {
                            return Err(Error::msg(format!(
                                "{error}; failed to roll back forked session {session_id}: {cleanup_error}"
                            )));
                        }
                        events.updated(&SessionUpdatedEvent {
                            session_id: session_id.clone(),
                            mission_id: None,
                        });
                        return Err(error);
                    }
                };
                let materialize_elapsed = materialize_started_at.elapsed();

                let persist_result = self.report_key(
                    &session_id,
                    PersistKey {
                        key: Some(fork_key.clone()),
                        generation: started_at.clone(),
                        origin: KeyOrigin::Captured,
                    },
                    |effect| {
                        let conn = pool.get()?;
                        let captured = Self::write_key_effect(&conn, &session_id, effect)?;
                        let stopped = crate::repo::session::set_exit_status(
                            &conn,
                            &session_id,
                            crate::model::SessionStatus::Stopped,
                            Utc::now(),
                        )?;
                        Ok(captured && stopped > 0)
                    },
                );
                match persist_result {
                    Ok(true) => {}
                    Ok(false) => {
                        delete_failed_fork(&pool, &session_id)?;
                        events.updated(&SessionUpdatedEvent {
                            session_id: session_id.clone(),
                            mission_id: None,
                        });
                        return Err(Error::msg(format!(
                            "forked session {session_id} row vanished during materialization"
                        )));
                    }
                    Err(error) => {
                        if let Err(cleanup_error) = delete_failed_fork(&pool, &session_id) {
                            return Err(Error::msg(format!(
                                "{error}; failed to roll back forked session {session_id}: {cleanup_error}"
                            )));
                        }
                        events.updated(&SessionUpdatedEvent {
                            session_id: session_id.clone(),
                            mission_id: None,
                        });
                        return Err(error);
                    }
                }

                if wsl_env.is_some() && Instant::now() >= fork_deadline {
                    let _ = delete_failed_fork(&pool, &session_id);
                    events.updated(&SessionUpdatedEvent {
                        session_id: session_id.clone(),
                        mission_id: None,
                    });
                    return Err(Error::wsl(
                        "WSL2 fork timed out after materialization before spawning.",
                    ));
                }

                let resume_started_at = Instant::now();
                let resume_result = self.resume_fork_with_deadline(
                    &session_id,
                    cols,
                    rows,
                    app_data_dir,
                    Arc::clone(&pool),
                    Arc::clone(&events),
                    wsl_env.is_some().then_some(fork_deadline),
                );
                log::info!(
                    "fork timing: session={session_id} runtime={} gate_ms={} materialize_ms={} resume_spawn_ms={} total_ms={} outcome={}",
                    role.runtime,
                    gate_elapsed.as_millis(),
                    materialize_elapsed.as_millis(),
                    resume_started_at.elapsed().as_millis(),
                    fork_started_at.elapsed().as_millis(),
                    if resume_result.is_ok() { "ok" } else { "resume-error" },
                );
                match resume_result {
                    Ok(spawned) => Ok(spawned),
                    Err(error) => {
                        if let Err(cleanup_error) = delete_failed_fork(&pool, &session_id) {
                            return Err(Error::msg(format!(
                                "{error}; failed to roll back forked session {session_id}: {cleanup_error}"
                            )));
                        }
                        events.updated(&SessionUpdatedEvent {
                            session_id: session_id.clone(),
                            mission_id: None,
                        });
                        Err(error)
                    }
                }
            }
        }
    }
}

/// Margin reserved for visible resume/spawn after headless WSL2 fork materialization
/// completes inside [`FORK_REQUEST_TIMEOUT`] (150 s) (#988 SF-10).
const FORK_SPAWN_MARGIN: Duration = Duration::from_secs(15);

/// Computes the headless fork materialization timeout from the remaining end-to-end
/// fork deadline, reserving [`FORK_SPAWN_MARGIN`] for spawning the visible session.
/// Returns `None` once the remaining budget cannot cover the spawn margin.
fn wsl_fork_materialize_budget(remaining: Duration) -> Option<Duration> {
    let available = remaining.checked_sub(FORK_SPAWN_MARGIN)?;
    if available.is_zero() {
        return None;
    }
    Some(FORK_MATERIALIZE_TIMEOUT.min(available))
}

#[cfg(test)]
mod wsl_fork_budget_tests {
    use super::*;

    #[test]
    fn wsl_fork_materialize_budget_reserves_15s_spawn_margin() {
        // After a 29 s WSL cold boot (121 s remaining of 150 s), materialization gets
        // 106 s — leaving a full 15 s for visible resume/spawn instead of 1-2 s.
        assert_eq!(
            wsl_fork_materialize_budget(Duration::from_secs(121)),
            Some(Duration::from_secs(106))
        );
        // Full 150 s budget caps at FORK_MATERIALIZE_TIMEOUT (120 s).
        assert_eq!(
            wsl_fork_materialize_budget(Duration::from_secs(150)),
            Some(FORK_MATERIALIZE_TIMEOUT)
        );
        // Remaining budget at or below the 15 s spawn margin aborts cleanly before materializing.
        assert_eq!(wsl_fork_materialize_budget(Duration::from_secs(15)), None);
        assert_eq!(wsl_fork_materialize_budget(Duration::from_secs(10)), None);
        assert_eq!(wsl_fork_materialize_budget(Duration::ZERO), None);
    }

    #[test]
    fn expired_wsl_deadline_during_spawn_rolls_back_direct_and_resume_without_publishing() {
        use std::collections::HashMap;
        use std::sync::mpsc;

        use crate::session::runtime::{
            OutputStream, RuntimeOutput, RuntimeResult, RuntimeSession, SessionRuntime,
            SessionStatus as PtyStatus, SpawnSpec,
        };

        type OnSpawnHook = Box<dyn Fn(&str) + Send>;

        struct HookedSpawnRuntime {
            on_spawn: Mutex<Option<OnSpawnHook>>,
            fail_next_stop: AtomicBool,
            spawned: Mutex<Vec<String>>,
            stopped: Mutex<Vec<String>>,
            outputs: Mutex<HashMap<String, mpsc::Sender<RuntimeOutput>>>,
        }

        impl SessionRuntime for HookedSpawnRuntime {
            fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
                if let Some(hook) = self.on_spawn.lock().unwrap().as_ref() {
                    hook(&spec.session_id);
                }
                self.spawned.lock().unwrap().push(spec.session_id.clone());
                let (tx, rx) = mpsc::channel();
                self.outputs
                    .lock()
                    .unwrap()
                    .insert(spec.session_id.clone(), tx);
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                Ok((
                    RuntimeSession {
                        runtime: "hooked".into(),
                        session_id: spec.session_id,
                    },
                    OutputStream::new(rx, stop),
                ))
            }

            fn stop(&self, session: &RuntimeSession) -> RuntimeResult<()> {
                if self.fail_next_stop.swap(false, Ordering::AcqRel) {
                    return Err(crate::session::runtime::RuntimeError::Msg(
                        "simulated stop failure".into(),
                    ));
                }
                self.stopped
                    .lock()
                    .unwrap()
                    .push(session.session_id.clone());
                self.outputs.lock().unwrap().remove(&session.session_id);
                Ok(())
            }

            fn send_bytes(&self, _: &RuntimeSession, _: &[u8]) -> RuntimeResult<()> {
                Ok(())
            }
            fn send_key(&self, _: &RuntimeSession, _: &str) -> RuntimeResult<()> {
                Ok(())
            }
            fn resize(
                &self,
                _: &RuntimeSession,
                _: u16,
                _: u16,
                _: u16,
                _: u16,
            ) -> RuntimeResult<()> {
                Ok(())
            }
            fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<PtyStatus>> {
                Ok(Some(PtyStatus {
                    alive: true,
                    ..Default::default()
                }))
            }
        }

        let data_dir = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let runtime = Arc::new(HookedSpawnRuntime {
            on_spawn: Mutex::new(None),
            fail_next_stop: AtomicBool::new(false),
            spawned: Mutex::new(Vec::new()),
            stopped: Mutex::new(Vec::new()),
            outputs: Mutex::new(HashMap::new()),
        });
        let core = crate::test_support::test_core_in_with_runtime(
            data_dir.path().to_path_buf(),
            runtime.clone(),
        );
        // Advance the manager's deterministic deadline clock right inside
        // `runtime.spawn()` so pre-spawn setup has a full 60 s margin (zero sleeps,
        // no wall-clock setup race) and post-spawn deadline checks always trigger.
        let sessions_for_hook = Arc::clone(&core.sessions);
        *runtime.on_spawn.lock().unwrap() = Some(Box::new(move |_| {
            sessions_for_hook.advance_test_deadline_offset(Duration::from_secs(120));
        }));

        let now = "2026-12-20T00:00:00Z";
        let cmd = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
                 VALUES ('r-slow', 'shell', 'Shell', 'shell', ?1, ?2, ?2)",
                rusqlite::params![cmd, now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO crews (id, name, created_at, updated_at) VALUES ('c-slow', 'Crew', ?1, ?1)",
                [now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO slots (id, crew_id, role_id, slot_handle, lead, position, added_at)
                 VALUES ('sl-slow', 'c-slow', 'r-slow', 'shell', 0, 0, ?1)",
                [now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO missions (id, crew_id, title, cwd, status, started_at)
                 VALUES ('m-slow', 'c-slow', 'Slow Mission', ?1, 'running', ?2)",
                rusqlite::params![workspace.path().to_string_lossy().as_ref(), now],
            )
            .unwrap();
        }
        let role = crate::repo::role::get(&core.db.get().unwrap(), "r-slow")
            .unwrap()
            .unwrap();
        let mission = crate::repo::mission::get(&core.db.get().unwrap(), "m-slow")
            .unwrap()
            .unwrap();
        let slot = crate::repo::slot::list_for_crew(&core.db.get().unwrap(), "c-slow")
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let emitter: Arc<dyn SessionEvents> = Arc::new(core.session_events());

        // 1. Direct spawn whose deadline expires mid-spawn tears down the late PTY
        //    and deletes the DB row without publishing a handle (SF-10).
        core.sessions.set_test_deadline_offset(Duration::ZERO);
        let err = core
            .sessions
            .spawn_direct(
                &role,
                DirectLaunch {
                    cwd: Some(workspace.path().to_string_lossy().into_owned()),
                    wsl_deadline: Some(Instant::now() + Duration::from_secs(60)),
                    ..Default::default()
                },
                &core.app_data_dir,
                core.db.clone(),
                Arc::clone(&emitter),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("timed out while spawning"), "{err}");
        let spawned_ids = runtime.spawned.lock().unwrap().clone();
        let stopped_ids = runtime.stopped.lock().unwrap().clone();
        assert_eq!(spawned_ids.len(), 1);
        assert_eq!(stopped_ids, spawned_ids);
        let remaining_rows: i64 = core
            .db
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining_rows, 0);
        assert!(core.sessions.status_snapshot().is_empty());

        // 2. Mission slot `complete_mission_session_spawn` whose deadline expires
        //    mid-spawn retains the registered DB row (so callers can mark it Crashed
        //    and keep the roster intact for retry), AND retains an unstopped late
        //    handle if `runtime.stop` fails so retry/teardown reaps it (SF-10).
        core.sessions.set_test_deadline_offset(Duration::ZERO);
        let events_log = workspace.path().join("events.ndjson");
        let pending = core
            .sessions
            .register_mission_session(
                &mission,
                &role,
                &slot,
                &core.app_data_dir,
                events_log,
                core.db.clone(),
                None,
                None,
                None,
                "DEFAULT_PTY_SIZE",
            )
            .unwrap()
            .with_wsl_deadline(Some(Instant::now() + Duration::from_secs(60)));
        let mission_sid = pending.session_id.clone();
        runtime.fail_next_stop.store(true, Ordering::Release);
        let err = core
            .sessions
            .complete_mission_session_spawn(
                pending,
                Arc::clone(&emitter),
                Arc::new(AtomicBool::new(false)),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("timed out while spawning"), "{err}");
        // Row stays in SQLite so `ops/mission.rs` / `ops/mission/roles.rs` can mark
        // it Crashed without breaking roster references.
        assert!(
            crate::repo::session::get_row(&core.db.get().unwrap(), &mission_sid)
                .unwrap()
                .is_some(),
            "mission slot row must remain for caller Crashed transition"
        );
        assert!(!core.sessions.session_live(&mission_sid));
        // Failed stop was retained instead of dropped, and retry stops & clears it.
        assert_eq!(
            core.sessions.retained_late_handle_ids(),
            vec![mission_sid.clone()]
        );
        core.sessions
            .stop_retained_late_handles_for_session(&mission_sid)
            .unwrap();
        assert!(core.sessions.retained_late_handle_ids().is_empty());
        assert!(runtime
            .stopped
            .lock()
            .unwrap()
            .iter()
            .any(|id| id == &mission_sid));

        // 3. Direct spawn whose late stop fails retains the handle for retry while
        //    keeping direct DB row cleanup separate.
        core.sessions.set_test_deadline_offset(Duration::ZERO);
        runtime.fail_next_stop.store(true, Ordering::Release);
        let err = core
            .sessions
            .spawn_direct(
                &role,
                DirectLaunch {
                    cwd: Some(workspace.path().to_string_lossy().into_owned()),
                    wsl_deadline: Some(Instant::now() + Duration::from_secs(60)),
                    ..Default::default()
                },
                &core.app_data_dir,
                core.db.clone(),
                Arc::clone(&emitter),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("timed out while spawning"), "{err}");
        let retained_direct = core.sessions.retained_late_handle_ids();
        assert_eq!(retained_direct.len(), 1);
        assert!(
            crate::repo::session::get_row(&core.db.get().unwrap(), &retained_direct[0])
                .unwrap()
                .is_none(),
            "direct session row should still be removed on failed spawn"
        );
        core.sessions.stop_retained_late_handles().unwrap();
        assert!(core.sessions.retained_late_handle_ids().is_empty());

        // 4. Resume with active permit whose WSL deadline expires mid-spawn triggers
        //    `reject_late_spawn`, does NOT mark the permit published, retains failed
        //    stops for retry, and leaves the row Stopped without publishing a handle.
        core.sessions.set_test_deadline_offset(Duration::ZERO);
        let mut row = crate::repo::session::SessionRowDb::new_running("sess-late-resume".into());
        row.role_id = Some("r-slow".into());
        row.cwd = Some(workspace.path().to_string_lossy().into_owned());
        row.status = crate::model::SessionStatus::Stopped;
        row.agent_runtime = Some("shell".into());
        row.agent_command = Some(cmd.into());
        row.launch_definition = Some(crate::test_support::session_definition("shell", cmd));
        crate::repo::session::insert(&core.db.get().unwrap(), &row).unwrap();

        let active_permit = LaunchResumePermit::new();
        runtime.fail_next_stop.store(true, Ordering::Release);
        let err = core
            .sessions
            .resume_on_launch_with_permit(
                "sess-late-resume",
                Some(80),
                Some(24),
                &core.app_data_dir,
                core.db.clone(),
                emitter,
                Some(&active_permit),
                Some(Instant::now() + Duration::from_secs(60)),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("timed out while spawning"), "{err}");
        assert!(
            !active_permit.is_published(),
            "expired WSL deadline must not mark launch-resume permit published"
        );
        assert_eq!(
            core.sessions.retained_late_handle_ids(),
            vec!["sess-late-resume".to_owned()]
        );
        core.sessions
            .stop_retained_late_handles_for_session("sess-late-resume")
            .unwrap();
        assert!(core.sessions.retained_late_handle_ids().is_empty());
        assert!(runtime
            .stopped
            .lock()
            .unwrap()
            .iter()
            .any(|id| id == "sess-late-resume"));
        let after = crate::repo::session::get_row(&core.db.get().unwrap(), "sess-late-resume")
            .unwrap()
            .unwrap();
        assert_eq!(after.status, crate::model::SessionStatus::Stopped);
        assert!(!core.sessions.session_live("sess-late-resume"));
    }

    #[cfg(unix)]
    #[test]
    fn headless_codex_fork_rejects_expired_deadline_before_spawning_child() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("child-ran");
        let fake_codex = temp.path().join("fake-codex");
        std::fs::write(
            &fake_codex,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

        let spec = SpawnSpec {
            command: fake_codex.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let plan = crate::router::runtime::ForkPlan::Headless {
            args: vec!["exec".into(), "fork".into()],
            source_key: "src-key".into(),
        };
        let err = crate::runtimes::codex::fork::materialize_in(
            &spec,
            &plan,
            temp.path().to_path_buf(),
            Duration::ZERO,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("timed out before spawning"), "{err}");
        assert!(
            !marker.exists(),
            "expired materialization deadline must abort before launching headless Codex"
        );

        // WSL fork target also aborts before staging when deadline is already expired.
        let mut wsl_spec = spec;
        wsl_spec.execution_target = runner_core::wsl_paths::ExecutionTarget::Wsl2 {
            distro: "Ubuntu".into(),
            user: "alice".into(),
        };
        wsl_spec.wsl_target = Some(crate::runtimes::RuntimeTargetContext {
            target_os: crate::runtimes::TargetOs::Linux,
            execution_target: wsl_spec.execution_target.clone(),
            automount_root: "/mnt".into(),
            target_home: Some("/home/alice".into()),
            host_home: None,
            target_cwd: Some("/home/alice/repo".into()),
            host_cwd: None,
            target_session_dir: Some("/home/alice/.cache/runner/sessions/f1".into()),
            host_session_dir: Some(temp.path().to_path_buf()),
            target_runner_exe: None,
            captured_env: Default::default(),
        });
        let err = crate::runtimes::codex::fork::materialize_in(
            &wsl_spec,
            &plan,
            temp.path().to_path_buf(),
            Duration::ZERO,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("timed out before staging materialization"),
            "{err}"
        );
    }
}
